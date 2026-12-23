//! A verified target edit permits one direct step on the exact same draft.
//! A downstream target needs fresh inputs. Rebuild both sides independently
//! from the frozen fixture, never from projected or masked observations.
use super::{comparison::Sample, retained::Step, *};
use clinker_plan::config::NodeInput;

type Cursor = Option<(blake3::Hash, Vec<Step>)>;

pub(super) fn resolve(
    cursor: &mut Cursor,
    digest: blake3::Hash,
    root: &Step,
    advance: Option<Step>,
) -> Result<Step, Problem> {
    let Some(step) = advance else {
        *cursor = None;
        return Ok(root.clone());
    };
    if !cursor
        .as_ref()
        .is_some_and(|(hash, next)| *hash == digest && next.contains(&step))
    {
        return Err(Problem::Recapture);
    }
    Ok(step)
}

fn adjacent(
    (config, program): (&PipelineConfig, &Program),
    current: &Step,
    batch: Option<&Preview<'_>>,
) -> Vec<(Step, &'static str)> {
    let mut choices = Vec::new();
    let boundaries = program.boundaries();
    for node in &config.nodes {
        let Some(input) = node.value.primary_input() else {
            continue;
        };
        let output = match input {
            NodeInput::Single(_)
                if boundaries.iter().any(|b| {
                    b.kind == "cull" && b.address == AuthoredNodeAddress::new(&[], input.name())
                }) =>
            {
                Some("main")
            }
            NodeInput::Single(_) => None,
            NodeInput::Port { port, .. } => Some(port.as_str()),
        };
        if input.name() != current.stage || output != current.output.as_deref() {
            continue;
        }
        let stage = node.value.name();
        let address = AuthoredNodeAddress::new(&[], stage);
        let mut matches = boundaries.iter().filter(|b| b.address == address);
        let Some(boundary) = matches.next() else {
            continue;
        };
        let supported = match boundary.kind {
            "transform" | "route" => boundary.replay == ReplayEligibility::ExactRecord,
            "reshape" | "cull" => {
                batch.is_some_and(|host| host.partition_inputs(program, &address).is_ok())
            }
            _ => false,
        };
        if matches.next().is_some() || boundary.inputs.len() != 1 || !supported {
            continue;
        }
        for port in &boundary.outputs {
            choices.push((
                Step {
                    stage: stage.to_owned(),
                    output: port.name.map(str::to_owned),
                },
                boundary.kind,
            ));
        }
    }
    choices
}

pub(super) fn successors(
    saved: (&PipelineConfig, &Program),
    edited: (&PipelineConfig, &Program),
    current: &Step,
    batch: Option<&Preview<'_>>,
) -> Vec<Step> {
    let candidates = adjacent(edited, current, batch);
    adjacent(saved, current, batch)
        .into_iter()
        .filter(|item| candidates.contains(item))
        .map(|(step, _)| step)
        .collect()
}

pub(super) fn recapture(
    root: &Comparison<'_>,
    edited: Option<&Program>,
    step: &Step,
    fixture: &Fixture,
    access: &Access<'_>,
    projection: Projection<'_>,
) -> Result<serde_json::Value, Problem> {
    let next = Comparison {
        source: root.source.clone(),
        target: Selector {
            address: AuthoredNodeAddress::new(&[], &step.stage),
            port: None,
        },
        ..*root
    };
    type Evidence = (
        Sample,
        usize,
        Option<observed::routes::Membership>,
        Option<observed::Failures>,
    );
    let sample = |plan: &Program| -> Result<Evidence, Problem> {
        let terminal = next.terminal(plan, projection.output)?;
        let selection =
            next.host
                .select(plan, next.source.clone(), next.target.clone(), Phase::After)?;
        let mut buffer = vec![0; 256 * 1024];
        let mut read = [0; 16384];
        let mut capsule = selection.capture(
            access,
            Snapshot {
                source: &next.source,
                revision: access.revision,
                rows: &fixture.rows(&selection)?,
                completion: Ok(()),
            },
            &mut buffer,
        )?;
        selection.verify(&mut capsule, access, &mut read, &mut buffer)?;
        let membership = if edited.is_some() && projection.output.is_some() {
            observed::routes::scan(plan, &next.target.address, |terminal, _| {
                let page = selection.inspect_with_origins(
                    &mut capsule,
                    access,
                    Display {
                        terminal,
                        grants: &[],
                        limit: projection.limit,
                    },
                    &mut read,
                    &mut buffer,
                )?;
                observed::Observations::decode(page, terminal, &[])
            })?
        } else {
            None
        };
        let failures = if edited.is_some() && projection.output.is_some() {
            observed::decode_failures(
                selection.inspect_route_failures(
                    &mut capsule,
                    access,
                    projection.limit,
                    None,
                    &mut read,
                    &mut buffer[..16384],
                )?,
                &[],
            )?
        } else {
            None
        };
        let grants = projection
            .fields
            .iter()
            .map(|field| Grant { terminal, field })
            .collect::<Vec<_>>();
        let display = Display {
            terminal,
            grants: &grants,
            limit: projection.limit,
        };
        // Both sides use the same assigned test fixture and the exact
        // selected boundary. Route membership probes stay separate.
        let page = if projection.output.is_none() {
            selection.inspect_outcomes(
                &mut capsule,
                access,
                display,
                None,
                &mut read,
                &mut buffer,
            )?
        } else {
            selection.inspect_with_origins(&mut capsule, access, display, &mut read, &mut buffer)?
        };
        let copy = Sample::copy(page);
        capsule.release();
        buffer.fill(0);
        Ok((copy, terminal, membership, failures))
    };
    let (before, left, original_ports, before_failures) = sample(root.original)?;
    let Some(edited) = edited else {
        return Ok(
            json!({"saved":observed::Observations::decode(before.page(),left,projection.fields)?}),
        );
    };
    let (after, right, edited_ports, after_failures) = sample(edited)?;
    let review = observed::Review::verified(
        &next.target.address,
        projection.output,
        projection.fields,
        (before.page(), left),
        (after.page(), right),
    )?
    .with_routes(original_ports, edited_ports)
    .with_failures(before_failures, after_failures);
    Ok(json!({"review":review}))
}
