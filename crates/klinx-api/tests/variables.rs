use klinx_api::{AuthoringView, VariableLineage, VariableRole};
use serde_json::{Value, json};

#[test]
fn declaration_only_wire_preserves_absent_evidence() {
    let graph = json!({"pipeline_variables":[{"name":"rate","type":"float"}],"stages":[]});
    let view: AuthoringView<Value> = serde_json::from_value(graph.clone()).unwrap();
    assert!(view.variable_lineage.is_none());
    assert_eq!(serde_json::to_value(view).unwrap(), graph);
}

#[test]
fn typed_order_evidence_round_trips_without_foreign_references_or_values() {
    let fixture: Value =
        serde_json::from_str(include_str!("fixtures/order_variables.json")).unwrap();
    let wire = json!({"stages":[],"variable_lineage":fixture});
    let view: AuthoringView<Value> = serde_json::from_value(wire.clone()).unwrap();
    assert_eq!(serde_json::to_value(&view).unwrap(), wire);
    let mut lineage = view.variable_lineage.unwrap();
    assert!(lineage.has_valid_references());
    assert_eq!(lineage.reads[1].role, VariableRole::Value);
    assert!(lineage.reads[1].in_branch);
    lineage.reads[1].start += 1;
    assert!(!lineage.has_valid_references());
    lineage.reads[1].start -= 1;
    lineage.impacts[0].read = lineage.reads.len();
    assert!(!lineage.has_valid_references());
    let mut raw = fixture;
    raw["reads"][0]["value"] = json!("private");
    assert!(serde_json::from_value::<VariableLineage>(raw).is_err());
}
