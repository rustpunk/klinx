//! End-to-end checks for the build-gated preview worker.
#![cfg(all(target_os = "linux", feature = "debugger"))]

#[path = "../src/compile/preview/comparison.rs"]
mod comparison;
#[path = "../src/compile/preview/observed.rs"]
mod observed;
#[path = "preview/partition.rs"]
mod partition;
#[path = "../src/compile/preview/paused.rs"]
mod paused;
#[path = "../src/compile/preview/protocol.rs"]
mod protocol;
#[path = "preview/worker.rs"]
mod worker;

use clinker_exec::preview::*;
use protocol::HOST;
use std::{
    num::{NonZeroU64 as N, NonZeroUsize},
    time::Duration,
};

const ORDERS: &str =
    include_str!("../../../examples/pipelines/layout_benchmark_order_lifecycle.yaml");

fn check_page(page: Page<'_>, terminal: usize, rows: &[(&str, &str)], direct_transform: bool) {
    use serde_json::{Value as Json, json};
    assert_eq!(page.end, End::Complete);
    assert_eq!(page.events, rows.len() as u64);
    assert_eq!(page.restricted, !rows.is_empty());
    let lines = std::str::from_utf8(page.json).unwrap().lines();
    assert_eq!(lines.clone().count(), rows.len());
    for (index, (line, (reference, total))) in lines.zip(rows).enumerate() {
        let event: Json = serde_json::from_str(line).unwrap();
        assert_eq!(event["terminal"], terminal);
        assert_eq!(event["version"], HOST.display);
        assert_eq!(event["outcome"], "row");
        if direct_transform {
            assert_eq!(event["input"], (index + 1).to_string());
            assert_eq!(event.as_object().unwrap().len(), 5);
        } else {
            assert_eq!(event.as_object().unwrap().len(), 4);
        }
        let mut visible = Vec::new();
        let cells = event["cells"].as_array().unwrap();
        for cell in cells {
            if cell["status"] == "redacted" {
                assert!(cell["name"].is_string());
                assert_eq!(cell.as_object().unwrap().len(), 2);
            } else {
                visible.push(cell.clone());
            }
        }
        assert!(cells.len() > 2);
        assert_eq!(visible.len(), 2);
        for (name, kind, value) in [
            ("order_ref", "string", reference),
            ("line_total", "float", total),
        ] {
            assert!(
                visible.contains(&json!({"name":name,"kind":kind,"value":value,"status":"value"}))
            );
        }
    }
}

fn budget() -> Budget {
    Budget {
        limits: Limits {
            sources: N::MIN,
            scan: N::new(20).unwrap(),
            rows: N::new(60).unwrap(),
            bytes: N::new(1 << 20).unwrap(),
        },
        memory: N::new(1 << 20).unwrap(),
        spill: N::new(1 << 20).unwrap(),
        atoms: NonZeroUsize::new(256).unwrap(),
        lifetime: Duration::from_secs(60),
    }
}

fn order_rows(selection: &Selection<'_>) -> [Record; 3] {
    [
        ("7", 499.0, "normal"),
        ("7", 500.0, "normal"),
        ("8", 100.0, "urgent"),
    ]
    .map(|(id, price, priority)| {
        let mut row = selection.empty_row().unwrap();
        for (key, val) in [
            ("order_id", id),
            ("order_date", "2026-12-21"),
            ("product_code", "P"),
            ("priority_level", priority),
        ] {
            row.set(key, Value::string_unique(val));
        }
        row.set("quantity", Value::Integer(1));
        row.set("unit_price", Value::Float(price));
        row
    })
}

fn owner(cancel: &Cancel) -> Access<'_> {
    Access {
        scope: Scope {
            user: [1; 32],
            workspace: [2; 32],
            session: [3; 32],
        },
        revision: [4; 32],
        cancel,
    }
}

fn edited_orders() -> PipelineConfig {
    parse_config(&ORDERS.replace(
        "high_value: \"line_total >= 500\"",
        "high_value: \"line_total > 500\"",
    ))
    .unwrap()
}

#[test]
fn incompatible_preview_versions_fail_before_opening_a_session() {
    assert_eq!(HOST, VERSIONS);
    let root = std::env::current_dir().unwrap();
    for delta in [-1, 1] {
        let skew = |version: u16| version.checked_add_signed(delta).unwrap();
        for candidate in [
            Versions {
                protocol: skew(HOST.protocol),
                ..HOST
            },
            Versions {
                display: skew(HOST.display),
                ..HOST
            },
            Versions {
                capsule: skew(HOST.capsule),
                ..HOST
            },
            Versions {
                frame: skew(HOST.frame),
                ..HOST
            },
        ] {
            assert!(matches!(
                Preview::negotiate(candidate, budget(), &root, Cancel::default()),
                Err(Error::Version)
            ));
        }
    }
}

