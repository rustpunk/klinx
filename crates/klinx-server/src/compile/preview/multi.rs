//! One closed set of assigned inputs per isolated worker. The display
//! policy is the intersection of every participating assignment.
use super::*;
use observed::{Observations, Review};
use retained::Step;

// Only the same named Cull outputs on both compiled plans can share a
// switch. Keep the other port separate from downstream navigation.
fn cull_ports(plan: &Program, step: &Step) -> Option<[String; 2]> {
    let address = AuthoredNodeAddress::new(&[], &step.stage);
    let boundaries = plan.boundaries();
    let mut matches = boundaries.iter().filter(|b| b.address == address);
    let node = matches.next()?;
    if matches.next().is_some() || node.kind != "cull" {
        return None;
    }
    let [a, b] = node.outputs.as_slice() else {
        return None;
    };
    let (a, b) = (a.name?, b.name?);
    let other = match (a, b) {
        ("main", name) | (name, "main") if name != "main" && !name.is_empty() => name,
        _ => return None,
    };
    Some(["main".into(), other.into()])
}

fn selection_for<'a>(
    host: &'a Preview<'_>,
    plan: &'a Program,
    target: &AuthoredNodeAddress,
) -> Result<MultiSelection<'a>, Problem> {
    let selection = match host.multi_inputs(plan, target) {
        Err(Error::Unsupported) => host.partition_inputs(plan, target)?,
        result => result?,
    };
    protocol::require(
        BATCH_CAPABILITIES,
        selection
            .required_capabilities()
            .chain([BatchCapability::Outcomes]),
    )?;
    Ok(selection)
}

fn with_inputs<T>(
    host: &Preview<'_>,
    plan: &Program,
    target: &AuthoredNodeAddress,
    files: &[&Fixture],
    access: &Access<'_>,
    apply: impl FnOnce(&InputSet<'_>) -> Result<T, Problem>,
) -> Result<T, Problem> {
    let selection = selection_for(host, plan, target)?;
    let addresses = files
        .iter()
        .map(|f| AuthoredNodeAddress::new(&[], &f.adapter.binding.node))
        .collect::<Vec<_>>();
    let grants = addresses
        .iter()
        .zip(files)
        .map(|(id, f)| (id, *blake3::hash(f.csv.as_bytes()).as_bytes()))
        .collect::<Vec<_>>();
    let rows = files
        .iter()
        .zip(&addresses)
        .map(|(f, id)| f.records(|| selection.empty_row(id)))
        .collect::<Result<Vec<_>, _>>()?;
    let inputs = grants
        .iter()
        .zip(&rows)
        .map(|(&(source, revision), rows)| Snapshot {
            source,
            revision,
            rows,
            completion: Ok(()),
        })
        .collect::<Vec<_>>();
    let set = selection.bind(&grants, &inputs, access.cancel, &mut vec![0; 256 * 1024])?;
    apply(&set)
}

fn terminal(
    capture: &MultiCapture<'_>,
    access: &Access<'_>,
    name: Option<&str>,
) -> Result<usize, Problem> {
    capture
        .terminals(access)?
        .iter()
        .position(|&port| port == name)
        .ok_or(Problem::Recapture)
}

fn project<'a>(
    capture: &MultiCapture<'_>,
    access: &Access<'_>,
    index: usize,
    fields: &[&str],
    driver: Option<(&AuthoredNodeAddress, N)>,
    limit: N,
    bytes: &'a mut [u8],
) -> Result<Page<'a>, Problem> {
    let grants = fields
        .iter()
        .map(|field| Grant {
            terminal: index,
            field,
        })
        .collect::<Vec<_>>();
    let display = Display {
        terminal: index,
        grants: &grants,
        limit,
    };
    Ok(capture.inspect_outcomes(access, driver, display, bytes)?)
}

// Both live and retained saved displays use the same page-local links.
// The grants here already intersect all participating assignments.
fn saved_output(
    capture: &MultiCapture<'_>,
    access: &Access<'_>,
    index: usize,
    fields: &[&str],
    driver: Option<(&AuthoredNodeAddress, N)>,
    bytes: &mut [u8],
    key: &str,
) -> Result<serde_json::Value, Problem> {
    let grants = fields
        .iter()
        .map(|field| Grant {
            terminal: index,
            field,
        })
        .collect::<Vec<_>>();
    let display = Display {
        terminal: index,
        grants: &grants,
        limit: N::new(100).unwrap(),
    };
    let (page, triggers) =
        if fields.contains(&"$meta.synthetic") && capture.is_group_target(access)? {
            capture.inspect_with_triggers(access, driver, display, bytes)?
        } else {
            (
                capture.inspect_outcomes(access, driver, display, bytes)?,
                [0; 100],
            )
        };
    let visible = &triggers[..page.events as usize];
    let mut result = json!({(key):Observations::decode(page,index,fields)?});
    if visible.iter().any(|&event| event != 0) {
        result["triggers"] = json!(visible);
    }
    Ok(result)
}

