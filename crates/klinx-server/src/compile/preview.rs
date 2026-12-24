//! Finite sample previews for the loopback playground. Invoked only
//! inside a single-use compiler worker with no environment or checkout.
mod comparison;
mod continuation;
pub(crate) mod fixture;
mod history;
mod multi;
use fixture::Fixture;
mod observed;
mod paused;
mod protocol;
pub(crate) mod retained;

use clinker_exec::preview::*;
use comparison::{Comparison, Problem, Projection};
use paused::{Paused, View};
use protocol::HOST;
use serde_json::json;
use std::{
    num::{NonZeroU64 as N, NonZeroUsize},
    time::{Duration, Instant},
};

pub(crate) const PATH: &str = "layout_benchmark_order_lifecycle.yaml";
const NESTED: &str = "customer_nested.yaml";
const PEOPLE: &str = include_str!("../../../../examples/debugger/customer_nested.yaml");
const NAME_FIELDS: &[&str] = &["first_name", "last_name", "full_name", "name_key"];
const ORDERS: &str =
    include_str!("../../../../examples/pipelines/layout_benchmark_order_lifecycle.yaml");
const FIELDS: &[&str] = &[
    "order_ref",
    "order_id",
    "line_total",
    "quantity",
    "unit_price",
    "priority_level",
    "review_state",
];

#[derive(serde::Deserialize, serde::Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Request {
    pub(crate) draft: klinx_api::CompileRequest,
    pub(crate) stage: String,
    pub(crate) output: Option<String>,
    pub(crate) mode: Mode,
    // This sample grants access to all 100 synthetic source associations.
    // A workspace host would need a separate grant for each association.
    pub(crate) input: Option<N>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    input_source: Option<String>,
    #[serde(default)]
    pub(crate) calls: Vec<String>,
    #[serde(default)]
    pub(crate) contracts: Vec<super::bindings::Draft>,
}

#[derive(Clone, Copy, PartialEq, serde::Deserialize, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Mode {
    Input,
    Output,
    Compare,
    History,
}

pub(crate) fn launch(request: Request) -> Result<serde_json::Value, klinx_api::WorkspaceError> {
    use klinx_api::WorkspaceError;
    if request.draft.identity.document.workspace.0 != "demo" {
        return Err(WorkspaceError::InvalidRequest);
    }
    launch_inner(request, None)
}

pub(crate) fn workspace(
    request: Request,
    csv: Fixture,
) -> Result<serde_json::Value, klinx_api::WorkspaceError> {
    if request.mode == Mode::Compare
        || (request.contracts.is_empty() && !request.calls.is_empty())
        || request.calls.len() > 8
        || request
            .calls
            .iter()
            .any(|name| name.is_empty() || name.len() > 256)
    {
        return Err(klinx_api::WorkspaceError::InvalidRequest);
    }
    launch_inner(request, Some(csv))
}

