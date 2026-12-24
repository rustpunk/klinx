//! Compile identical operators at the pipeline root and in a bound composition.
mod support;
use clinker_plan::config::parse_config;
use clinker_plan::plan::execution::PlanNode;
use klinx_core::pipeline_view::{
    FieldEdgeKind as Kind, PipelineView, Precision, derive_body_view, derive_resolved_pipeline_view,
};

const SOURCE: &str = r#"
  - type: source
    name: events
    config:
      name: events
      type: csv
      path: ./events.csv
      schema:
        - { name: gid, type: string }
        - { name: amount, type: int }
        - { name: units, type: int }
"#;
const OPS: &str = r#"
  - type: cull
    name: prune
    input: events
    config:
      partition_by: [gid]
      removed_to: dropped
      rules:
        - name: empty
          drop_group_when: "sum(amount) == 0"
  - type: route
    name: split
    input: prune
    config:
      conditions:
        bulk: "units > 10"
        large: "amount > 100"
      default: rest
  - type: merge
    name: combined
    inputs: [split.bulk, split.large, split.rest]
"#;
const SINK: &str = r#"
  - type: sink
    name: report
    input: combined
    config:
      name: report
      type: csv
      path: ./out.csv
"#;

fn reads<'a>(view: &'a PipelineView, stage: &str, kind: Kind) -> Vec<(&'a str, &'a str)> {
    let mut reads = Vec::new();
    for edge in &view.field_edges {
        if edge.kind == kind && view.stages[edge.to_node].id == stage {
            assert_eq!(edge.precision, Precision::Approximate);
            let read = (
                view.stages[edge.from_node].id.as_str(),
                edge.from_field.as_str(),
            );
            if !reads.contains(&read) {
                reads.push(read);
            }
        }
    }
    reads
}

/// `filters` are the fields that decide which groups the Cull removes. The view
/// made from the text alone knows only those that its rules read.
fn check_flow(view: PipelineView, filters: &[&str]) {
    let route = reads(&view, "split", Kind::Conditional);
    assert_eq!(route, [("prune", "units"), ("prune", "amount")]);
    let filter = reads(&view, "prune", Kind::Filter);
    let filter: Vec<_> = filter.into_iter().map(|(_, field)| field).collect();
    assert_eq!(filter, filters);
    assert!(reads(&view, "combined", Kind::JoinKey).is_empty());
}

fn views(
    sources: &str,
    operators: &str,
    ports: &str,
    bindings: &str,
) -> (PipelineView, PipelineView) {
    let body = format!(
        "_compose:\n  name: decision\n  inputs:\n{ports}\n  outputs:\n    result: combined\n  config_schema: {{}}\nnodes:{operators}"
    );
    let fixture = support::Composition::new("decision.comp.yaml", &body);
    let compile = |nodes: &str| {
        let yaml = format!("pipeline:\n  name: example\nnodes:{sources}{nodes}{SINK}");
        parse_config(&yaml)
            .unwrap()
            .compile(&fixture.context())
            .unwrap()
    };
    let plan = compile(operators);
    if bindings.lines().count() == 3 {
        // Ensure the fixture actually exercises planner decomposition.
        assert_eq!(plan.dag().graph.node_weights().filter(|node| matches!(node, PlanNode::Combine {decomposed_from: Some(name), ..} if name=="combined")).count(),2);
    }
    let call = compile(&format!(
        "  - type: composition\n    name: combined\n    input: events\n    use: ./decision.comp.yaml\n    inputs:\n{bindings}\n"
    ));
    let body = call
        .dag()
        .graph
        .node_weights()
        .find_map(|node| match node {
            PlanNode::Composition { body, .. } => call.body_of(*body),
            _ => None,
        })
        .unwrap();
    (derive_resolved_pipeline_view(&plan), derive_body_view(body))
}

#[test]
fn route_order_cull_aggregate_and_merge() {
    let (top, body) = views(
        SOURCE,
        OPS,
        r#"    events:
      schema:
        - { name: gid, type: string }
        - { name: amount, type: int }
        - { name: units, type: int }"#,
        "      events: events",
    );
    check_flow(top, &["amount", "gid"]);
    check_flow(body, &["amount", "gid"]);
}

fn join_views(names: &[&str], operators: &str) -> (PipelineView, PipelineView) {
    let port = r#"    events:
      schema:
        - { name: gid, type: string }
        - { name: amount, type: int }
        - { name: units, type: int }"#;
    let sources = names
        .iter()
        .map(|name| SOURCE.replace("events", name))
        .collect::<String>();
    let ports = names
        .iter()
        .map(|name| port.replace("events", name))
        .collect::<Vec<_>>()
        .join("\n");
    let bindings = names
        .iter()
        .map(|name| format!("      {name}: {name}"))
        .collect::<Vec<_>>()
        .join("\n");
    views(&sources, operators, &ports, &bindings)
}