fn capture_driver<'a>(
    set: &'a InputSet<'a>,
    access: &Access<'_>,
    driver: Option<(&AuthoredNodeAddress, N)>,
    join: bool,
    scratch: &mut [u8],
) -> Result<(MultiCapture<'a>, Option<serde_json::Value>), Problem> {
    if join && let Some((source, input)) = driver {
        protocol::require(BATCH_CAPABILITIES, [BatchCapability::JoinStops])?;
        let (capture, stops) = set.capture_following_join(access, source, input, scratch)?;
        let evidence =
            (stops.unmatched != 0 || stops.filtered_matches != 0 || stops.filtered_misses != 0)
                .then(|| {
                    json!({"source":source.node_name(),"input":input.to_string(),
                "unmatched":stops.unmatched,"filtered_matches":stops.filtered_matches,
                "filtered_misses":stops.filtered_misses})
                });
        return Ok((capture, evidence));
    }
    Ok((set.capture(access, scratch)?, None))
}

pub(super) fn run(
    request: &Request,
    first: &Fixture,
    retained: Option<&mut std::os::unix::net::UnixStream>,
    host: &Preview<'_>,
    config: &PipelineConfig,
    plan: &Program,
) -> Result<serde_json::Value, Problem> {
    let single = first.additional.is_empty();
    let origin = request.input_source.as_deref().or_else(|| {
        (single && request.input.is_some()).then_some(first.adapter.binding.node.as_str())
    });
    if !matches!(request.mode, Mode::Output | Mode::History)
        || (request.mode == Mode::History && request.output.is_some())
        || request.input.is_some() != origin.is_some()
        || (single && origin.is_some_and(|s| s != first.adapter.binding.node))
        || (retained.is_some() && request.input.is_some())
        || request.calls.is_empty() != request.contracts.is_empty()
    {
        return Err(Problem::Unsupported);
    }
    let files = std::iter::once(first)
        .chain(&first.additional)
        .collect::<Vec<_>>();
    let fields = first
        .adapter
        .binding
        .fields
        .iter()
        .filter(|field| {
            files
                .iter()
                .all(|f| f.adapter.binding.fields.contains(field))
        })
        .map(String::as_str)
        .collect::<Vec<_>>();
    let count = |n| N::new(n).unwrap();
    let cwd = std::env::current_dir().map_err(|_| Problem::Failed)?;
    let nested = !request.calls.is_empty();
    let compile = |text: &str, texts: Vec<String>| -> Result<_, Problem> {
        let config = clinker_plan::config::parse_config_without_env(text)
            .map_err(|_| Problem::InvalidYaml)?;
        let staged;
        let context = if nested {
            let path = cwd.join(uuid::Uuid::new_v4().simple().to_string());
            std::fs::create_dir(&path).map_err(|_| Problem::Failed)?;
            staged = super::super::Scratch(path);
            let contracts = request
                .contracts
                .iter()
                .zip(texts)
                .map(|(base, text)| super::super::bindings::Draft {
                    text,
                    ..base.clone()
                })
                .collect();
            stage_contracts(request, text, contracts, &staged.0)?;
            CompileContext::new(&staged.0)
        } else {
            if !klinx_core::snapshot::independent(text, &config) {
                return Err(Problem::Unsupported);
            }
            CompileContext::new(&cwd)
        };
        let plan = host.compile(&config, &context, fixture::runtime(&config, &first.vars)?)?;
        Ok((config, plan))
    };
    let nonce = *blake3::hash(uuid::Uuid::new_v4().as_bytes()).as_bytes();
    let mut hash = blake3::Hasher::new();
    for f in &files {
        hash.update(blake3::hash(f.adapter.binding.node.as_bytes()).as_bytes());
        hash.update(blake3::hash(f.csv.as_bytes()).as_bytes());
    }
    let access = Access {
        scope: Scope {
            user: nonce,
            session: nonce,
            workspace: nonce,
        },
        revision: *hash.finalize().as_bytes(),
        cancel: &Cancel::default(),
    };
    let root = Step {
        stage: request.stage.clone(),
        output: request.output.clone(),
    };
    let address = AuthoredNodeAddress::new(&request.calls, &root.stage);
    let mut scratch = vec![0; 256 * 1024];
    let mut original = vec![0; 256 * 1024];
    with_inputs(host, plan, &address, &files, &access, |set| {
        if request.mode == Mode::History {
            let driver = AuthoredNodeAddress::new(&[], origin.ok_or(Problem::Denied)?);
            return Journey {
                host,
                plan,
                files: &files,
                fields: &fields,
                access: &access,
                driver,
                ordinal: request.input.ok_or(Problem::Denied)?,
            }
            .collect(set, &address, &mut scratch);
        }
        // Bound total projection bytes independently of graph fan-in.
        let arms = set.target_arms();
        let keep = retained.is_some() && (1..=8).contains(&arms.clone().count());
        if retained.is_some() {
            protocol::require(BATCH_CAPABILITIES, [BatchCapability::Replay])?;
        }
        let driver_source = origin.map(|name| AuthoredNodeAddress::new(&[], name));
        let driver = driver_source.as_ref().zip(request.input);
        let (paused, stops) = if keep {
            protocol::require(BATCH_CAPABILITIES, [BatchCapability::RetainedIngress])?;
            (set.capture_with_ingress(&access, &mut scratch)?, None)
        } else {
            let join = driver.is_some()
                && plan
                    .boundaries()
                    .iter()
                    .any(|b| b.address == address && b.kind == "combine");
            capture_driver(set, &access, driver, join, &mut scratch)?
        };
        let index = terminal(&paused, &access, root.output.as_deref())?;
        let Some(socket) = retained else {
            let mut result = saved_output(
                &paused,
                &access,
                index,
                &fields,
                driver,
                &mut original,
                "display",
            )?;
            if let Some(stops) = stops {
                result["join_stops"] = stops;
            }
            if root.output.is_some()
                && plan
                    .boundaries()
                    .into_iter()
                    .any(|b| b.address == address && b.kind == "route")
            {
                let failures = paused.inspect_route_failures(
                    &access,
                    driver,
                    count(100),
                    &mut scratch[..16384],
                )?;
                let sources = files
                    .iter()
                    .map(|f| f.adapter.binding.node.as_str())
                    .collect::<Vec<_>>();
                observed::attach_failures(&mut result, failures, &sources)?;
            }
            if let Some(driver) = driver
                && root.output.is_some()
            {
                let ports = paused.terminals(&access)?;
                // The signed assignment permits this driver's association with
                // every named output. Keep whole-batch counts private.
                let mut reached = [false; 8];
                let incomplete = ports.len() > reached.len();
                let mut observed = Vec::new();
                if !incomplete {
                    protocol::require(BATCH_CAPABILITIES, [BatchCapability::DriverDestinations])?;
                    paused.observed_terminals(
                        &access,
                        driver.0,
                        driver.1,
                        &mut reached[..ports.len()],
                    )?;
                    for (name, seen) in ports.iter().zip(reached) {
                        if seen {
                            observed.push(name.ok_or(Problem::Failed)?);
                        }
                    }
                }
                result["routes"] = json!({"observed":observed,"incomplete":incomplete});
            }
            return Ok(result);
        };
        let mut cursor = None;
        retained::edits(socket, |text, advance, contracts| {
            if contracts.len() != request.contracts.len() || (nested && advance.is_some()) {
                return Err(Problem::Denied);
            }
            let digest = blake3::hash(text.as_bytes());
            let at_pause = advance.is_none();
            let step = continuation::resolve(&mut cursor, digest, &root, advance)?;
            let unchanged = text == request.draft.text
                && contracts
                    .iter()
                    .zip(&request.contracts)
                    .all(|(a, b)| a == &b.text);
            let (edit, new) = compile(text, contracts)?;
            for f in &files {
                let name = &f.adapter.binding.node;
                if source(config, name)? != source(&edit, name)? {
                    return Err(Problem::Recapture);
                }
            }
            let target = AuthoredNodeAddress::new(&request.calls, &step.stage);
            let mut compare = |baseline: &MultiCapture<'_>,
                               scratch: &mut [u8]|
             -> Result<_, Problem> {
                let name = step.output.as_deref();
                let index = terminal(baseline, &access, name)?;
                if unchanged {
                    baseline.verify(&access, scratch)?;
                    return saved_output(
                        baseline,
                        &access,
                        index,
                        &fields,
                        None,
                        &mut original,
                        "saved",
                    );
                }
                let membership = |program: &Program, capture: &MultiCapture<'_>, buf: &mut [u8]| {
                    observed::routes::scan(program, &target, |_, name| {
                        let terminal = terminal(capture, &access, Some(name))?;
                        let page = project(capture, &access, terminal, &[], None, count(100), buf)?;
                        Observations::decode(page, terminal, &[])
                    })
                };
                let failures = |program: &Program, capture: &MultiCapture<'_>, buf: &mut [u8]| {
                    if !program
                        .boundaries()
                        .iter()
                        .any(|b| b.address == target && b.kind == "route")
                    {
                        return Ok(None);
                    }
                    let page = capture.inspect_route_failures(
                        &access,
                        None,
                        count(100),
                        &mut buf[..16384],
                    )?;
                    let sources = files
                        .iter()
                        .map(|f| f.adapter.binding.node.as_str())
                        .collect::<Vec<_>>();
                    observed::decode_failures(page, &sources)
                };
                let before_failures = failures(plan, baseline, &mut original)?;
                let left = membership(plan, baseline, &mut original)?;
                let page = project(
                    baseline,
                    &access,
                    index,
                    &fields,
                    None,
                    count(100),
                    &mut original,
                )?;
                with_inputs(host, &new, &target, &files, &access, |updated| {
                    let replay = baseline.replay(&access, updated, scratch)?;
                    let new_index = terminal(&replay, &access, name)?;
                    let right = if left.is_some() {
                        membership(&new, &replay, scratch)?
                    } else {
                        None
                    };
                    let after_failures = failures(&new, &replay, scratch)?;
                    let after = project(
                        &replay,
                        &access,
                        new_index,
                        &fields,
                        None,
                        count(100),
                        scratch,
                    )?;
                    Ok(
                        json!({"review":Review::verified(&target,name,&fields,(page,index),(after,new_index))?.with_routes(left,right).with_failures(before_failures,after_failures)}),
                    )
                })
            };
            let mut result = if step.stage == root.stage {
                match compare(&paused, &mut scratch) {
                    Ok(result) => result,
                    Err(Problem::Budget) if at_pause && !nested => {
                        // The process high-water mark can prevent even verification.
                        // Inspect only the sealed root under the original grants. Never
                        // present its rows as verified replay or grant a continuation.
                        cursor = None;
                        let mut result = saved_output(
                            &paused,
                            &access,
                            index,
                            &fields,
                            None,
                            &mut original,
                            "captured",
                        )?;
                        profile_roles(&mut result, &root.stage, config, config);
                        result["problem"] = json!(Problem::Budget);
                        result["step"] = json!(root);
                        result["next"] = json!([]);
                        return Ok(result);
                    }
                    Err(problem) => return Err(problem),
                }
            } else {
                with_inputs(host, plan, &target, &files, &access, |base| {
                    protocol::require(BATCH_CAPABILITIES, [BatchCapability::Downstream])?;
                    let baseline = paused.capture_downstream(&access, base, &mut scratch)?;
                    compare(&baseline, &mut scratch)
                })?
            };
            if at_pause && keep {
                let mut inputs = Vec::new();
                for (index, (arm, producer)) in arms.clone().enumerate() {
                    let grants = fields
                        .iter()
                        .map(|field| Grant {
                            terminal: index,
                            field,
                        })
                        .collect::<Vec<_>>();
                    let page = paused.inspect_ingress(
                        &access,
                        Display {
                            terminal: index,
                            grants: &grants,
                            limit: count(100),
                        },
                        &mut original,
                    )?;
                    let display = Observations::decode(page, index, &fields)?;
                    inputs.push(json!({"producer":arm.producer,"calls":producer.call_path(),"qualifier":arm.qualifier,"port":arm.port,"display":display}));
                }
                // Only complete, unfiltered original pages share this ordering.
                // Never send private event sequences or pair with the edited inputs.
                let before = if unchanged {
                    &result["saved"]
                } else {
                    &result["review"]["baseline"]
                };
                if before["coverage"] == "complete"
                    && inputs
                        .iter()
                        .all(|arm| arm["display"]["coverage"] == "complete")
                    && let Some(links) = paused.retained_join_links(&access)?
                {
                    if inputs.len() != 2
                        || before["events"].as_array().map(Vec::len) != Some(links.rows().len())
                    {
                        return Err(Problem::Failed);
                    }
                    for (i, arm) in inputs.iter_mut().enumerate() {
                        let role = if i == links.driver {
                            "driver"
                        } else {
                            "lookup"
                        };
                        let rows = links.rows().iter().map(|r| r[i]).collect::<Vec<_>>();
                        arm["join"] = json!({"role":role,"rows":rows});
                    }
                    // Explicit test assignments grant both input associations.
                    // A legacy reader has no such grant. Only transmit bounded
                    // page positions, never private sequence IDs or raw values.
                    if files.iter().all(|file| !file.adapter.binding.legacy)
                        && BATCH_CAPABILITIES.contains(&BatchCapability::FilteredJoinPairs)
                        && let Some(pairs) = paused.retained_filtered_matches(&access)?
                    {
                        let len = |arm: usize| {
                            inputs[arm]["display"]["events"]
                                .as_array()
                                .map(Vec::len)
                                .ok_or(Problem::Failed)
                        };
                        let drivers = len(links.driver)?;
                        let lookups = len(1 - links.driver)?;
                        let mut filtered = vec![Vec::new(); drivers];
                        for (driver, lookup) in pairs {
                            if driver == 0 || lookup == 0 || usize::from(lookup) > lookups {
                                return Err(Problem::Failed);
                            }
                            filtered
                                .get_mut(usize::from(driver) - 1)
                                .ok_or(Problem::Failed)?
                                .push(lookup);
                        }
                        if filtered.iter().any(|matches| !matches.is_empty()) {
                            inputs[links.driver]["join"]["filtered"] = json!(filtered);
                        }
                    }
                    // The source and ordinal may identify multiple probes.
                    // Only bind an explicit miss to its original driver slot.
                    if files.iter().all(|file| !file.adapter.binding.legacy)
                        && BATCH_CAPABILITIES.contains(&BatchCapability::RetainedJoinMisses)
                        && let Some(misses) = paused.retained_join_misses(&access)?
                    {
                        use clinker_exec::preview::JoinMiss;
                        let drivers = inputs[links.driver]["display"]["events"]
                            .as_array()
                            .ok_or(Problem::Failed)?
                            .len();
                        let mut outcomes = vec![None; drivers];
                        for (position, decision) in misses {
                            let slot = outcomes
                                .get_mut(
                                    usize::from(position)
                                        .checked_sub(1)
                                        .ok_or(Problem::Failed)?,
                                )
                                .ok_or(Problem::Failed)?;
                            if slot.is_some() {
                                return Err(Problem::Failed);
                            }
                            *slot = Some(match decision {
                                JoinMiss::Skipped => "skipped",
                                JoinMiss::Filtered => "filtered",
                                JoinMiss::Emitted => "emitted",
                                _ => return Err(Problem::Unsupported),
                            });
                        }
                        if outcomes.iter().any(Option::is_some) {
                            inputs[links.driver]["join"]["misses"] = json!(outcomes);
                        }
                    }
                }
                result["ingress"] = json!(inputs);
            }
            if nested {
                result["calls"] = json!(request.calls);
                result["next"] = json!([]);
                result["step"] = json!(step);
                if unchanged {
                    attach_roles(&mut result["saved"], plan.field_roles(&address));
                } else {
                    attach_roles(
                        &mut result["review"]["baseline"],
                        plan.field_roles(&address),
                    );
                    attach_roles(&mut result["review"]["edited"], new.field_roles(&address));
                }
                return Ok(result);
            }
            profile_roles(&mut result, &step.stage, config, &edit);
            let next = continuation::successors((config, plan), (&edit, &new), &step, Some(host));
            result["step"] = json!(step);
            result["next"] = json!(next);
            let mut permitted = next;
            if let Some(ports) = cull_ports(plan, &step)
                && cull_ports(&new, &step).as_ref() == Some(&ports)
                && let Some(current) = &step.output
                && ports.contains(current)
            {
                result["cull_ports"] = json!(ports);
                permitted.extend(
                    ports
                        .into_iter()
                        .filter(|name| name != current)
                        .map(|output| Step {
                            stage: step.stage.clone(),
                            output: Some(output),
                        }),
                );
            }
            cursor = Some((digest, permitted));
            Ok(result)
        });
        Ok(json!(null))
    })
}