#[test]
fn order_lifecycle() {
    let budget = budget();
    let root = std::env::current_dir().unwrap();
    use Capability::*;
    assert_eq!(
        CAPABILITIES,
        &[
            Before,
            After,
            SingleVirtualSource,
            RowTransform,
            RowRoute,
            InspectInput,
            Baseline,
            Edit
        ]
    );
    let revoke = Cancel::default();
    let preview = Preview::negotiate(HOST, budget, &root, revoke.clone()).unwrap();
    let config = parse_config(ORDERS).unwrap();
    let program = preview
        .compile(&config, &CompileContext::new(&root), Default::default())
        .unwrap();
    let source = AuthoredNodeAddress::new(&[], "orders");
    let target = Selector {
        address: AuthoredNodeAddress::new(&[], "split_priority"),
        port: None,
    };
    let route = program
        .boundaries()
        .into_iter()
        .find(|b| b.address == target.address)
        .unwrap();
    assert_eq!(
        route
            .outputs
            .iter()
            .map(|port| port.name.unwrap())
            .collect::<Vec<_>>(),
        ["urgent", "high_value", "standard"]
    );
    for (name, reason) in [
        ("routed_orders", ReplayRequirement::AllArms),
        ("product_enriched", ReplayRequirement::AllArms),
        (
            "synthesize_review_rows",
            ReplayRequirement::CompletePartition,
        ),
        ("cull_manual_review", ReplayRequirement::CompletePartition),
    ] {
        for phase in [Phase::Before, Phase::After] {
            let endpoint = Selector {
                address: AuthoredNodeAddress::new(&[], name),
                port: None,
            };
            assert!(
                matches!(preview.select(&program,source.clone(),endpoint,phase),Err(Error::Requirement(r)) if r==reason)
            );
        }
    }
    let ingress = preview
        .select(&program, source.clone(), target.clone(), Phase::Before)
        .unwrap();
    let phase = Phase::After;
    let selection = preview
        .select(&program, source.clone(), target.clone(), phase)
        .unwrap();
    let config2 = edited_orders();
    let changed = preview
        .compile(&config2, &CompileContext::new(&root), Default::default())
        .unwrap();
    let second = preview
        .select(&changed, source.clone(), target, phase)
        .unwrap();
    let rows = order_rows(&selection);
    let cancel = Cancel::default();
    let access = owner(&cancel);
    let mut read = [0; 16384];
    let mut write = [0; 16384];
    let snapshot = || Snapshot {
        source: &source,
        revision: access.revision,
        rows: &rows,
        completion: Ok(()),
    };
    let mut before = ingress.capture(&access, snapshot(), &mut write).unwrap();
    let mut base = selection.capture(&access, snapshot(), &mut write).unwrap();
    for scope in [
        Scope {
            user: [9; 32],
            ..access.scope
        },
        Scope {
            workspace: [9; 32],
            ..access.scope
        },
        Scope {
            session: [9; 32],
            ..access.scope
        },
    ] {
        let other = Access { scope, ..access };
        assert!(matches!(
            selection.summary(&mut base, &other),
            Err(Error::Denied)
        ));
        read.fill(1);
        write.fill(1);
        assert!(matches!(
            selection.inspect(
                &mut base,
                &other,
                Display {
                    terminal: 0,
                    grants: &[Grant {
                        terminal: 0,
                        field: "order_ref"
                    }],
                    limit: N::MIN,
                },
                &mut read,
                &mut write
            ),
            Err(Error::Denied)
        ));
        assert!(read.iter().chain(&write).all(|&byte| byte == 0));
        assert!(matches!(
            selection.replay(&mut base, &other, &second, &mut read, &mut write),
            Err(Error::Denied)
        ));
    }
    assert!(matches!(
        selection.capture(
            &access,
            Snapshot {
                revision: [5; 32],
                ..snapshot()
            },
            &mut write
        ),
        Err(Error::Incompatible)
    ));
    let incomplete = selection
        .capture(
            &access,
            Snapshot {
                completion: Err(ReadFailure::Incomplete),
                ..snapshot()
            },
            &mut write,
        )
        .err()
        .expect("an unfinished source must refuse capture");
    assert_eq!(
        serde_json::to_value(comparison::Problem::from(incomplete)).unwrap(),
        "incomplete"
    );
    selection.summary(&mut base, &access).unwrap();
    let stop = Cancel::default();
    stop.request();
    let interrupted = Access {
        cancel: &stop,
        ..access
    };
    assert!(matches!(
        selection.capture(&interrupted, snapshot(), &mut write),
        Err(Error::Cancelled)
    ));
    assert!(matches!(
        selection.verify(&mut base, &interrupted, &mut read, &mut write),
        Err(Error::Cancelled)
    ));
    // Interrupted verification closes that capture. Other cuts stay live,
    // and the owner can capture a fresh baseline in the same session.
    assert!(matches!(base.sweep(), Err(Error::Released)));
    ingress.summary(&mut before, &access).unwrap();
    let mut base = selection.capture(&access, snapshot(), &mut write).unwrap();
    let mut replay = selection
        .replay(&mut base, &access, &second, &mut read, &mut write)
        .unwrap();
    let urgent = ("ORD-008", "100");
    let low = ("ORD-007", "499");
    let threshold = ("ORD-007", "500");
    for (cut, capsule, expected) in [
        (&ingress, &mut before, vec![vec![low, threshold, urgent]]),
        (
            &selection,
            &mut base,
            vec![vec![urgent], vec![threshold], vec![low]],
        ),
        (
            &second,
            &mut replay,
            vec![vec![urgent], vec![], vec![low, threshold]],
        ),
    ] {
        let report = cut.verify(capsule, &access, &mut read, &mut write).unwrap();
        if expected.len() == 3 {
            assert_eq!(report.events, 9);
        }
        for (terminal, expected) in expected.into_iter().enumerate() {
            let page = cut
                .inspect(
                    capsule,
                    &access,
                    Display {
                        terminal,
                        grants: &[
                            Grant {
                                terminal,
                                field: "order_ref",
                            },
                            Grant {
                                terminal,
                                field: "line_total",
                            },
                        ],
                        limit: N::new(4).unwrap(),
                    },
                    &mut read,
                    &mut write,
                )
                .unwrap();
            check_page(page, terminal, &expected, false);
        }
    }
    before.release();
    assert!(matches!(before.sweep(), Err(Error::Released)));
    revoke.request();
    assert!(matches!(base.sweep(), Err(Error::Denied)));
    assert!(matches!(replay.sweep(), Err(Error::Denied)));
    assert!(matches!(
        selection.capture(&access, snapshot(), &mut write),
        Err(Error::Denied)
    ));

    let short = Preview::negotiate(
        HOST,
        Budget {
            lifetime: Duration::from_nanos(1),
            ..budget
        },
        &root,
        Cancel::default(),
    )
    .unwrap();
    let plan = short
        .compile(&config, &CompileContext::new(&root), Default::default())
        .unwrap();
    let route = short
        .select(
            &plan,
            source.clone(),
            Selector {
                address: AuthoredNodeAddress::new(&[], "split_priority"),
                port: None,
            },
            phase,
        )
        .unwrap();
    // Expiration can win during capture or at the first idle sweep.
    match route.capture(&access, snapshot(), &mut write) {
        Err(Error::Expired) => {}
        Ok(mut retained) => {
            std::thread::sleep(Duration::from_millis(1));
            assert!(matches!(retained.sweep(), Err(Error::Expired)));
        }
        Err(error) => panic!("unexpected expiry result: {error:?}"),
    }
}

