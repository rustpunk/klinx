//! Reconstruct authorized stage observations from one immutable virtual
//! source. This is a replay in plan order, never a production execution log.
use super::{Problem, observed::Observations, orders, people};
use clinker_exec::preview::*;
use serde_json::{Value as Json, json};
use std::{
    num::NonZeroU64 as N,
    time::{Duration, Instant},
};

pub(super) struct Replay<'a> {
    pub config: &'a PipelineConfig,
    pub host: &'a Preview<'a>,
    pub plan: &'a Program,
    pub source: AuthoredNodeAddress,
    pub access: &'a Access<'a>,
    pub fields: &'a [&'a str],
    pub nested: bool,
    pub csv: Option<&'a super::Fixture>,
    pub input: N,
}

impl Replay<'_> {
    pub(super) fn collect(&self) -> Result<Json, Problem> {
        // A second source can have a fully independent branch. Never ask
        // Clinker to replay that branch using the current source grant.
        // Joins reachable from this source still retain their gap evidence.
        let mut reachable = std::collections::HashSet::from([self.source.node_name()]);
        if self.csv.is_some() && !self.nested {
            let mut consumers = std::collections::HashMap::<&str, Vec<&str>>::new();
            for node in &self.config.nodes {
                for input in node.value.direct_input_names() {
                    consumers.entry(input).or_default().push(node.value.name());
                }
            }
            let mut pending = vec![self.source.node_name()];
            while let Some(node) = pending.pop() {
                for next in consumers.remove(node).unwrap_or_default() {
                    if reachable.insert(next) {
                        pending.push(next);
                    }
                }
            }
        }
        let mut history = Vec::new();
        let mut attempts = 0;
        let mut limited = false;
        let deadline = Instant::now() + Duration::from_secs(4);
        let mut scratch = vec![0; 16384];
        for boundary in self.plan.boundaries() {
            if self.csv.is_some()
                && !self.nested
                && !reachable.contains(boundary.address.node_name())
            {
                continue;
            }
            if history.len() == 64 {
                limited = true;
                break;
            }
            if matches!(boundary.kind, "source" | "composition" | "sink") {
                continue;
            }
            let mut step = json!({
                "calls": boundary.address.call_path(),
                "stage": boundary.address.node_name(),
                "kind": boundary.kind,
            });
            // Reserve a second attempt for the route-wide failure scan.
            let cost = 1 + usize::from(self.csv.is_some() && boundary.kind == "route");
            match boundary.replay {
                ReplayEligibility::PreviewOnly(reason) | ReplayEligibility::Unsupported(reason) => {
                    step["gap"] = json!(reason.hint());
                }
                ReplayEligibility::ExactRecord
                    if attempts + cost > 12
                        || boundary.outputs.len() > 8
                        || Instant::now() >= deadline =>
                {
                    limited = true;
                    step["gap"] = json!("Outside the history preview budget.");
                }
                ReplayEligibility::ExactRecord => {
                    attempts += cost;
                    match self.stage(&boundary, &mut scratch, &mut step) {
                        Ok((before, after)) => {
                            step["before"] = before;
                            step["after"] = after;
                            annotate_schema(&mut step, &boundary, self.fields);
                        }
                        Err(Problem::Requires(reason)) => step["gap"] = json!(reason.hint()),
                        Err(Problem::Unsupported | Problem::Recapture) => {
                            step["gap"] = json!("No verified single-source replay path.");
                        }
                        Err(Problem::Incomplete) => {
                            step["gap"] =
                                json!("Incomplete capture. Some inputs or outcomes are missing.");
                        }
                        Err(Problem::Budget) => {
                            limited = true;
                            step["gap"] = json!("Capture limit reached.");
                        }
                        Err(error) => return Err(error),
                    }
                }
            }
            history.push(step);
        }
        Ok(json!({"history":history,"limited":limited}))
    }

    fn stage(
        &self,
        boundary: &Boundary<'_>,
        scratch: &mut [u8],
        step: &mut Json,
    ) -> Result<(Json, Json), Problem> {
        if boundary.inputs.len() != 1 || boundary.outputs.is_empty() {
            return Err(Problem::Unsupported);
        }
        // Keep only a bounded display page per terminal. Each capsule is
        // released before capturing another phase, even after a failed read.
        let mut before = Json::Null;
        let mut after = Vec::new();
        for phase in [Phase::Before, Phase::After] {
            let selection = self.host.select(
                self.plan,
                self.source.clone(),
                Selector {
                    address: boundary.address.clone(),
                    port: None,
                },
                phase,
            )?;
            let rows = if let Some(text) = self.csv {
                text.rows(&selection)?
            } else if self.nested {
                people(&selection)?
            } else {
                orders(&selection)?
            };
            let mut capsule = selection.capture(
                self.access,
                Snapshot {
                    source: &self.source,
                    revision: self.access.revision,
                    rows: &rows,
                    completion: Ok(()),
                },
                scratch,
            )?;
            let count = if phase == Phase::Before {
                1
            } else {
                boundary.outputs.len()
            };
            for terminal in 0..count {
                let grants = self
                    .fields
                    .iter()
                    .map(|field| Grant { terminal, field })
                    .collect::<Vec<_>>();
                let display = Display {
                    terminal,
                    grants: &grants,
                    limit: N::new(8).unwrap(),
                };
                let page = if phase == Phase::After
                    && self.csv.is_some()
                    && boundary.kind == "transform"
                {
                    selection.inspect_outcomes(
                        &mut capsule,
                        self.access,
                        display,
                        Some(self.input),
                        &mut [0; 16384],
                        &mut scratch[..16384],
                    )?
                } else {
                    selection.inspect_input(
                        &mut capsule,
                        self.access,
                        InputDisplay {
                            input: self.input,
                            display,
                        },
                        &mut [0; 16384],
                        &mut scratch[..16384],
                    )?
                };
                let display = Observations::decode(page, terminal, self.fields)?;
                if phase == Phase::Before {
                    before = json!(display);
                } else {
                    after.push(json!({"port":boundary.outputs[terminal].name,"display":display}));
                }
            }
            if phase == Phase::After && self.csv.is_some() && boundary.kind == "route" {
                let page = selection.inspect_route_failures(
                    &mut capsule,
                    self.access,
                    N::new(8).unwrap(),
                    Some(self.input),
                    &mut [0; 16384],
                    scratch,
                )?;
                super::observed::attach_failures(step, page, &[])?;
            }
        }
        Ok((before, Json::Array(after)))
    }
}

