//! The way of a field where it is easy to lose: into time windows, and out
//! under the columns that an output writes.
use clinker_plan::config::parse_config;
use klinx_core::pipeline_view::{
    FieldEdgeKind as Kind, PipelineView, derive_resolved_pipeline_view,
};

fn view(yaml: &str) -> PipelineView {
    let plan = parse_config(yaml)
        .unwrap()
        .compile(&clinker_plan::CompileContext::default())
        .unwrap();
    derive_resolved_pipeline_view(&plan)
}

fn source(name: &str, time: &str) -> String {
    format!(
        "
  - type: source
    name: {name}
    config:
      name: {name}
      type: csv
      path: ./{name}.csv
      {time}
      schema:
        - {{ name: g, type: string }}
        - {{ name: ts, type: date_time }}
        - {{ name: n, type: int }}"
    )
}

/// `from` and `into` of every link of one kind that ends at a step.
fn links(view: &PipelineView, to: &str, kind: Kind) -> Vec<(String, String)> {
    let named = |at: usize, field: &str| format!("{}.{field}", view.stages[at].id);
    let mut found: Vec<_> = (view.field_edges.iter())
        .filter(|e| view.stages[e.to_node].id == to && e.kind == kind)
        .map(|e| (named(e.from_node, &e.from_field), e.to_field.clone()))
        .collect();
    found.sort();
    found
}

fn pairs(all: &[(&str, &str)]) -> Vec<(String, String)> {
    all.iter()
        .map(|(a, b)| (a.to_string(), b.to_string()))
        .collect()
}

const WINDOW: &str = "
    config:
      group_by: [g]
      time_window: { tumbling: { size: 1h } }
      cxl: |
        emit g = g
        emit total = sum(n)
  - type: sink
    name: out
    input: hourly
    config: { name: out, type: csv, path: ./out.csv }
";

#[test]
fn a_time_window_goes_by_the_time_column_of_each_source() {
    // The step in between drops the column, but the time stays with the record.
    let yaml = format!(
        "pipeline: {{ name: t }}\nnodes:{}{}
  - type: merge
    name: all
    inputs: [web, shop]
  - type: transform
    name: slim
    input: all
    config:
      cxl: |
        emit g = g
        emit n = n
  - type: aggregate
    name: hourly
    input: slim{WINDOW}",
        source("web", "watermark: { column: ts }"),
        source("shop", "watermark: { column: ts }"),
    );
    let view = view(&yaml);
    assert_eq!(
        links(&view, "hourly", Kind::TimeWindow),
        pairs(&[
            ("shop.ts", "g"),
            ("shop.ts", "total"),
            ("web.ts", "g"),
            ("web.ts", "total"),
        ])
    );
    assert!(links(&view, "out", Kind::TimeWindow).is_empty());
}

#[test]
fn a_record_from_a_look_up_has_the_time_of_the_input_it_is_made_for() {
    let yaml = format!(
        "pipeline: {{ name: t }}\nnodes:{}{}
  - type: combine
    name: joined
    input: {{ a: web, b: shop }}
    config:
      drive: a
      where: \"a.g == b.g\"
      match: first
      propagate_ck: driver
      on_miss: skip
      cxl: |
        emit g = a.g
        emit n = b.n
  - type: aggregate
    name: hourly
    input: joined{WINDOW}",
        source("web", "watermark: { column: ts }"),
        source("shop", "watermark: { column: ts }"),
    );
    assert_eq!(
        links(&view(&yaml), "hourly", Kind::TimeWindow),
        pairs(&[("web.ts", "g"), ("web.ts", "total")])
    );
}

/// The columns of an output, and what each is filled from.
fn written(settings: &str) -> Vec<(String, Vec<String>)> {
    let yaml = format!(
        "pipeline: {{ name: t }}\nnodes:{}
  - type: transform
    name: made
    input: web
    config:
      cxl: |
        emit twice = n * 2
  - type: sink
    name: out
    input: made
    config:
      name: out
      type: csv
      path: ./out.csv
{settings}",
        source("web", "")
    );
    let view = view(&yaml);
    let at = view.stages.iter().position(|s| s.id == "out").unwrap();
    (view.stages[at]
        .fields
        .iter()
        .filter(|row| !row.name.starts_with('$')))
    .map(|row| {
        let from = (view.field_edges.iter())
            .filter(|e| e.to_node == at && e.to_field == row.name)
            .map(|e| e.from_field.clone());
        (row.name.clone(), from.collect())
    })
    .collect()
}

#[test]
fn an_output_has_the_columns_that_it_writes() {
    let check = |settings: &str, expected: &[(&str, &[&str])]| {
        let expected: Vec<_> = (expected.iter())
            .map(|(name, from)| {
                (
                    name.to_string(),
                    from.iter().map(|f| f.to_string()).collect(),
                )
            })
            .collect();
        assert_eq!(written(settings), expected, "{settings}");
    };
    check(
        "      include_unmapped: true",
        &[
            ("g", &["g"]),
            ("ts", &["ts"]),
            ("n", &["n"]),
            ("twice", &["twice"]),
        ],
    );
    // Only what the last step sets.
    check("      include_unmapped: false", &[("twice", &["twice"])]);
    check(
        "      include_unmapped: true\n      exclude: [ts, g]",
        &[("n", &["n"]), ("twice", &["twice"])],
    );
    check(
        "      include_unmapped: false\n      mapping: [{ group: g }, twice]",
        &[("group", &["g"]), ("twice", &["twice"])],
    );
    // A field that is written under another name is not written again.
    check(
        "      include_unmapped: true\n      exclude: [n]\n      mapping: [{ n: g }]",
        &[("n", &["g"]), ("ts", &["ts"]), ("twice", &["twice"])],
    );
}