#[test]
fn nested_customer_boundary_requires_the_complete_call_path() {
    let root = std::env::current_dir().unwrap();
    let directory = root.join("compositions");
    std::fs::create_dir(&directory).unwrap();
    let inner = directory.join("clean_names.comp.yaml");
    let outer = directory.join("wrapper.comp.yaml");
    std::fs::write(
        &inner,
        include_str!("../../../examples/pipelines/compositions/clean_names.comp.yaml"),
    )
    .unwrap();
    std::fs::write(
        &outer,
        r#"
_compose:
  name: wrapper
  inputs:
    names:
      schema: [{ name: first_name, type: string }, { name: last_name, type: string }]
  outputs: { cleaned: nested }
  config_schema: {}
nodes:
  - type: composition
    name: nested
    input: names
    use: ./clean_names.comp.yaml
    inputs: { names: names }
"#,
    )
    .unwrap();
    let yaml = include_str!("../../../examples/pipelines/customer_clean.yaml")
        .replace("clean_names.comp.yaml", "wrapper.comp.yaml");
    let preview = Preview::negotiate(HOST, budget(), &root, Cancel::default()).unwrap();
    let program = preview
        .compile(
            &parse_config(&yaml).unwrap(),
            &CompileContext::with_pipeline_dir(&root, "."),
            Default::default(),
        )
        .unwrap();
    let address = AuthoredNodeAddress::new(&["clean".into(), "nested".into()], "normalize_names");
    assert_eq!(
        program
            .boundaries()
            .iter()
            .filter(|b| b.address == address)
            .count(),
        1
    );
    for calls in [
        vec![],
        vec!["nested".into()],
        vec!["other".into(), "nested".into()],
    ] {
        let wrong = Selector {
            address: AuthoredNodeAddress::new(&calls, "normalize_names"),
            port: None,
        };
        assert!(matches!(
            preview.select(
                &program,
                AuthoredNodeAddress::new(&[], "people"),
                wrong,
                Phase::After
            ),
            Err(Error::Resolve(_))
        ));
    }
    std::fs::remove_file(inner).unwrap();
    std::fs::remove_file(outer).unwrap();
    std::fs::remove_dir(directory).unwrap();
}

