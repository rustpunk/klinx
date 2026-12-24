mod support;

use clinker_plan::config::parse_config;
use klinx_core::composition_scope::resolve;
use klinx_core::pipeline_view::{FieldEdgeKind, Precision};
use klinx_core::pipeline_view::{derive_body_scope, derive_resolved_pipeline_view};

fn leaf(name: &str, column: &str) -> String {
    format!(
        r#"_compose:
  name: {name}
  inputs:
    data:
      schema:
        - {{ name: a, type: int }}
        - {{ name: b, type: int }}
  outputs:
    result: compute
  config_schema: {{}}
nodes:
  - type: transform
    name: prepare
    input: data
    config:
      cxl: |
        emit seed = 1
  - type: transform
    name: compute
    input: prepare
    config:
      cxl: |
        emit score = {column} + 1
"#
    )
}

fn wrapper(name: &str, child: &str) -> String {
    format!(
        r#"_compose:
  name: {name}
  inputs:
    data:
      schema:
        - {{ name: a, type: int }}
        - {{ name: b, type: int }}
  outputs:
    result: finish
  config_schema: {{}}
nodes:
  - type: composition
    name: inner
    input: data
    use: ./{child}.comp.yaml
    inputs:
      data: data
  - type: transform
    name: finish
    input: inner
    config:
      cxl: |
        emit total = score + 1
"#
    )
}

fn compile(right: &str, alpha_input: &str) -> clinker_plan::plan::CompiledPlan {
    let fixture = support::Composition::new("left.comp.yaml", &wrapper("left", "alpha"));
    let ctx = fixture.context();
    for (name, text) in [
        ("right", wrapper("right", right)),
        ("alpha", leaf("alpha", alpha_input)),
        ("beta", leaf("beta", "b")),
    ] {
        std::fs::write(ctx.workspace_root().join(format!("{name}.comp.yaml")), text).unwrap();
    }
    let mut yaml = String::from(
        r#"pipeline:
  name: repeated_calls
nodes:
  - type: source
    name: events
    config:
      name: events
      type: csv
      path: ./events.csv
      schema:
        - { name: a, type: int }
        - { name: b, type: int }
"#,
    );
    for side in ["left", "right"] {
        yaml.push_str(&format!(
            r#"  - type: composition
    name: {side}_call
    input: events
    use: ./{side}.comp.yaml
    inputs:
      data: events
  - type: sink
    name: {side}_out
    input: {side}_call
    config:
      name: {side}_out
      type: csv
      path: ./{side}.csv
"#
        ));
    }
    parse_config(&yaml).unwrap().compile(&ctx).unwrap()
}

#[test]
fn nested_names_resolve_to_their_own_typed_field_reads() {
    let plan = compile("beta", "a");
    let root = derive_resolved_pipeline_view(&plan);
    for name in ["left_call", "right_call"] {
        let stage = root.stages.iter().find(|stage| stage.id == name).unwrap();
        assert!(stage.fields.iter().any(|field| field.name == "total"));
    }
    for (parent, expected, column) in [("left_call", "alpha", "a"), ("right_call", "beta", "b")] {
        let path = [parent, "inner"];
        let (_, body) = resolve(&plan, &path).unwrap();
        assert_eq!(body.semantic_name, expected);
        let scope = derive_body_scope(body);
        let output = scope.output_port_to_slot["result"];
        assert_eq!(scope.view.stages[output].id, "compute");
        let reads: Vec<_> = scope
            .view
            .field_edges
            .iter()
            .filter(|e| e.to_node == output && e.to_field == "score")
            .map(|e| {
                assert_eq!(scope.view.stages[e.from_node].id, "prepare");
                assert_eq!(e.kind, FieldEdgeKind::Derive);
                assert_eq!(e.precision, Precision::Exact);
                e.from_field.as_str()
            })
            .collect();
        assert_eq!(reads, [column]);
    }
    for path in [
        &[][..],
        &["inner"],
        &["events"],
        &["left_call", "compute"],
        &["right_call", "inner", "inner"],
    ] {
        assert!(resolve(&plan, path).is_none());
    }
}

#[test]
fn shared_signature_keeps_distinct_call_instances() {
    let plan = compile("alpha", "a");
    let (left_id, left) = resolve(&plan, &["left_call", "inner"]).unwrap();
    let (right_id, right) = resolve(&plan, &["right_call", "inner"]).unwrap();
    assert_eq!(left.signature_path, right.signature_path);
    assert_eq!(left.semantic_digest, right.semantic_digest);
    assert_ne!(left_id, right_id);
}

#[test]
fn a_child_edit_changes_evidence_even_with_identical_caller_bytes() {
    let before = compile("beta", "a");
    let after = compile("beta", "b");
    assert_eq!(before.pipeline_hash(), after.pipeline_hash());
    let digest = |plan: &clinker_plan::plan::CompiledPlan, parent| {
        resolve(plan, &[parent, "inner"]).unwrap().1.semantic_digest
    };
    assert_ne!(digest(&before, "left_call"), digest(&after, "left_call"));
    assert_eq!(digest(&before, "right_call"), digest(&after, "right_call"));
}