// Reconstruct only the selected driver path from the same frozen files.
// Every stage uses the full lease's field intersection, including when
// an earlier stage needs fewer source files than the selected target.
struct Journey<'a> {
    host: &'a Preview<'a>,
    plan: &'a Program,
    files: &'a [&'a Fixture],
    fields: &'a [&'a str],
    access: &'a Access<'a>,
    driver: AuthoredNodeAddress,
    ordinal: N,
}

type Ports = Vec<(Option<String>, serde_json::Value, Option<[u8; 8]>)>;

fn restrict_history_input(
    page: &mut serde_json::Value,
    visible: impl Fn(&str) -> bool,
) -> Result<(), Problem> {
    let mut removed = false;
    for event in page["events"].as_array_mut().ok_or(Problem::Failed)? {
        if let Some(cells) = event["cells"].as_array_mut() {
            let width = cells.len();
            cells.retain(|cell| cell["name"].as_str().is_some_and(&visible));
            removed |= cells.len() != width;
        }
    }
    if removed {
        // The producer's byte count includes fields outside the child contract.
        page.as_object_mut()
            .ok_or(Problem::Failed)?
            .remove("display_bytes");
        page["restricted"] = json!(true);
    }
    Ok(())
}

// A history may use several projections of the same frozen inputs. Only
// publish ranks when the complete driver stream is present on both sides.
fn group_links(kind: &str, before: &serde_json::Value, after: &Ports) -> bool {
    let count = before["events"].as_array().map_or(0, Vec::len);
    if !matches!(kind, "reshape" | "cull")
        || !(1..=8).contains(&count)
        || before["coverage"] != "complete"
    {
        return false;
    }
    let mut seen = [false; 8];
    for (_, display, links) in after {
        let (Some(events), Some(links)) = (display["events"].as_array(), links) else {
            return false;
        };
        if display["coverage"] != "complete" || events.len() > links.len() {
            return false;
        }
        for &rank in &links[..events.len()] {
            let i = usize::from(rank);
            if i == 0 || i > count || (kind == "cull" && seen[i - 1]) {
                return false;
            }
            seen[i - 1] = true;
        }
    }
    seen[..count].iter().all(|&v| v)
}