#[test]
fn capture_and_display_limits() {
    let root = std::env::current_dir().unwrap();
    let config = parse_config(ORDERS).unwrap();
    let cancel = Cancel::default();
    let access = owner(&cancel);
    let source = AuthoredNodeAddress::new(&[], "orders");
    let mut limits = budget();
    // Each row produces three retained events. Charge one more read for EOF.
    limits.limits.scan = N::new(121).unwrap();
    limits.limits.rows = N::new(360).unwrap();
    limits.memory = N::new(16384).unwrap();
    let mut short_scan = limits;
    short_scan.limits.scan = N::new(120).unwrap();
    let mut shorter_scan = limits;
    shorter_scan.limits.scan = N::new(119).unwrap();
    let mut no_spill = limits;
    no_spill.spill = N::MIN;
    let mut short_rows = limits;
    short_rows.limits.rows = N::new(359).unwrap();
    let mut short_bytes = limits;
    short_bytes.limits.bytes = N::new(128).unwrap();

    for (budget, complete) in [
        (short_scan, false),
        (shorter_scan, false),
        (no_spill, false),
        (short_rows, false),
        (short_bytes, false),
        (limits, true),
    ] {
        let host = Preview::negotiate(HOST, budget, &root, Cancel::default()).unwrap();
        let plan = host
            .compile(&config, &CompileContext::new(&root), Default::default())
            .unwrap();
        let selected = host
            .select(
                &plan,
                source.clone(),
                Selector {
                    address: AuthoredNodeAddress::new(&[], "split_priority"),
                    port: None,
                },
                Phase::After,
            )
            .unwrap();
        let rows: Vec<_> = order_rows(&selected)
            .into_iter()
            .cycle()
            .take(120)
            .collect();
        let mut read = [0; 16384];
        let mut write = [0; 16384];
        let capture = |slot: &mut [u8]| {
            selected.capture(
                &access,
                Snapshot {
                    source: &source,
                    revision: access.revision,
                    rows: &rows,
                    completion: Ok(()),
                },
                slot,
            )
        };
        if !complete {
            assert!(matches!(capture(&mut write), Err(Error::Budget)));
            continue;
        }
        let mut base = capture(&mut write).unwrap();
        let report = selected.summary(&mut base, &access).unwrap().storage;
        assert_eq!(report.events, 360);
        assert!(report.spill_bytes > 0);

        // Truncating a display must never truncate the private replay input.
        let display = |limit| Display {
            terminal: 1,
            grants: &[],
            limit,
        };
        let first = selected
            .inspect(&mut base, &access, display(N::MIN), &mut read, &mut write)
            .unwrap();
        assert_eq!(first.end, End::RowLimit);
        assert_eq!(first.events, 1);
        assert!(first.restricted);
        let line = first.json.to_vec();
        assert!(line.ends_with(b"\n"));
        let event: serde_json::Value = serde_json::from_slice(&line).unwrap();
        let cells = event["cells"].as_array().unwrap();
        assert!(!cells.is_empty());
        for cell in cells {
            assert_eq!(cell["status"], "redacted");
            assert!(cell["name"].is_string());
            assert_eq!(cell.as_object().unwrap().len(), 2);
        }
        for (capacity, expected) in [(line.len() - 1, &[][..]), (line.len() + 1, line.as_slice())] {
            let page = selected
                .inspect(
                    &mut base,
                    &access,
                    display(N::new(40).unwrap()),
                    &mut read,
                    &mut write[..capacity],
                )
                .unwrap();
            assert_eq!(page.end, End::ByteLimit);
            assert_eq!(page.json, expected);
            assert_eq!(page.events, u64::from(!expected.is_empty()));
            assert!(write[expected.len()..capacity].iter().all(|&b| b == 0));
        }
        assert!(matches!(
            selected.replay(&mut base, &access, &selected, &mut read, &mut write),
            Err(Error::Incompatible)
        ));
        let changed = host
            .compile(
                &edited_orders(),
                &CompileContext::new(&root),
                Default::default(),
            )
            .unwrap();
        let edited = host
            .select(
                &changed,
                source.clone(),
                Selector {
                    address: AuthoredNodeAddress::new(&[], "split_priority"),
                    port: None,
                },
                Phase::After,
            )
            .unwrap();
        let mut replay = selected
            .replay(&mut base, &access, &edited, &mut read, &mut write)
            .unwrap();
        assert_eq!(
            edited
                .verify(&mut replay, &access, &mut read, &mut write)
                .unwrap()
                .events,
            360
        );
        let moved = edited
            .inspect(&mut replay, &access, display(N::MIN), &mut read, &mut write)
            .unwrap();
        assert_eq!(moved.end, End::Complete);
        assert_eq!(moved.events, 0);
        base.release();
        replay.release();
    }
}

#[test]
fn earlier_capture_survives_an_edit_but_dependent_results_go_stale() {
    let root = std::env::current_dir().unwrap();
    let host = Preview::negotiate(HOST, budget(), &root, Cancel::default()).unwrap();
    let compile = |config: PipelineConfig| {
        host.compile(&config, &CompileContext::new(&root), Default::default())
            .unwrap()
    };
    let original = compile(parse_config(ORDERS).unwrap());
    let route_change = compile(edited_orders());
    let changed = compile(
        parse_config(&ORDERS.replace("quantity * unit_price", "quantity * unit_price + 1"))
            .unwrap(),
    );
    let source = AuthoredNodeAddress::new(&[], "orders");
    let endpoint = |name| Selector {
        address: AuthoredNodeAddress::new(&[], name),
        port: None,
    };
    let normalize = endpoint("normalize_orders");
    let split = endpoint("split_priority");
    let first = host
        .select(&original, source.clone(), normalize.clone(), Phase::After)
        .unwrap();
    let last = host
        .select(&original, source.clone(), split.clone(), Phase::After)
        .unwrap();
    let changed_route = host
        .select(&route_change, source.clone(), split.clone(), Phase::After)
        .unwrap();
    let stale_route = host
        .select(&changed, source.clone(), split, Phase::After)
        .unwrap();
    let changed_first = host
        .select(&changed, source.clone(), normalize, Phase::After)
        .unwrap();
    let cancel = Cancel::default();
    let access = owner(&cancel);
    let mut read = [0; 16384];
    let mut write = [0; 16384];
    let (mut earlier, mut later) = {
        let rows = order_rows(&first);
        let snapshot = || Snapshot {
            source: &source,
            revision: access.revision,
            rows: &rows,
            completion: Ok(()),
        };
        (
            first.capture(&access, snapshot(), &mut write).unwrap(),
            last.capture(&access, snapshot(), &mut write).unwrap(),
        )
    };
    // The source records are gone. A downstream edit leaves the earlier
    // handle usable under its original selection and snapshot revision.
    let mut preview = last
        .replay(&mut later, &access, &changed_route, &mut read, &mut write)
        .unwrap();
    preview.release();
    first.summary(&mut earlier, &access).unwrap();
    assert!(matches!(
        last.replay(&mut later, &access, &stale_route, &mut read, &mut write),
        Err(Error::Incompatible)
    ));
    let mut update = first
        .replay(&mut earlier, &access, &changed_first, &mut read, &mut write)
        .unwrap();
    for (selection, capsule, totals) in [
        (&first, &mut earlier, ["499", "500", "100"]),
        (&changed_first, &mut update, ["500", "501", "101"]),
    ] {
        let page = selection
            .inspect(
                capsule,
                &access,
                Display {
                    terminal: 0,
                    grants: &[
                        Grant {
                            terminal: 0,
                            field: "order_ref",
                        },
                        Grant {
                            terminal: 0,
                            field: "line_total",
                        },
                    ],
                    limit: N::new(10).unwrap(),
                },
                &mut read,
                &mut write,
            )
            .unwrap();
        check_page(
            page,
            0,
            &[
                ("ORD-007", totals[0]),
                ("ORD-007", totals[1]),
                ("ORD-008", totals[2]),
            ],
            true,
        );
    }
}