fn launch_inner(
    request: Request,
    csv: Option<Fixture>,
) -> Result<serde_json::Value, klinx_api::WorkspaceError> {
    use klinx_api::WorkspaceError;
    super::validate(&request.draft, None)?;
    let id = &request.draft.identity;
    let multi = csv.as_ref().is_some_and(|f| !f.additional.is_empty());
    if (multi && request.input_source.is_some() != request.input.is_some())
        || (!multi
            && request.input_source.as_ref().is_some_and(|source| {
                request.input.is_none()
                    || csv
                        .as_ref()
                        .is_none_or(|f| f.adapter.binding.node != *source)
            }))
        || request.input_source.as_ref().is_some_and(|name| {
            !matches!(request.mode, Mode::Output | Mode::History)
                || name.is_empty()
                || name.len() > 256
        })
        || csv.is_none()
            && match id.document.path.as_str() {
                PATH => !request.contracts.is_empty() || !request.calls.is_empty(),
                NESTED => {
                    request.mode == Mode::Compare
                        || !(1..=2).contains(&request.contracts.len())
                        || request.calls.len() > 8
                        || request
                            .calls
                            .iter()
                            .any(|part| part.is_empty() || part.len() > 256)
                        || request.contracts.iter().any(|draft| {
                            !matches!(
                                draft.document.path.as_str(),
                                "compositions/format_names.comp.yaml"
                                    | "compositions/clean_names.comp.yaml"
                            )
                        })
                }
                _ => true,
            }
        || (request.mode == Mode::History && (request.input.is_none() || request.output.is_some()))
        || id.target != "$document"
        || id.draft_revision.len() > 128
        || request.stage.is_empty()
        || request.stage.len() > 256
        || request.output.as_ref().is_some_and(|name| name.len() > 256)
        || request
            .input
            .is_some_and(|id| id.get() > 100 || request.mode == Mode::Compare)
        || (request.mode == Mode::Input && request.output.is_some())
    {
        return Err(WorkspaceError::InvalidRequest);
    }
    let data = super::launch(&super::Job::Preview(Box::new(request), csv.map(Box::new)))
        .map_err(|_| WorkspaceError::Unavailable)?;
    serde_json::from_slice(&data).map_err(|_| WorkspaceError::Unavailable)
}

pub(super) fn evaluate(request: Request, csv: Option<&Fixture>) -> serde_json::Value {
    let revisions: Vec<_> = request
        .contracts
        .iter()
        .map(|d| (d.document.path.as_str(), &d.draft_revision))
        .collect();
    let result = match run(&request, csv, None) {
        Ok(data) => data,
        Err(Problem::Requires(reason)) => json!({"requirement":reason,"hint":reason.hint()}),
        Err(problem) => json!({"problem":problem}),
    };
    json!({"identity":request.draft.identity,"calls":request.calls,"revisions":revisions,"mode":request.mode,"stage":request.stage,
        "output":request.output,"input":request.input,"input_source":request.input_source,"version":1,"result":result})
}

fn orders(selection: &Selection<'_>) -> Result<Vec<Record>, Problem> {
    (0..100)
        .map(|i| {
            let mut row = selection.empty_row()?;
            let id = if i >= 98 { 7 } else { 100 + i };
            row.set("order_id", Value::string_unique(&id.to_string()));
            row.set("order_date", Value::string_unique("2026-12-21"));
            row.set("product_code", Value::string_unique("P"));
            row.set(
                "priority_level",
                Value::string_unique(if i % 10 == 0 { "urgent" } else { "normal" }),
            );
            row.set("quantity", Value::Integer(1));
            row.set(
                "unit_price",
                Value::Float(f64::from(if i >= 98 { 401 + i } else { i + 2 })),
            );
            Ok(row)
        })
        .collect()
}

fn people(selection: &Selection<'_>) -> Result<Vec<Record>, Problem> {
    (1..=100)
        .map(|i| {
            let mut row = selection.empty_row()?;
            row.set("first_name", Value::string_unique(&format!("  Avery{i}  ")));
            row.set("last_name", Value::string_unique("  Brooks  "));
            Ok(row)
        })
        .collect()
}

fn source(config: &PipelineConfig, name: &str) -> Result<serde_json::Value, Problem> {
    let node = config
        .nodes
        .iter()
        .find(|n| n.value.name() == name)
        .ok_or(Problem::Recapture)?;
    // A profiling annotation cannot change the reader. Keep every other
    // adapter check, including physical type, name and source binding.
    let mut value = serde_json::to_value(&node.value).map_err(|_| Problem::Failed)?;
    if let Some(columns) = value
        .pointer_mut("/config/schema")
        .and_then(|v| v.as_array_mut())
    {
        for column in columns.iter_mut().filter_map(|c| c.as_object_mut()) {
            column.remove("role");
        }
    }
    Ok(value)
}