type Projection = (Ports, Option<observed::Failures>, Option<serde_json::Value>);

impl Journey<'_> {
    fn project(
        &self,
        set: &InputSet<'_>,
        scratch: &mut [u8],
        kind: &str,
    ) -> Result<Projection, Problem> {
        let (capture, stops) = capture_driver(
            set,
            self.access,
            Some((&self.driver, self.ordinal)),
            kind == "combine",
            scratch,
        )?;
        let names = capture.terminals(self.access)?;
        let mut bytes = [0; 16384];
        if names.len() > 8 {
            // Authenticate the requested ordinal even when this target is
            // too wide to enumerate. The history will mark this stage limited.
            project(
                &capture,
                self.access,
                0,
                &[],
                Some((&self.driver, self.ordinal)),
                N::MIN,
                &mut bytes,
            )?;
            return Ok((Vec::new(), None, None));
        }
        let grants = (0..names.len())
            .flat_map(|terminal| {
                self.fields
                    .iter()
                    .map(move |field| Grant { terminal, field })
            })
            .collect::<Vec<_>>();
        let ports = names
            .iter()
            .enumerate()
            .map(|(index, name)| {
                let display = Display {
                    terminal: index,
                    grants: &grants,
                    limit: N::new(8).unwrap(),
                };
                let driver = (&self.driver, self.ordinal);
                let (page, links) = if self.fields.contains(&"$meta.synthetic")
                    && capture.is_group_target(self.access)?
                {
                    capture.inspect_group_history(self.access, driver, display, &mut bytes)?
                } else {
                    (
                        capture.inspect_outcomes(self.access, Some(driver), display, &mut bytes)?,
                        None,
                    )
                };
                Ok((
                    name.map(str::to_owned),
                    json!(Observations::decode(page, index, self.fields)?),
                    links,
                ))
            })
            .collect::<Result<Ports, Problem>>()?;
        let failures = if kind == "route" {
            let page = capture.inspect_route_failures(
                self.access,
                Some((&self.driver, self.ordinal)),
                N::new(8).unwrap(),
                &mut bytes,
            )?;
            observed::decode_failures(page, &[self.driver.node_name()])?
        } else {
            None
        };
        Ok((ports, failures, stops))
    }

    fn collect(
        &self,
        set: &InputSet<'_>,
        target: &AuthoredNodeAddress,
        scratch: &mut [u8],
    ) -> Result<serde_json::Value, Problem> {
        use std::collections::{HashMap, HashSet};
        let deadline = Instant::now() + Duration::from_secs(4);
        // Authenticate and execute the full target before exposing a prefix.
        let boundaries = self.plan.boundaries();
        let target_kind = boundaries
            .iter()
            .find(|b| b.address == *target)
            .ok_or(Problem::Unsupported)?
            .kind;
        let route = target_kind == "route";
        let (terminal, mut target_failures, mut target_stops) =
            self.project(set, scratch, target_kind)?;
        let arms = set.scoped_driving_arms().collect::<Vec<_>>();
        let mut upstream = HashSet::from([target]);
        for &(consumer, _, producer) in arms.iter().rev() {
            if upstream.contains(consumer) {
                upstream.insert(producer);
            }
        }
        let source = self.driver.node_name();
        if !upstream.contains(&self.driver) {
            return Err(Problem::Unsupported);
        }
        let fixture = self
            .files
            .iter()
            .find(|f| f.adapter.binding.node == source)
            .ok_or(Problem::Denied)?;
        let initial =
            fixture.sample(self.fields, Some(self.ordinal), Some(source))?["display"].take();
        let mut pages = HashMap::from([(&self.driver, vec![(None, initial, None)])]);
        // Reserve the target scans, including the single wide-route validation.
        let mut remaining = 24usize - terminal.len().max(1) - usize::from(route);
        let mut reachable = HashSet::from([&self.driver]);
        let mut history = Vec::new();
        let mut limited = false;
        let mut rest = arms.as_slice();
        while let Some(first) = rest.first() {
            let address = first.0;
            let name = address.node_name();
            let count = rest.iter().take_while(|a| a.0 == address).count();
            let (group, tail) = rest.split_at(count);
            rest = tail;
            if !upstream.contains(address) {
                continue;
            }
            let inputs = group
                .iter()
                .filter(|a| reachable.contains(a.2))
                .collect::<Vec<_>>();
            if inputs.is_empty() {
                continue;
            }
            reachable.insert(address);
            if history.len() >= 12 || Instant::now() >= deadline {
                limited = true;
                break;
            }
            let boundary = boundaries
                .iter()
                .find(|b| &b.address == address)
                .ok_or(Problem::Unsupported)?;
            let kind = boundary.kind;
            let selection = selection_for(self.host, self.plan, address)?;
            let subset = self
                .files
                .iter()
                .copied()
                .filter(|f| {
                    selection
                        .sources()
                        .any(|s| s.node_name() == f.adapter.binding.node)
                })
                .collect::<Vec<_>>();
            let mut entry = json!({"calls":address.call_path(),"stage":name,"kind":kind,"can_visit":subset.len()==self.files.len()});
            let outputs = boundary.outputs.len();
            let scans = outputs + usize::from(kind == "route");
            if outputs > 8 || (address != target && scans > remaining) {
                limited = true;
                entry["gap"] = json!("Outside the history output budget.");
                history.push(entry);
                continue;
            }
            let (after, failures, stops) = if address == target {
                (
                    terminal.clone(),
                    target_failures.take(),
                    target_stops.take(),
                )
            } else {
                remaining -= scans;
                with_inputs(
                    self.host,
                    self.plan,
                    address,
                    &subset,
                    self.access,
                    |bound| self.project(bound, scratch, kind),
                )?
            };
            // Only the actual producer port feeds this edge.
            let before = match inputs.as_slice() {
                [(_, arm, producer)] => pages.get(producer).and_then(|ports| {
                    ports.iter().find(|(port, _, _)| {
                        port.as_deref() == arm.port
                            || (arm.port.is_none()
                                && port.as_deref() == Some("main")
                                && boundaries
                                    .iter()
                                    .any(|b| &b.address == *producer && b.kind == "cull"))
                    })
                }),
                _ => None,
            };
            if let Some((_, display, _)) = before {
                let linked = group_links(kind, display, &after);
                entry["before"] = display.clone();
                if !address.call_path().is_empty() {
                    // A parent can carry columns the composition cannot name.
                    // Intersect visibility across possible positional inputs.
                    let matching = boundary
                        .inputs
                        .iter()
                        .filter(|input| input.name == inputs[0].1.qualifier);
                    restrict_history_input(&mut entry["before"], |name| {
                        matching.clone().next().is_some()
                            && matching.clone().all(|input| {
                                input.row.is_some_and(|row| {
                                    row.field_names().any(|field| {
                                        field.qualifier.is_none()
                                            && field.name.as_ref() == name
                                            && row.is_nameable(field)
                                    })
                                })
                            })
                    })?;
                }
                entry["after"] = serde_json::Value::Array(
                    after
                        .iter()
                        .map(|(port, display, links)| {
                            let mut value = json!({"port":port,"display":display});
                            if linked && let Some(links) = links {
                                let n = display["events"].as_array().map_or(0, Vec::len);
                                value["input_events"] = json!(&links[..n]);
                            }
                            value
                        })
                        .collect(),
                );
                if let Some(failures) = failures {
                    entry["route_failures"] = json!(failures);
                }
                if let Some(stops) = stops {
                    entry["join_stops"] = stops;
                }
                history::annotate_schema(&mut entry, boundary, self.fields);
            } else {
                entry["gap"] = json!("No unique driving input port for this step.");
            }
            pages.insert(address, after);
            history.push(entry);
        }
        Ok(json!({"history":history,"limited":limited}))
    }
}