#[test]
fn paused_session_replaces_edits_and_expires_as_a_unit() {
    use paused::{Paused, View};
    use std::time::Instant;
    let root = std::env::current_dir().unwrap();
    let revoke = Cancel::default();
    let host = Preview::negotiate(HOST, budget(), &root, revoke.clone()).unwrap();
    let compile = |config: PipelineConfig| {
        host.compile(&config, &CompileContext::new(&root), Default::default())
            .unwrap()
    };
    let original = compile(parse_config(ORDERS).unwrap());
    let route = compile(edited_orders());
    let transform = compile(
        parse_config(&ORDERS.replace("quantity * unit_price", "quantity * unit_price + 1"))
            .unwrap(),
    );
    let source = AuthoredNodeAddress::new(&[], "orders");
    let select = |program, name| {
        host.select(
            program,
            source.clone(),
            Selector {
                address: AuthoredNodeAddress::new(&[], name),
                port: None,
            },
            Phase::After,
        )
        .unwrap()
    };
    let cancel = Cancel::default();
    let access = owner(&cancel);
    let normalize = "normalize_orders";
    let split = "split_priority";
    let deadline = Instant::now() + budget().lifetime;
    let pause = || {
        let first = select(&original, normalize);
        let rows = order_rows(&first);
        Paused::capture(
            [first, select(&original, split)],
            Snapshot {
                source: &source,
                revision: access.revision,
                rows: &rows,
                completion: Ok(()),
            },
            &access,
            deadline,
            &mut [0; 16384],
        )
        .unwrap()
    };
    let mut state = pause();
    let mut read = [0; 16384];
    let mut write = [0; 16384];
    let display = || Display {
        terminal: 2,
        grants: &[
            Grant {
                terminal: 2,
                field: "order_ref",
            },
            Grant {
                terminal: 2,
                field: "line_total",
            },
        ],
        limit: N::new(4).unwrap(),
    };
    state
        .edit(1, Ok(select(&route, split)), &access, &mut read, &mut write)
        .unwrap();
    let foreign = Access {
        scope: Scope {
            workspace: [7; 32],
            ..access.scope
        },
        ..access
    };
    let stale = Access {
        revision: [9; 32],
        ..access
    };
    for caller in [&foreign, &stale] {
        assert!(
            state
                .edit(
                    0,
                    Ok(select(&transform, normalize)),
                    caller,
                    &mut read,
                    &mut write
                )
                .is_err()
        );
        read.fill(1);
        write.fill(1);
        assert!(
            state
                .inspect(View::Edited(1), caller, display(), &mut read, &mut write)
                .is_err()
        );
        assert!(read.iter().chain(&write).all(|&b| b == 0));
    }
    let failures = state
        .inspect(
            View::RouteFailures(1, None),
            &access,
            display(),
            &mut read,
            &mut write,
        )
        .unwrap();
    let mut result = serde_json::json!({});
    observed::attach_failures(&mut result, failures, &[]).unwrap();
    assert!(result.get("route_failures").is_none());
    for caller in [&foreign, &stale] {
        assert!(
            state
                .inspect(
                    View::RouteFailures(1, None),
                    caller,
                    display(),
                    &mut read,
                    &mut write
                )
                .is_err()
        );
    }
    let low = ("ORD-007", "499");
    let threshold = ("ORD-007", "500");
    for (view, expected) in [
        (View::Baseline(1), vec![low]),
        (View::Edited(1), vec![low, threshold]),
    ] {
        check_page(
            state
                .inspect(view, &access, display(), &mut read, &mut write)
                .unwrap(),
            2,
            &expected,
            false,
        );
    }
    // A compile diagnostic arrives before there is a new selection.
    let invalid = parse_config(&ORDERS.replace("quantity * unit_price", "quantity *")).unwrap();
    let failed = host.compile(&invalid, &CompileContext::new(&root), Default::default());
    let failure = match failed {
        Err(error @ Error::Compile(_)) => error,
        _ => panic!("expected an invalid expression"),
    };
    assert!(matches!(
        state.edit(1, Err(failure), &access, &mut read, &mut write),
        Err(Error::Compile(_))
    ));
    assert!(matches!(
        state.inspect(View::Edited(1), &access, display(), &mut read, &mut write),
        Err(Error::Incompatible)
    ));
    assert!(read.iter().chain(&write).all(|&b| b == 0));
    state
        .edit(1, Ok(select(&route, split)), &access, &mut read, &mut write)
        .unwrap();
    // An incompatible edit must leave no prior edit masquerading as current.
    assert!(matches!(
        state.edit(
            1,
            Ok(select(&transform, split)),
            &access,
            &mut read,
            &mut write
        ),
        Err(Error::Incompatible)
    ));
    assert!(matches!(
        state.inspect(View::Edited(1), &access, display(), &mut read, &mut write),
        Err(Error::Incompatible)
    ));
    state
        .edit(
            0,
            Ok(select(&transform, normalize)),
            &access,
            &mut read,
            &mut write,
        )
        .unwrap();
    let masked = || Display {
        terminal: 0,
        grants: &[],
        limit: N::MIN,
    };
    for view in [View::Baseline(0), View::Edited(0)] {
        let page = state
            .inspect(view, &access, masked(), &mut read, &mut write)
            .unwrap();
        assert!(page.restricted);
        assert_eq!(page.events, 1);
        assert!(!std::str::from_utf8(page.json).unwrap().contains("ORD-"));
    }
    assert!(matches!(state.sweep(deadline), Err(Error::Expired)));
    for view in [View::Baseline(0), View::Baseline(1), View::Edited(0)] {
        assert!(matches!(
            state.inspect(view, &access, masked(), &mut read, &mut write),
            Err(Error::Released)
        ));
        assert!(read.iter().chain(&write).all(|&b| b == 0));
    }
    let mut next = pause();
    next.edit(1, Ok(select(&route, split)), &access, &mut read, &mut write)
        .unwrap();
    revoke.request();
    assert!(matches!(
        next.inspect(View::Edited(1), &access, display(), &mut read, &mut write),
        Err(Error::Denied)
    ));
    assert!(matches!(next.sweep(Instant::now()), Err(Error::Released)));
}