// Project metadata once per displayed output. Never disclose a declaration
// that names a field without a permitted value in this capture.
fn profile_roles(
    result: &mut serde_json::Value,
    stage: &str,
    baseline: &PipelineConfig,
    edited: &PipelineConfig,
) {
    for (path, config) in [
        ("/display", edited),
        ("/saved", baseline),
        ("/captured", baseline),
        ("/review/baseline", baseline),
        ("/review/edited", edited),
    ] {
        let Some(port) = result.pointer_mut(path) else {
            continue;
        };
        let Some(node) = config.nodes.iter().find(|node| node.value.name() == stage) else {
            continue;
        };
        attach_roles(port, node.value.field_roles());
    }
}

fn attach_roles(
    port: &mut serde_json::Value,
    roles: std::collections::BTreeMap<String, clinker_plan::config::FieldRole>,
) {
    if roles.is_empty() {
        return;
    }
    let names: std::collections::BTreeSet<_> = port["events"]
        .as_array()
        .into_iter()
        .flatten()
        .flat_map(|event| event["cells"].as_array().into_iter().flatten())
        .filter(|cell| cell["status"] == "value")
        .filter_map(|cell| cell["name"].as_str())
        .collect();
    let roles: serde_json::Map<_, _> = names
        .into_iter()
        .filter_map(|name| Some((name.to_owned(), json!(roles.get(name)?))))
        .collect();
    if !roles.is_empty() {
        port["field_roles"] = serde_json::Value::Object(roles);
    }
}

fn orders_config(
    text: &str,
    config: &PipelineConfig,
    assigned: bool,
) -> Result<PipelineConfig, Problem> {
    use clinker_plan::config::PipelineNode;
    if !klinx_core::snapshot::independent(text, config) {
        return Err(Problem::Unsupported);
    }
    if !assigned {
        return matching_source(config, "orders", ORDERS);
    }
    // Only the literal file location is supplied by the operator. Compare
    // every other reader setting, including schema, against the CSV adapter.
    // The compiled plan always uses the unmodified authored configuration.
    let mut nodes = config.nodes.iter().filter(|n| n.value.name() == "orders");
    let Some(PipelineNode::Source { config: orders, .. }) = nodes.next().map(|n| &n.value) else {
        return Err(Problem::Recapture);
    };
    if nodes.next().is_some() || orders.source.path.is_none() {
        return Err(Problem::Recapture);
    }
    let mut original =
        clinker_plan::config::parse_config_without_env(ORDERS).map_err(|_| Problem::Failed)?;
    for node in &mut original.nodes {
        if node.value.name() == "orders"
            && let PipelineNode::Source { config, .. } = &mut node.value
        {
            config.source.path.clone_from(&orders.source.path);
        }
    }
    if source(config, "orders")? != source(&original, "orders")? {
        return Err(Problem::Recapture);
    }
    Ok(original)
}

fn matching_source(
    config: &PipelineConfig,
    name: &str,
    example: &str,
) -> Result<PipelineConfig, Problem> {
    let original =
        clinker_plan::config::parse_config_without_env(example).map_err(|_| Problem::Failed)?;
    if source(config, name)? != source(&original, name)? {
        return Err(Problem::Recapture);
    }
    Ok(original)
}

fn stage_contracts(
    request: &Request,
    text: &str,
    contracts: Vec<super::bindings::Draft>,
    directory: &std::path::Path,
) -> Result<(), Problem> {
    super::bindings::evaluate(
        super::bindings::Request {
            root: super::bindings::Draft {
                document: request.draft.identity.document.clone(),
                draft_revision: request.draft.identity.draft_revision.clone(),
                saved_hash: klinx_api::ContentHash(
                    blake3::hash(text.as_bytes()).to_hex().to_string(),
                ),
                text: text.to_owned(),
            },
            contracts,
            git_ref: None,
        },
        directory,
    )
    .map_err(|_| Problem::Compile)?;
    Ok(())
}