#[cfg(test)]
mod grouped_worker {
    use super::*;
    use std::{
        io::{Read, Write},
        os::unix::net::UnixStream,
    };

    #[test]
    fn history_does_not_retain_metadata_from_parent_only_columns() {
        let mut page = json!({"events":[{"cells":[{"name":"amount"},{"name":"extra"}]}],
            "display_bytes":250,"restricted":false});
        let original = page.clone();
        restrict_history_input(&mut page, |_| true).unwrap();
        assert_eq!(page, original);
        restrict_history_input(&mut page, |name| name == "amount").unwrap();
        assert_eq!(
            page,
            json!({"events":[{"cells":[{"name":"amount"}]}],"restricted":true})
        );
    }

    fn sample() -> (Request, Fixture) {
        let rules = &ORDERS[ORDERS.find("  - type: reshape\n").unwrap()
            ..ORDERS
                .find("  - type: combine\n    name: audit_joined")
                .unwrap()];
        let text = format!(
            r#"pipeline:
  name: review_groups
nodes:
  - type: source
    name: product_enriched
    config:
      name: product_enriched
      type: csv
      path: sample.csv
      schema:
        - {{ name: order_id, type: string }}
        - {{ name: order_date, type: string }}
        - {{ name: line_total, type: float }}
        - {{ name: review_state, type: string }}
{rules}  - type: sink
    name: kept
    input: cull_manual_review
    config: {{ name: kept, type: csv, path: kept.csv }}
  - type: sink
    name: removed
    input: cull_manual_review.manual_review
    config: {{ name: removed, type: csv, path: removed.csv }}
"#
        );
        let vars = Default::default();
        let binding = fixture::Binding {
            node: "product_enriched".into(),
            fields: ["order_id", "review_state", "$meta.synthetic"]
                .map(String::from)
                .to_vec(),
            legacy: false,
        };
        let adapter = fixture::adapters(&text, vec![binding], &vars)
            .pop()
            .unwrap()
            .unwrap();
        let fixture = Fixture { adapter, vars, additional:vec![], csv:"order_id,order_date,line_total,review_state\nA,2026-01-02,500,pending\nB,2026-01-01,20,pending\nA,2026-01-01,499,pending\n".into() };
        let request = serde_json::from_value(json!({"draft":{"text":text,"identity":{"document":{"workspace":"test","path":"pipeline.yaml"},"draft_revision":"1","inputs_revision":"1","target":"$document","channel":null}},"stage":"cull_manual_review","mode":"output","output":"manual_review","input":null})).unwrap();
        (request, fixture)
    }