#[tokio::test]
async fn worker_discards_old_completions_and_coalesces_edits() {
    use worker::{Failure, Worker};
    let (entered, mut started) = tokio::sync::mpsc::unbounded_channel();
    let (resume, gate) = std::sync::mpsc::channel();
    let mut worker = Worker::start(Duration::from_secs(10), move |input, deadline, _| {
        input.run(deadline, |revision: usize, _| {
            entered.send(revision).unwrap();
            gate.recv_timeout(Duration::from_secs(5)).unwrap();
            revision
        });
    });
    worker.submit(1).unwrap();
    assert_eq!(started.recv().await, Some(1));
    // The runtime is single-threaded. Typing still advances during replay.
    worker.submit(2).unwrap();
    worker.submit(3).unwrap();
    resume.send(()).unwrap();
    assert_eq!(started.recv().await, Some(3));
    worker.cancel();
    worker.cancel();
    assert_eq!(worker.receive().await, Err(Failure::Cancelled));
    worker.submit(4).unwrap();
    resume.send(()).unwrap();
    assert_eq!(started.recv().await, Some(4));
    resume.send(()).unwrap();
    assert_eq!(worker.receive().await, Ok(4));
    worker.shutdown().await.unwrap();

    let mut expired =
        Worker::<(), ()>::start(Duration::ZERO, |input, d, _| input.run(d, |_, _| ()));
    assert_eq!(expired.submit(()), Err(Failure::Expired));
    expired.shutdown().await.unwrap();
}