fn run(
    request: &Request,
    csv: Option<&Fixture>,
    retained: Option<&mut std::os::unix::net::UnixStream>,
) -> Result<serde_json::Value, Problem> {
    let root = std::env::current_dir().map_err(|_| Problem::Failed)?;
    let context = CompileContext::new(&root);
    let config = clinker_plan::config::parse_config_without_env(&request.draft.text)
        .map_err(|_| Problem::InvalidYaml)?;
    let multiple = csv.is_some_and(|f| !f.additional.is_empty());
    let nested_assignment =
        csv.is_some() && !request.calls.is_empty() && !request.contracts.is_empty();
    let grouped = csv.is_some_and(|f| !f.adapter.binding.legacy)
        && config.nodes.iter().any(|node| {
            use clinker_plan::config::PipelineNode;
            matches!(
                node.value,
                PipelineNode::Reshape { .. } | PipelineNode::Cull { .. }
            )
        });
    if request.contracts.is_empty()
        && (multiple || grouped)
        && !klinx_core::snapshot::independent(&request.draft.text, &config)
    {
        return Err(Problem::Unsupported);
    }
    if !multiple
        && request.input_source.as_ref().is_some_and(|origin| {
            (!grouped && !nested_assignment)
                || request.input.is_none()
                || csv.is_none_or(|f| &f.adapter.binding.node != origin)
        })
    {
        return Err(Problem::Denied);
    }
    let nested = !request.contracts.is_empty();
    if nested {
        stage_contracts(
            request,
            &request.draft.text,
            request.contracts.clone(),
            &root,
        )?;
    }
    let granted: Vec<_> = csv
        .into_iter()
        .flat_map(|f| &f.adapter.binding.fields)
        .map(String::as_str)
        .collect();
    let (source_name, original, fields) = if let Some(fixture) = csv {
        let binding = &fixture.adapter.binding;
        (
            &*binding.node,
            None,
            if binding.legacy {
                FIELDS
            } else {
                granted.as_slice()
            },
        )
    } else if nested {
        (
            "people",
            Some(matching_source(&config, "people", PEOPLE)?),
            NAME_FIELDS,
        )
    } else {
        (
            "orders",
            Some(orders_config(&request.draft.text, &config, false)?),
            FIELDS,
        )
    };
    let count = |n| N::new(n).unwrap();
    let budget = Budget {
        limits: Limits {
            sources: if multiple { count(8) } else { N::MIN },
            scan: count(if multiple { 108 } else { 101 }),
            rows: count(1000),
            bytes: count(2 << 20),
        },
        // Batch operators account for the compiler's resident memory.
        // The transcript and spill ceilings remain independent.
        memory: count(if multiple || grouped || nested_assignment {
            128 << 20
        } else {
            2 << 20
        }),
        spill: count(2 << 20),
        atoms: NonZeroUsize::new(256).unwrap(),
        lifetime: Duration::from_secs(if retained.is_some() { 60 } else { 5 }),
    };
    let host = Preview::negotiate(HOST, budget, &root, Cancel::default())?;
    let plan = host.compile(
        if request.mode == Mode::Compare {
            original.as_ref().ok_or(Problem::Denied)?
        } else {
            &config
        },
        &context,
        match csv {
            Some(f) => fixture::runtime(&config, &f.vars)?,
            None => Default::default(),
        },
    )?;
    let address = AuthoredNodeAddress::new(&request.calls, &request.stage);
    let nested_batch = nested_assignment
        && plan
            .boundaries()
            .iter()
            .any(|b| b.address == address && matches!(b.kind, "combine" | "merge"));
    if multiple && nested && !nested_batch {
        return Err(Problem::Unsupported);
    }
    // Ask the compiler about the selected ancestry. A grouped node on an
    // unrelated branch must not change ordinary record replay.
    if let Some(first) = csv
        && (multiple
            || nested_batch
            || (request.input_source.is_some() && request.stage != source_name)
            || (grouped && host.partition_inputs(&plan, &address).is_ok()))
    {
        let mut result = multi::run(request, first, retained, &host, &config, &plan)?;
        if request.mode == Mode::Output {
            if nested_batch {
                attach_roles(&mut result["display"], plan.field_roles(&address));
            } else {
                profile_roles(&mut result, &request.stage, &config, &config);
            }
        }
        return Ok(result);
    }
    let boundary = plan
        .boundaries()
        .into_iter()
        .find(|b| b.address == address)
        .ok_or(Problem::Recapture)?;
    let input = AuthoredNodeAddress::new(&[], source_name);
    // The worker owns the capsule, its scope and the input revision.
    // Paused edits reuse these exact identities until release or expiry.
    let nonce = *blake3::hash(uuid::Uuid::new_v4().as_bytes()).as_bytes();
    let access = Access {
        scope: Scope {
            user: nonce,
            session: nonce,
            workspace: nonce,
        },
        revision: *blake3::hash(if let Some(text) = csv {
            text.csv.as_bytes()
        } else if nested {
            b"synthetic-people-v1"
        } else {
            b"synthetic-orders-v1"
        })
        .as_bytes(),
        cancel: &Cancel::default(),
    };
    if request.mode == Mode::History {
        return history::Replay {
            config: &config,
            host: &host,
            plan: &plan,
            source: input,
            access: &access,
            fields,
            nested,
            csv,
            input: request.input.ok_or(Problem::Denied)?,
        }
        .collect();
    }
    if let Some(fixture) = csv
        && request.stage == source_name
        && request.mode == Mode::Output
        && request.output.is_none()
        && retained.is_none()
        && boundary.kind == "source"
    {
        let mut sample = fixture.sample(fields, request.input, request.input_source.as_deref())?;
        profile_roles(&mut sample, &request.stage, &config, &config);
        return Ok(sample);
    }
    let before = request.mode == Mode::Input;
    if !before
        && let ReplayEligibility::PreviewOnly(reason) | ReplayEligibility::Unsupported(reason) =
            boundary.replay
    {
        return Err(Problem::Requires(reason));
    }
    let terminal = if before {
        if boundary.inputs.len() != 1 {
            return Err(Problem::Unsupported);
        }
        0
    } else {
        boundary
            .outputs
            .iter()
            .position(|port| port.name == request.output.as_deref())
            .ok_or(Problem::Recapture)?
    };
    let target = Selector {
        address,
        port: None,
    };
    let selection = host.select(
        &plan,
        input.clone(),
        target.clone(),
        if before { Phase::Before } else { Phase::After },
    )?;
    let mut scratch = vec![0; 256 * 1024];
    let mut paused = {
        let rows = if let Some(text) = csv {
            text.rows(&selection)?
        } else if nested {
            people(&selection)?
        } else {
            orders(&selection)?
        };
        Paused::capture(
            [selection],
            Snapshot {
                source: &input,
                revision: access.revision,
                rows: &rows,
                completion: Ok(()),
            },
            &access,
            Instant::now() + budget.lifetime,
            &mut scratch,
        )?
    };
    let limit = count(100);
    if let Some(socket) = retained {
        let comparison = Comparison {
            host: &host,
            original: &plan,
            context: &context,
            source: input,
            target,
            index: 0,
        };
        let step = retained::Step {
            stage: request.stage.clone(),
            output: request.output.clone(),
        };
        if nested {
            // A nested pause never reinterprets the leaf name at the root.
            // Compile each proposal in a fresh closed tree. The original
            // program and its retained input stay in the negotiated host.
            let scoped = AuthoredNodeAddress::new(&request.calls, &request.stage);
            retained::edits(socket, |text, advance, texts| {
                paused.sweep(Instant::now())?;
                if advance.is_some() || texts.len() != request.contracts.len() {
                    return Err(Problem::Denied);
                }
                let mut result = json!({"step":step, "calls":request.calls, "next":[]});
                if text == request.draft.text
                    && texts
                        .iter()
                        .zip(&request.contracts)
                        .all(|(t, d)| t == &d.text)
                {
                    let grants = fields
                        .iter()
                        .map(|field| Grant { terminal, field })
                        .collect::<Vec<_>>();
                    let page = paused.inspect(
                        if csv.is_some() && boundary.kind == "transform" {
                            View::Outcomes(0, None)
                        } else {
                            View::WithOrigins(0)
                        },
                        &access,
                        Display {
                            terminal,
                            grants: &grants,
                            limit,
                        },
                        &mut [0; 16384],
                        &mut scratch,
                    )?;
                    result["saved"] =
                        json!(observed::Observations::decode(page, terminal, fields)?);
                    attach_roles(&mut result["saved"], plan.field_roles(&scoped));
                } else {
                    let edited = clinker_plan::config::parse_config_without_env(text)
                        .map_err(|_| Problem::InvalidYaml)?;
                    if source(&edited, source_name)? != source(&config, source_name)? {
                        return Err(Problem::Recapture);
                    }
                    let directory = root.join(uuid::Uuid::new_v4().simple().to_string());
                    std::fs::create_dir(&directory).map_err(|_| Problem::Failed)?;
                    let scratch = super::Scratch(directory);
                    let contracts = request
                        .contracts
                        .iter()
                        .zip(texts)
                        .map(|(base, text)| super::bindings::Draft {
                            text,
                            ..base.clone()
                        })
                        .collect();
                    stage_contracts(request, text, contracts, &scratch.0)?;
                    let variables = fixture::runtime(&edited, &csv.ok_or(Problem::Denied)?.vars)?;
                    let program =
                        host.compile(&edited, &CompileContext::new(&scratch.0), variables)?;
                    result["review"] = json!(comparison.run_program(
                        &mut paused,
                        &program,
                        &access,
                        Projection {
                            output: step.output.as_deref(),
                            fields,
                            limit
                        },
                        true
                    )?);
                    attach_roles(&mut result["review"]["baseline"], plan.field_roles(&scoped));
                    attach_roles(
                        &mut result["review"]["edited"],
                        program.field_roles(&scoped),
                    );
                }
                result["ingress"] = json!(paused.ingress(&access, fields, limit, &mut scratch)?);
                paused.sweep(Instant::now())?;
                Ok(result)
            });
            return Ok(json!({}));
        }
        let root = step;
        let mut cursor = None;
        retained::edits(socket, |text, advance, contracts| {
            if !contracts.is_empty() {
                return Err(Problem::Denied);
            }
            let digest = blake3::hash(text.as_bytes());
            let step = continuation::resolve(&mut cursor, digest, &root, advance)?;
            paused.sweep(Instant::now())?;
            let edited = clinker_plan::config::parse_config_without_env(text)
                .map_err(|_| Problem::InvalidYaml)?;
            let fixture = csv.ok_or(Problem::Denied)?;
            if !klinx_core::snapshot::independent(text, &edited) {
                return Err(Problem::Unsupported);
            }
            let variables = fixture::runtime(&edited, &fixture.vars)?;
            if source(&edited, source_name)? != source(&config, source_name)? {
                return Err(Problem::Recapture);
            }
            let program = host.compile(&edited, &context, variables)?;
            let projection = Projection {
                output: step.output.as_deref(),
                fields,
                limit,
            };
            let mut result = if text == request.draft.text {
                continuation::recapture(&comparison, None, &step, fixture, &access, projection)?
            } else if step == root {
                json!({"review":comparison.run_program(&mut paused, &program, &access, projection,true)?})
            } else {
                continuation::recapture(
                    &comparison,
                    Some(&program),
                    &step,
                    fixture,
                    &access,
                    projection,
                )?
            };
            if step == root {
                result["ingress"] = json!(paused.ingress(&access, fields, limit, &mut scratch)?);
            }
            profile_roles(&mut result, &step.stage, &config, &edited);
            let next = continuation::successors((&config, &plan), (&edited, &program), &step, None);
            paused.sweep(Instant::now())?;
            result["step"] = json!(step);
            result["next"] = json!(next);
            cursor = Some((digest, next));
            Ok(result)
        });
        return Ok(json!(null));
    }
    if request.mode == Mode::Compare {
        let review = Comparison {
            host: &host,
            original: &plan,
            context: &context,
            source: input,
            target,
            index: 0,
        }
        .run(
            &mut paused,
            &request.draft.text,
            &access,
            Projection {
                output: request.output.as_deref(),
                fields: FIELDS,
                limit,
            },
        )?;
        let mut result = json!({"review":review});
        if request.calls.is_empty() {
            profile_roles(
                &mut result,
                &request.stage,
                original.as_ref().ok_or(Problem::Denied)?,
                &config,
            );
        }
        return Ok(result);
    }
    let grants = fields
        .iter()
        .map(|field| Grant { terminal, field })
        .collect::<Vec<_>>();
    let page = paused.inspect(
        if csv.is_some() && !before && boundary.kind == "transform" {
            View::Outcomes(0, request.input)
        } else {
            request.input.map_or(
                if nested {
                    View::WithOrigins(0)
                } else {
                    View::Baseline(0)
                },
                |input| View::Input(0, input),
            )
        },
        &access,
        Display {
            terminal,
            grants: &grants,
            limit,
        },
        &mut [0; 16384],
        &mut scratch,
    )?;
    let display = observed::Observations::decode(page, terminal, fields)?;
    let mut result = json!({"display":display});
    if !before {
        let scoped = AuthoredNodeAddress::new(&request.calls, &request.stage);
        attach_roles(&mut result["display"], plan.field_roles(&scoped));
    }
    if csv.is_some() && !before && boundary.kind == "route" {
        let failures = paused.inspect(
            View::RouteFailures(0, request.input),
            &access,
            Display {
                terminal: 0,
                grants: &[],
                limit,
            },
            &mut [0; 16384],
            &mut scratch[..16384],
        )?;
        observed::attach_failures(&mut result, failures, &[])?;
    }
    // The sample authorizes the association on every named branch. Check
    // existence with zero field grants. A terminal scan authenticates the
    // whole capture, so bound the number of extra scans per worker.
    if let Some(input) = request.input
        && request.output.is_some()
    {
        let mut observed = Vec::new();
        let mut incomplete = boundary.outputs.len() > 8;
        if !incomplete {
            for (index, port) in boundary.outputs.iter().enumerate() {
                let Some(name) = port.name else { continue };
                let evidence = paused.inspect(
                    View::Input(0, input),
                    &access,
                    Display {
                        terminal: index,
                        grants: &[],
                        limit: N::MIN,
                    },
                    &mut [0; 16384],
                    &mut scratch,
                )?;
                if evidence.events > 0 {
                    observed.push(name);
                } else if evidence.end != End::Complete {
                    incomplete = true;
                }
            }
        }
        result["routes"] = json!({"observed":observed,"incomplete":incomplete});
    }
    Ok(result)
}

// Accept only complete, simple records matching the fixed source contract.
// Quoting and embedded newlines require the full engine CSV reader.
pub(crate) fn count_orders(text: &str) -> Option<usize> {
    let mut lines = text.lines();
    if lines.next()? != "order_id,order_date,quantity,unit_price,product_code,priority_level" {
        return None;
    }
    let mut count = 0;
    for line in lines {
        count += 1;
        if count > 100 || line.contains('"') || line.chars().any(char::is_control) {
            return None;
        }
        let cells: Vec<_> = line.split(',').collect();
        if cells.len() != 6
            || cells.iter().any(|s| s.is_empty() || s.len() > 256)
            || !cells[3].parse::<f64>().ok()?.is_finite()
        {
            return None;
        }
        cells[2].parse::<i64>().ok()?;
    }
    (count > 0).then_some(count)
}

#[cfg(test)]
pub(crate) fn visitor_projection(request: Request, fixture: &Fixture) -> serde_json::Value {
    evaluate(request, Some(fixture))["result"].take()
}