    #[test]
    fn pinned_cull_reports_destinations_without_disclosing_other_rows_or_totals() {
        let (mut request, fixture) = sample();
        request.input_source = Some("product_enriched".into());
        for (ordinal, expected) in [(1, "manual_review"), (2, "main")] {
            request.input = N::new(ordinal);
            let result = super::super::run(&request, Some(&fixture), None).unwrap();
            assert_eq!(
                result["routes"],
                json!({"observed":[expected],"incomplete":false})
            );
            assert_eq!(result.as_object().unwrap().len(), 2);
            let events = result["display"]["events"].as_array().unwrap();
            assert_eq!(events.len(), if ordinal == 1 { 2 } else { 0 });
            let input = ordinal.to_string();
            assert!(
                events
                    .iter()
                    .all(|event| event["input"].as_str() == Some(input.as_str()))
            );
        }
        request.input = N::new(4);
        assert!(matches!(
            super::super::run(&request, Some(&fixture), None),
            Err(Problem::Denied)
        ));
    }

    #[test]
    fn grouped_ports_and_history() {
        let (mut request, fixture) = sample();
        let read = |r: &Request| super::super::run(r, Some(&fixture), None).unwrap();
        let removed = read(&request);
        let events = removed["display"]["events"].as_array().unwrap();
        assert_eq!(events.len(), 3);
        assert!(
            events[2]["cells"]
                .as_array()
                .unwrap()
                .iter()
                .any(|c| c["name"] == "$meta.synthetic" && c["value"] == true)
        );
        assert!(!removed.to_string().contains("$meta.mutated_by"));
        request.output = Some("main".into());
        assert_eq!(
            read(&request)["display"]["events"]
                .as_array()
                .unwrap()
                .len(),
            1
        );
        request.mode = Mode::History;
        request.output = None;
        request.input = Some(N::MIN);
        request.input_source = Some("product_enriched".into());
        let trail = read(&request);
        assert_eq!(trail["history"].as_array().unwrap().len(), 2);
        assert_eq!(
            trail["history"][1]["after"][1]["display"]["events"]
                .as_array()
                .unwrap()
                .len(),
            2
        );
        assert_eq!(
            trail["history"][0]["after"][0]["input_events"],
            json!([1, 1])
        );
        assert_eq!(
            trail["history"][1]["after"][1]["input_events"],
            json!([1, 2])
        );
        request.input_source = Some("other".into());
        assert!(super::super::run(&request, Some(&fixture), None).is_err());
    }