#[tokio::test]
async fn worker_compares_fresh_yaml_against_retained_route() {
    use comparison::{Comparison, Problem};
    use paused::Paused;
    use worker::Worker;
    let mut worker = Worker::start(budget().lifetime, |input, deadline, revoke| {
        let root = std::env::current_dir().unwrap();
        let host = Preview::negotiate(HOST, budget(), &root, revoke).unwrap();
        let context = CompileContext::new(&root);
        let original = host
            .compile(&parse_config(ORDERS).unwrap(), &context, Default::default())
            .unwrap();
        let source = AuthoredNodeAddress::new(&[], "orders");
        let split = Selector {
            address: AuthoredNodeAddress::new(&[], "split_priority"),
            port: None,
        };
        let mut write = [0; 16384];
        let mut paused = {
            let first = host
                .select(&original, source.clone(), split.clone(), Phase::After)
                .unwrap();
            let rows = order_rows(&first);
            let cancel = Cancel::default();
            let access = owner(&cancel);
            Paused::capture(
                [first],
                Snapshot {
                    source: &source,
                    revision: access.revision,
                    rows: &rows,
                    completion: Ok(()),
                },
                &access,
                deadline,
                &mut write,
            )
            .unwrap()
        };
        let comparison = Comparison {
            original: &original,
            host: &host,
            context: &context,
            source,
            target: split,
            index: 0,
        };
        input.run(deadline, |yaml: String, interrupt| {
            comparison.run(
                &mut paused,
                &yaml,
                &owner(interrupt),
                comparison::Projection {
                    output: Some("standard"),
                    fields: &["order_ref", "line_total"],
                    limit: N::new(4).unwrap(),
                },
            )
        });
    });
    worker
        .submit(ORDERS.replace("quantity * unit_price", "quantity *"))
        .unwrap();
    assert!(matches!(
        worker.receive().await.unwrap(),
        Err(Problem::Compile)
    ));
    worker.submit("nodes: [".to_owned()).unwrap();
    assert!(matches!(
        worker.receive().await.unwrap(),
        Err(Problem::InvalidYaml)
    ));
    worker
        .submit(ORDERS.replace("quantity * unit_price", "quantity * unit_price + 1"))
        .unwrap();
    assert!(matches!(
        worker.receive().await.unwrap(),
        Err(Problem::Recapture)
    ));
    for (predicate, expected) in [
        (
            "line_total > 500",
            vec![("ORD-007", "499"), ("ORD-007", "500")],
        ),
        ("line_total >= 499", vec![]),
    ] {
        worker
            .submit(ORDERS.replace("line_total >= 500", predicate))
            .unwrap();
        check_route_review(worker.receive().await.unwrap().unwrap(), 2, &expected);
    }
    // A new branch takes terminal 2. The authorized standard output moves.
    let extra = ORDERS.replace(
        "      default: standard",
        "        other: \"line_total == 499\"\n      default: standard",
    );
    worker
        .submit(extra.replace("line_total == 499", "line_total < 0"))
        .unwrap();
    check_route_review(
        worker.receive().await.unwrap().unwrap(),
        3,
        &[("ORD-007", "499")],
    );
    worker.submit(extra).unwrap();
    check_route_review(worker.receive().await.unwrap().unwrap(), 3, &[]);
    worker
        .submit(
            ORDERS
                .replace("default: standard", "default: regular")
                .replace("split_priority.standard", "split_priority.regular"),
        )
        .unwrap();
    assert!(matches!(
        worker.receive().await.unwrap(),
        Err(Problem::Recapture)
    ));
    worker.shutdown().await.unwrap();
}

#[tokio::test]
async fn worker_failure_releases_queued_request_and_joins() {
    use worker::{Failure, Worker};
    let (entered, started) = tokio::sync::oneshot::channel();
    let (resume, gate) = std::sync::mpsc::channel();
    let mut worker = Worker::<(), ()>::start(Duration::from_secs(10), move |input, deadline, _| {
        let mut signal = Some(entered);
        input.run(deadline, |_, _| {
            signal.take().unwrap().send(()).unwrap();
            gate.recv_timeout(Duration::from_secs(5)).unwrap();
            panic!("synthetic worker failure");
        });
    });
    worker.submit(()).unwrap();
    started.await.unwrap();
    worker.submit(()).unwrap();
    resume.send(()).unwrap();
    assert_eq!(
        tokio::time::timeout(Duration::from_secs(3), worker.receive())
            .await
            .unwrap(),
        Err(Failure::Stopped)
    );
    assert_eq!(worker.shutdown().await, Err(Failure::Stopped));
}

fn check_route_review(review: observed::Review, terminal: usize, expected: &[(&str, &str)]) {
    let data = serde_json::to_value(review).unwrap();
    if expected.len() == 2 {
        synthetic_fixture("route", &data);
    }
    assert_eq!(data["output"], "standard");
    assert_eq!(data["stage"], "split_priority");
    assert_eq!(data["pairs"], serde_json::json!([]));
    for (key, port, rows) in [
        ("baseline", 2, &[("ORD-007", "499")][..]),
        ("edited", terminal, expected),
    ] {
        let side = &data[key];
        assert_eq!(side["coverage"], "complete");
        assert_eq!(side["terminal"], port);
        let events = side["events"].as_array().unwrap();
        let lines: String = events.iter().map(|event| format!("{event}\n")).collect();
        check_page(
            Page {
                json: lines.as_bytes(),
                events: events.len() as u64,
                restricted: side["restricted"].as_bool().unwrap(),
                end: End::Complete,
            },
            port,
            rows,
            false,
        );
    }
}

