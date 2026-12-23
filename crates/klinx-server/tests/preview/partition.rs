//! Production operator reference for the order debugger walkthrough.
//! This fixture only runs in the disposable integration test. Never execute
//! an authored pipeline as a fallback for an ineligible debugger selection.
use super::ORDERS;
use clinker_exec::executor::{PipelineExecutor, PipelineRunParams, single_file_reader};
use clinker_plan::config::{CompileContext, parse_config};
use std::{
    collections::HashMap,
    io::{Cursor, Write},
    sync::{Arc, Mutex},
};

#[derive(Default, Clone)]
struct Output(Arc<Mutex<Vec<u8>>>);

impl Write for Output {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().write(bytes)
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

const SOURCE: &str = r#"pipeline:
  name: review_groups
nodes:
  - type: source
    name: product_enriched
    config:
      name: product_enriched
      type: csv
      path: sample.csv
      options: { has_header: true }
      schema:
        - { name: order_id, type: string }
        - { name: order_date, type: string }
        - { name: line_total, type: float }
        - { name: review_state, type: string }
"#;

#[test]
fn ordered_review_groups() {
    // Use the actual two rules, with a controlled boundary immediately
    // before Reshape. Reverse dates and interleave orders to expose any
    // accidental reliance on input adjacency or global input position.
    let start = ORDERS.find("  - type: reshape\n").unwrap();
    let end = ORDERS
        .find("  - type: combine\n    name: audit_joined")
        .unwrap();
    let rules = &ORDERS[start..end];
    assert_eq!(
        rules
            .lines()
            .filter_map(|line| line.strip_prefix("  - type: "))
            .collect::<Vec<_>>(),
        ["reshape", "cull"]
    );
    let header = "order_id,order_date,line_total,review_state\n";
    let first = "A,2026-01-01,499,pending\n";
    let trigger = "A,2026-01-02,500,reviewed\n";
    let child = "A,2026-01-02,500,synthetic_review\n";
    let other = "B,2026-01-01,20,pending\n";

    let original = run(rules);
    let [after, kept, removed] = &original;
    assert_eq!(*after, format!("{header}{first}{trigger}{child}{other}"));
    assert_eq!(*kept, format!("{header}{other}"));
    assert_eq!(*removed, format!("{header}{first}{trigger}{child}"));

    // An edit at the threshold also changes the downstream group decision.
    let edit = rules.replace("line_total >= 500", "line_total > 500");
    assert_ne!(edit, rules);
    let edited = run(&edit);
    let [after, kept, removed] = &edited;
    assert_eq!(
        *after,
        format!("{header}{first}A,2026-01-02,500,pending\n{other}")
    );
    assert_eq!(kept, after);
    assert!(removed.is_empty());
    compare_replay(rules, &edit, &original, &edited);
}

const TARGETS: [(&str, &str); 3] = [
    ("after", "synthesize_review_rows"),
    ("kept", "cull_manual_review"),
    ("removed", "cull_manual_review.manual_review"),
];

fn pipeline(rules: &str) -> String {
    let mut yaml = format!("{SOURCE}{rules}");
    for (name, input) in TARGETS {
        yaml.push_str(&format!(
            r#"  - type: sink
    name: {name}
    input: {input}
    config:
      name: {name}
      type: csv
      path: {name}.csv
"#
        ));
    }
    yaml
}

fn run(rules: &str) -> [String; 3] {
    let yaml = pipeline(rules);
    let mut writers = HashMap::<String, Box<dyn Write + Send>>::new();
    let samples = TARGETS.map(|(name, _)| {
        let output = Output::default();
        writers.insert(name.to_owned(), Box::new(output.clone()));
        output
    });
    let plan = parse_config(&yaml)
        .unwrap()
        .compile(&CompileContext::default())
        .unwrap();
    let after = plan.output_row("synthesize_review_rows").unwrap();
    for stamp in [
        "$meta.synthetic",
        "$meta.synthesized_by",
        "$meta.mutated_by",
    ] {
        assert!(after.has_field(stamp), "{stamp}");
    }
    assert_eq!(
        after.declared_map(),
        plan.output_row("cull_manual_review")
            .unwrap()
            .declared_map()
    );

    let csv = b"order_id,order_date,line_total,review_state\nA,2026-01-02,500,pending\nB,2026-01-01,20,pending\nA,2026-01-01,499,pending\n";
    let readers = HashMap::from([(
        "product_enriched".into(),
        single_file_reader("sample.csv", Box::new(Cursor::new(csv))),
    )]);
    let report = PipelineExecutor::run_plan_with_readers_writers(
        &plan,
        readers,
        writers,
        &PipelineRunParams::default(),
    )
    .unwrap();
    assert_eq!(report.counters.dlq_count, 0);
    samples.map(|output| String::from_utf8(output.0.lock().unwrap().clone()).unwrap())
}

// Compare a real debugger capture and replay with the production CSV results.
// Only the reference above has in-memory writers. Preview sees virtual EOF.
fn compare_replay(rules: &str, edit: &str, original: &[String; 3], edited: &[String; 3]) {
    use clinker_exec::preview::*;
    let root = std::env::current_dir().unwrap();
    let mut budget = super::budget();
    budget.memory = super::N::new(128 << 20).unwrap();
    let host = Preview::negotiate(super::HOST, budget, &root, Cancel::default()).unwrap();
    let cancel = Cancel::default();
    let owner = super::owner(&cancel);
    let compile = |text: &str| {
        let yaml = pipeline(text);
        host.compile(
            &parse_config(&yaml).unwrap(),
            &CompileContext::new(&root),
            Default::default(),
        )
        .unwrap()
    };
    let a = compile(rules);
    let b = compile(edit);
    let source = AuthoredNodeAddress::new(&[], "product_enriched");
    let grant = [(&source, [8; 32])];
    let rows = |selection: &MultiSelection<'_>| {
        [
            ("A", "2026-01-02", 500.0),
            ("B", "2026-01-01", 20.0),
            ("A", "2026-01-01", 499.0),
        ]
        .map(|(id, date, total)| {
            let mut record = selection.empty_row(&source).unwrap();
            record.set("order_id", Value::from(id));
            record.set("order_date", Value::from(date));
            record.set("line_total", Value::Float(total));
            record.set("review_state", Value::from("pending"));
            record
        })
    };
    let mut scratch = [0; 8192];
    for (stage, indices) in [
        ("synthesize_review_rows", &[0usize][..]),
        ("cull_manual_review", &[1, 2][..]),
    ] {
        let target = AuthoredNodeAddress::new(&[], stage);
        let base = host.partition_inputs(&a, &target).unwrap();
        let draft = host.partition_inputs(&b, &target).unwrap();
        let first = rows(&base);
        let second = rows(&draft);
        let inputs = [Snapshot {
            source: &source,
            revision: [8; 32],
            rows: &first,
            completion: Ok(()),
        }];
        let replacements = [Snapshot {
            source: &source,
            revision: [8; 32],
            rows: &second,
            completion: Ok(()),
        }];
        let before = base
            .bind(&grant, &inputs, owner.cancel, &mut scratch)
            .unwrap();
        let after = draft
            .bind(&grant, &replacements, owner.cancel, &mut scratch)
            .unwrap();
        let retained = before.capture(&owner, &mut scratch).unwrap();
        let replay = retained.replay(&owner, &after, &mut scratch).unwrap();
        for (capture, reference) in [(&retained, original), (&replay, edited)] {
            for &i in indices {
                let terminal = capture
                    .terminals(&owner)
                    .unwrap()
                    .iter()
                    .position(|&p| p == [None, Some("main"), Some("manual_review")][i])
                    .unwrap();
                let fields = ["order_id", "order_date", "line_total", "review_state"];
                let grants = fields.map(|field| Grant { terminal, field });
                let page = capture
                    .inspect(
                        &owner,
                        Display {
                            terminal,
                            grants: &grants,
                            limit: super::N::new(10).unwrap(),
                        },
                        &mut scratch,
                    )
                    .unwrap();
                assert_eq!(page.end, End::Complete);
                let expected = reference[i].lines().skip(1).collect::<Vec<_>>();
                assert_eq!(page.events as usize, expected.len());
                let lines = std::str::from_utf8(page.json).unwrap().lines();
                assert_eq!(lines.clone().count(), expected.len());
                for (line, row) in lines.zip(expected) {
                    let event: serde_json::Value = serde_json::from_str(line).unwrap();
                    let cells = event["cells"].as_array().unwrap();
                    assert_eq!(cells.len(), 4);
                    for (name, value) in fields.into_iter().zip(row.split(',')) {
                        let cell = cells.iter().find(|c| c["name"] == name).unwrap();
                        assert_eq!(cell["value"], value);
                    }
                }
            }
        }
    }
}