    fn receive(socket: &mut UnixStream) -> Vec<u8> {
        let mut size = [0; 8];
        socket.read_exact(&mut size).unwrap();
        let mut body = vec![0; u64::from_be_bytes(size) as usize];
        socket.read_exact(&mut body).unwrap();
        body
    }

    #[test]
    fn retained_group_edit_visits_both_ports() {
        let (mut request, fixture) = sample();
        request.stage = "synthesize_review_rows".into();
        request.output = None;
        let edit = request
            .draft
            .text
            .replace("line_total >= 500", "line_total > 500");
        let (mut client, mut server) = UnixStream::pair().unwrap();
        let worker = std::thread::spawn(move || {
            super::super::run(&request, Some(&fixture), Some(&mut server)).unwrap()
        });
        assert_eq!(receive(&mut client), b"ready");
        let mut compare = |text: &str, step: serde_json::Value| {
            let data = serde_json::to_vec(&(text, step, Vec::<String>::new())).unwrap();
            client
                .write_all(&(data.len() as u64).to_be_bytes())
                .unwrap();
            client.write_all(&data).unwrap();
            serde_json::from_slice::<serde_json::Value>(&receive(&mut client)).unwrap()
        };
        for port in ["main", "manual_review"] {
            let root = compare(&edit, json!(null));
            assert!(root.get("cull_ports").is_none());
            let next = json!({"stage":"cull_manual_review","output":port});
            assert!(
                root["next"]
                    .as_array()
                    .is_some_and(|choices| choices.contains(&next)),
                "{root}"
            );
            let visit = compare(&edit, next.clone());
            assert_eq!(visit["step"], next, "{visit}");
            assert!(visit["review"].is_object());
            assert_eq!(visit["cull_ports"], json!(["main", "manual_review"]));
            let other = if port == "main" {
                "manual_review"
            } else {
                "main"
            };
            let switch = json!({"stage":"cull_manual_review","output":other});
            let sibling = compare(&edit, switch.clone());
            assert_eq!(sibling["step"], switch);
            assert_eq!(sibling["review"]["output"], other);
            assert!(!sibling.to_string().contains("$meta.mutated_by"));
            assert_eq!(
                compare(&format!("{edit}\n"), next.clone())["problem"],
                "recapture"
            );
            assert_eq!(
                compare(
                    &edit,
                    json!({"stage":"cull_manual_review","output":"invalid"})
                )["problem"],
                "recapture"
            );
            assert_eq!(compare(&edit, next.clone())["step"], next);
        }
        let renamed = edit
            .replace("removed_to: manual_review", "removed_to: other")
            .replace(
                "cull_manual_review.manual_review",
                "cull_manual_review.other",
            );
        let main = json!({"stage":"cull_manual_review","output":"main"});
        assert_eq!(compare(&renamed, json!(null))["next"], json!([main]));
        let only = compare(&renamed, main);
        assert!(only.get("cull_ports").is_none());
        for name in ["manual_review", "other"] {
            assert_eq!(
                compare(
                    &renamed,
                    json!({"stage":"cull_manual_review","output":name})
                )["problem"],
                "recapture"
            );
        }
        drop(client);
        worker.join().unwrap();
    }
}