fn check_join(view: PipelineView, keys: &[(&str, &str)], values: &[(&str, &str)]) {
    let mut actual_keys: Vec<_> = view
        .field_edges
        .iter()
        .filter(|edge| edge.kind == Kind::JoinKey && edge.to_field == "result")
        .map(|edge| {
            assert_eq!(view.stages[edge.to_node].id, "combined");
            assert_eq!(edge.precision, Precision::Approximate);
            (
                view.stages[edge.from_node].id.as_str(),
                edge.from_field.as_str(),
            )
        })
        .collect();
    actual_keys.sort();
    assert_eq!(actual_keys, keys);
    let mut actual_values: Vec<_> = view
        .field_edges
        .iter()
        .filter(|edge| edge.kind == Kind::Derive && edge.to_field == "result")
        .map(|edge| {
            assert_eq!(view.stages[edge.to_node].id, "combined");
            assert_eq!(edge.precision, Precision::Exact);
            (
                view.stages[edge.from_node].id.as_str(),
                edge.from_field.as_str(),
            )
        })
        .collect();
    actual_values.sort();
    assert_eq!(actual_values, values);
}

#[test]
fn qualified_join_keys_use_their_own_producer() {
    let (top, body) = join_views(
        &["events", "lookup"],
        r#"
  - type: combine
    name: combined
    input:
      l: lookup
      r: events
    config:
      where: "l.units == r.amount"
      match: first
      on_miss: skip
      propagate_ck: all
      cxl: |
        emit result = r.units + l.amount
"#,
    );
    for view in [top, body] {
        check_join(
            view,
            &[("events", "amount"), ("lookup", "units")],
            &[("events", "units"), ("lookup", "amount")],
        );
    }
}

#[test]
fn three_way_join_preserves_all_producers() {
    let (top, body) = join_views(
        &["events", "lookup", "rates"],
        r#"
  - type: combine
    name: combined
    input:
      l: lookup
      r: events
      s: rates
    config:
      where: "l.units == r.amount and r.units == s.amount"
      match: first
      on_miss: skip
      propagate_ck: driver
      cxl: |
        emit result = r.units + l.amount + s.units
"#,
    );
    for view in [top, body] {
        check_join(
            view,
            &[
                ("events", "amount"),
                ("events", "units"),
                ("lookup", "units"),
                ("rates", "amount"),
            ],
            &[
                ("events", "units"),
                ("lookup", "amount"),
                ("rates", "units"),
            ],
        );
    }
}

#[test]
fn authored_approximation() {
    let config = parse_config(&format!(
        "pipeline:\n  name: example\nnodes:{SOURCE}{OPS}{SINK}"
    ))
    .unwrap();
    check_flow(
        klinx_core::pipeline_view::derive_pipeline_view(&config),
        &["amount"],
    );
}

#[test]
fn composition_calls_follow_port_bindings_without_a_header_input() {
    use clinker_core_types::span::FileId;
    use clinker_plan::config::composition::CompositionFile;
    use klinx_core::pipeline_view::{derive_composition_view, derive_pipeline_view};
    use std::num::NonZeroU32;

    let calls = r#"
  - type: composition
    name: local
    use: ./local.comp.yaml
    inputs: {}
  - type: composition
    name: combined
    use: ./join.comp.yaml
    inputs:
      a: events
      b: local
      c: events
"#;
    let pipeline = parse_config(&format!(
        "pipeline:\n  name: example\nnodes:{SOURCE}{calls}{SINK}"
    ))
    .unwrap();
    let nested = CompositionFile::parse(
        &format!("_compose:\n  name: nested\n  inputs: {{events: {{}}}}\n  outputs: {{out: combined}}\n  config_schema: {{}}\nnodes:{calls}"),
        FileId::new(NonZeroU32::MIN),
        "nested.comp.yaml".into(),
    ).unwrap();
    for view in [
        derive_pipeline_view(&pipeline),
        derive_composition_view(&nested),
    ] {
        let edges: Vec<_> = view
            .connections
            .iter()
            .filter(|edge| edge.to <= 2)
            .map(|edge| (edge.from, edge.to, edge.from_branch))
            .collect();
        assert_eq!(edges, [(0, 2, None), (1, 2, None)]);
    }
}
