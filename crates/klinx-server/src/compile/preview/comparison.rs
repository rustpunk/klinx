//! Compare one admitted boundary. Only the restricted display pages cross
//! the worker boundary. Keep compiler diagnostics and exact evidence private.
use super::observed::{Observations, Review, routes};
use super::paused::{Paused, View};
use clinker_exec::preview::*;

#[derive(Debug, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Problem {
    InvalidYaml,
    Compile,
    Cancelled,
    Recapture,
    Incomplete,
    Denied,
    Unsupported,
    Requires(ReplayRequirement),
    Diverged,
    Budget,
    Failed,
}

impl From<Error> for Problem {
    fn from(error: Error) -> Self {
        match error {
            Error::Compile(_) => Self::Compile,
            Error::Cancelled => Self::Cancelled,
            Error::Incomplete => Self::Incomplete,
            Error::Released | Error::Expired | Error::Incompatible => Self::Recapture,
            Error::Denied => Self::Denied,
            Error::Requirement(reason) => Self::Requires(reason),
            Error::Resolve(_) | Error::Unsupported | Error::Version => Self::Unsupported,
            Error::Diverged => Self::Diverged,
            Error::Budget => Self::Budget,
            _ => Self::Failed,
        }
    }
}

pub struct Sample {
    json: Vec<u8>,
    events: u64,
    restricted: bool,
    end: End,
}

impl Sample {
    pub(super) fn copy(page: Page<'_>) -> Self {
        Self {
            json: page.json.to_vec(),
            events: page.events,
            restricted: page.restricted,
            end: page.end,
        }
    }

    pub fn page(&self) -> Page<'_> {
        Page {
            json: &self.json,
            events: self.events,
            restricted: self.restricted,
            end: self.end,
        }
    }
}

impl Drop for Sample {
    fn drop(&mut self) {
        self.json.fill(0);
    }
}

pub struct Comparison<'a> {
    pub host: &'a Preview<'a>,
    pub original: &'a Program,
    pub context: &'a CompileContext,
    pub source: AuthoredNodeAddress,
    pub target: Selector,
    pub index: usize,
}

/// The host authorizes these fields on this named output in both plans.
/// Numeric terminal indices are local to one compilation.
pub struct Projection<'a> {
    pub output: Option<&'a str>,
    pub fields: &'a [&'a str],
    pub limit: std::num::NonZeroU64,
}

impl Comparison<'_> {
    pub(super) fn terminal(
        &self,
        program: &Program,
        output: Option<&str>,
    ) -> Result<usize, Problem> {
        let boundaries = program.boundaries();
        let mut matches = boundaries
            .iter()
            .filter(|b| b.address == self.target.address);
        let boundary = matches.next().ok_or(Problem::Recapture)?;
        if matches.next().is_some() {
            return Err(Problem::Recapture);
        }
        let mut ports = boundary
            .outputs
            .iter()
            .enumerate()
            .filter(|(_, p)| p.name == output);
        let (index, _) = ports.next().ok_or(Problem::Recapture)?;
        if ports.next().is_some() {
            return Err(Problem::Recapture);
        }
        Ok(index)
    }

    // Caller admits a trusted, size-limited draft and rechecks grants. This
    // convenience entry point uses the declared defaults.
    pub fn run(
        &self,
        paused: &mut Paused<'_>,
        yaml: &str,
        access: &Access<'_>,
        projection: Projection<'_>,
    ) -> Result<Review, Problem> {
        let config = clinker_plan::config::parse_config_without_env(yaml)
            .map_err(|_| Problem::InvalidYaml)?;
        let program = self
            .host
            .compile(&config, self.context, Default::default())?;
        self.run_program(paused, &program, access, projection, false)
    }

    pub(super) fn run_program(
        &self,
        paused: &mut Paused<'_>,
        program: &Program,
        access: &Access<'_>,
        projection: Projection<'_>,
        assigned: bool,
    ) -> Result<Review, Problem> {
        paused.begin_edit(access)?;
        let mut read = [0; 16384];
        let mut output = vec![0; 256 * 1024];
        let before = self.terminal(self.original, projection.output)?;
        let after = self.terminal(program, projection.output)?;
        let grants = |terminal| {
            projection
                .fields
                .iter()
                .map(|field| Grant { terminal, field })
                .collect::<Vec<_>>()
        };
        let selection = self.host.select(
            program,
            self.source.clone(),
            self.target.clone(),
            Phase::After,
        );
        // Only retained, assigned sources authorize the extra route associations.
        // Keep isolated example comparisons on the default projection.
        let route = assigned && projection.output.is_some();
        let origins = route || !self.target.address.call_path().is_empty();
        // Only assigned transform tests authorize these categories and origins.
        let reasons = assigned && projection.output.is_none();
        let view = if reasons {
            View::Outcomes(self.index, None)
        } else if origins {
            View::WithOrigins(self.index)
        } else {
            View::Baseline(self.index)
        };
        let empty = |terminal| Display {
            terminal,
            grants: &[],
            limit: projection.limit,
        };
        let (edited, right, after_failures) = paused.with_edit(
            self.index,
            selection,
            access,
            &mut read,
            &mut output,
            |selection, capsule, read, output| {
                let routes = if route {
                    routes::scan(program, &self.target.address, |terminal, _| {
                        let page = selection.inspect_with_origins(
                            capsule,
                            access,
                            empty(terminal),
                            read,
                            output,
                        )?;
                        Observations::decode(page, terminal, &[])
                    })?
                } else {
                    None
                };
                let failures = if route {
                    super::observed::decode_failures(
                        selection.inspect_route_failures(
                            capsule,
                            access,
                            projection.limit,
                            None,
                            read,
                            &mut output[..16384],
                        )?,
                        &[],
                    )?
                } else {
                    None
                };
                let allowed = grants(after);
                let display = Display {
                    terminal: after,
                    grants: &allowed,
                    limit: projection.limit,
                };
                let page = if reasons {
                    selection.inspect_outcomes(capsule, access, display, None, read, output)?
                } else if origins {
                    selection.inspect_with_origins(capsule, access, display, read, output)?
                } else {
                    selection.inspect(capsule, access, display, read, output)?
                };
                Ok((Sample::copy(page), routes, failures))
            },
        )?;
        let left = if right.is_some() {
            routes::scan(self.original, &self.target.address, |terminal, _| {
                let page = paused.inspect(
                    View::WithOrigins(self.index),
                    access,
                    empty(terminal),
                    &mut read,
                    &mut output,
                )?;
                Observations::decode(page, terminal, &[])
            })?
        } else {
            None
        };
        let before_failures = if route {
            super::observed::decode_failures(
                paused.inspect(
                    View::RouteFailures(self.index, None),
                    access,
                    empty(0),
                    &mut read,
                    &mut output[..16384],
                )?,
                &[],
            )?
        } else {
            None
        };
        let baseline = Sample::copy(paused.inspect(
            view,
            access,
            Display {
                terminal: before,
                grants: &grants(before),
                limit: projection.limit,
            },
            &mut read,
            &mut output,
        )?);
        output.fill(0);
        Ok(Review::verified(
            &self.target.address,
            projection.output,
            projection.fields,
            (baseline.page(), before),
            (edited.page(), after),
        )?
        .with_routes(left, right)
        .with_failures(before_failures, after_failures))
    }
}