#[test]
fn observed_transform_changes_use_only_authorized_input_evidence() {
    use comparison::{Comparison, Projection};
    use paused::Paused;
    use serde_json::json;
    let root = std::env::current_dir().unwrap();
    let host = Preview::negotiate(HOST, budget(), &root, Cancel::default()).unwrap();
    let context = CompileContext::new(&root);
    let original = host
        .compile(&parse_config(ORDERS).unwrap(), &context, Default::default())
        .unwrap();
    let source = AuthoredNodeAddress::new(&[], "orders");
    let target = Selector {
        address: AuthoredNodeAddress::new(&[], "normalize_orders"),
        port: None,
    };
    let cancel = Cancel::default();
    let access = owner(&cancel);
    let mut paused = {
        let first = host
            .select(&original, source.clone(), target.clone(), Phase::After)
            .unwrap();
        let rows = order_rows(&first);
        Paused::capture(
            [first],
            Snapshot {
                source: &source,
                revision: access.revision,
                rows: &rows,
                completion: Ok(()),
            },
            &access,
            std::time::Instant::now() + budget().lifetime,
            &mut [0; 16384],
        )
        .unwrap()
    };
    let mut output = [1; 16384];
    let input = json!(
        paused
            .ingress(
                &access,
                &["order_id", "line_total"],
                std::num::NonZeroU64::MIN,
                &mut output
            )
            .unwrap()
    );
    assert_eq!(output, [0; 16384]);
    assert_eq!(input["coverage"], "row_limit");
    assert_eq!(input["restricted"], true);
    assert_eq!(input["events"][0]["input"], "1");
    let cells = input["events"][0]["cells"].as_array().unwrap();
    assert!(
        cells
            .iter()
            .any(|c| c["name"] == "order_id" && c["value"] == "7")
    );
    assert!(cells.iter().all(|c| c["name"] != "line_total"));
    assert!(
        cells
            .iter()
            .any(|c| c["name"] == "product_code" && c["status"] == "redacted")
    );
    let compare = Comparison {
        host: &host,
        original: &original,
        context: &context,
        source,
        target,
        index: 0,
    };
    let draft = ORDERS.replace("quantity * unit_price", "quantity * unit_price + 1");
    let mut project = |fields: &[&str], limit| {
        serde_json::to_value(
            compare
                .run(
                    &mut paused,
                    &draft,
                    &access,
                    Projection {
                        output: None,
                        fields,
                        limit: N::new(limit).unwrap(),
                    },
                )
                .unwrap(),
        )
        .unwrap()
    };
    let visible = project(&["line_total", "order_ref"], 4);
    synthetic_fixture("transform", &visible);
    assert_eq!(visible["stage"], "normalize_orders");
    assert_eq!(visible["calls"], json!([]));
    assert_eq!(visible["pairs"].as_array().unwrap().len(), 3);
    for i in 0..3 {
        assert_eq!(
            visible["pairs"][i],
            json!({"baseline":i,"edited":i,"changed_fields":["line_total"]})
        );
        assert_eq!(
            visible["baseline"]["events"][i]["input"],
            (i + 1).to_string()
        );
    }
    let private = project(&["order_ref"], 4);
    assert!(
        private["pairs"]
            .as_array()
            .unwrap()
            .iter()
            .all(|pair| pair["changed_fields"] == json!([]))
    );
    assert!(!private.to_string().contains("499"));
    assert_eq!(private["edited"]["restricted"], true);
    let partial = project(&["line_total"], 1);
    synthetic_fixture("partial", &partial);
    assert_eq!(partial["baseline"]["coverage"], "row_limit");
    assert_eq!(partial["edited"]["coverage"], "row_limit");
    assert_eq!(partial["pairs"], json!([]));
}

// Only the fixed, synthetic orders fixture is available to the browser smoke.
// The runner passes a private anonymous memory file. No output goes to stdout or a log.
fn synthetic_fixture(case: &str, data: &serde_json::Value) {
    use std::io::Write;
    if let Some(fd) = std::env::var("KLINX_FIXTURE_FD")
        .ok()
        .and_then(|s| s.parse::<u32>().ok())
    {
        let mut pipe = std::fs::OpenOptions::new()
            .append(true)
            .open(format!("/proc/self/fd/{fd}"))
            .unwrap();
        writeln!(pipe, "{}", serde_json::json!({"case":case,"data":data})).unwrap();
    }
}

#[test]
fn observed_hundred_orders_for_filtering() {
    use comparison::{Comparison, Projection};
    use paused::Paused;
    let root = std::env::current_dir().unwrap();
    let mut limits = budget();
    limits.limits.rows = N::new(220).unwrap();
    limits.limits.scan = N::new(101).unwrap();
    let host = Preview::negotiate(HOST, limits, &root, Cancel::default()).unwrap();
    let context = CompileContext::new(&root);
    let original = host
        .compile(&parse_config(ORDERS).unwrap(), &context, Default::default())
        .unwrap();
    let source = AuthoredNodeAddress::new(&[], "orders");
    let target = Selector {
        address: AuthoredNodeAddress::new(&[], "normalize_orders"),
        port: None,
    };
    let cancel = Cancel::default();
    let access = owner(&cancel);
    let mut paused = {
        let first = host
            .select(&original, source.clone(), target.clone(), Phase::After)
            .unwrap();
        let rows: Vec<_> = (0..100)
            .map(|i| {
                let [mut row, _, _] = order_rows(&first);
                let id = if i >= 98 { 7 } else { 100 + i };
                row.set("order_id", Value::string_unique(&id.to_string()));
                let price = if i >= 98 { 401 + i } else { i + 2 };
                row.set("unit_price", Value::Float(f64::from(price)));
                row
            })
            .collect();
        Paused::capture(
            [first],
            Snapshot {
                source: &source,
                revision: access.revision,
                rows: &rows,
                completion: Ok(()),
            },
            &access,
            std::time::Instant::now() + limits.lifetime,
            &mut [0; 16384],
        )
        .unwrap()
    };
    let compare = Comparison {
        host: &host,
        original: &original,
        context: &context,
        source,
        target,
        index: 0,
    };
    let draft = ORDERS.replace("quantity * unit_price", "quantity * unit_price + 1");
    let data = serde_json::to_value(
        compare
            .run(
                &mut paused,
                &draft,
                &access,
                Projection {
                    output: None,
                    fields: &["order_ref", "line_total", "quantity", "priority_level"],
                    limit: N::new(100).unwrap(),
                },
            )
            .unwrap(),
    )
    .unwrap();
    assert_eq!(data["pairs"].as_array().unwrap().len(), 100);
    synthetic_fixture("hundred", &data);
}