/// Report only differences corroborated by both the bound port rows and a
/// visible cell. Never enumerate the private plan schema in a response.
pub(super) fn annotate_schema(entry: &mut Json, boundary: &Boundary<'_>, allowed: &[&str]) {
    annotate(entry, allowed, |port, name| {
        boundary.field_membership(port, name)
    });
}

fn annotate(
    entry: &mut Json,
    allowed: &[&str],
    lookup: impl Fn(Option<&str>, &str) -> Option<(bool, bool)>,
) {
    let Some(Pair {
        input,
        output,
        port,
    }) = single_pair(entry)
    else {
        return;
    };
    let mut changes = Vec::new();
    for (present, absent, membership, effect) in [
        (input, output, (true, false), "removed"),
        (output, input, (false, true), "added"),
    ] {
        for cell in present {
            let Some(name) = cell["name"].as_str() else {
                continue;
            };
            if cell["status"] == "value"
                && allowed.contains(&name)
                && !absent.iter().any(|other| other["name"] == name)
                && lookup(port, name) == Some(membership)
            {
                changes.push(json!({"field":name, "effect":effect}));
            }
        }
    }
    if !changes.is_empty() {
        entry["schema_changes"] = Json::Array(changes);
    }
}

struct Pair<'a> {
    input: &'a [Json],
    output: &'a [Json],
    port: Option<&'a str>,
}

fn single_pair(entry: &Json) -> Option<Pair<'_>> {
    let before = &entry["before"];
    if before["coverage"] != "complete" {
        return None;
    }
    let [input] = before["events"].as_array()?.as_slice() else {
        return None;
    };
    let mut selected = None;
    for arm in entry["after"].as_array()? {
        let display = &arm["display"];
        if display["coverage"] != "complete" {
            return None;
        }
        match display["events"].as_array()?.as_slice() {
            [] => {}
            [output] if selected.is_none() => selected = Some((output, &arm["port"])),
            _ => return None,
        }
    }
    let (output, port) = selected?;
    if input["outcome"] != "row" || output["outcome"] != "row" {
        return None;
    }
    let port = if port.is_null() {
        None
    } else {
        Some(port.as_str()?)
    };
    Some(Pair {
        input: input["cells"].as_array()?,
        output: output["cells"].as_array()?,
        port,
    })
}

#[test]
fn schema_evidence() {
    let mut entry = json!({
        "before":{"coverage":"complete","events":[{"outcome":"row","cells":[
            {"name":"old","status":"value"},{"name":"masked","status":"redacted"},
            {"name":"private","status":"value"},{"name":"uncertain","status":"value"},{"name":"missing_before","status":"missing"}
        ]}]},
        "after":[{"port":"unused","display":{"coverage":"complete","events":[]}},
            {"port":"chosen","display":{"coverage":"complete","events":[{"outcome":"row","cells":[
                {"name":"new","status":"value"},{"name":"wrong","status":"value"},{"name":"missing_after","status":"missing"}
            ]}]}}]
    });
    let allowed = &[
        "old",
        "new",
        "masked",
        "uncertain",
        "wrong",
        "missing_before",
        "missing_after",
    ];
    let mut partial = entry.clone();
    partial["after"][0]["display"]["coverage"] = json!("byte_limit");
    annotate(&mut partial, allowed, |_, _| unreachable!());
    let mut ambiguous = entry.clone();
    ambiguous["after"][0]["display"] = entry["after"][1]["display"].clone();
    annotate(&mut ambiguous, allowed, |_, _| unreachable!());
    annotate(&mut entry, allowed, |port, name| {
        assert_eq!(port, Some("chosen"));
        match name {
            "new" | "missing_after" => Some((false, true)),
            "old" | "missing_before" | "wrong" => Some((true, false)),
            "uncertain" => None,
            _ => unreachable!(),
        }
    });
    assert_eq!(
        entry["schema_changes"],
        json!([{"field":"old","effect":"removed"},{"field":"new","effect":"added"}])
    );
}
