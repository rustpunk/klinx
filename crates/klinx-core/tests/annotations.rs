use klinx_core::sync::parse_yaml;

#[test]
fn inspector_notes_match_the_compiler_stage_accessor() {
    let yaml = include_str!("../../../examples/pipelines/customer_etl.yaml")
        .replace(
            "    name: active_only",
            "    _notes: {fields: {\"is_active\": \"CRM flag\"}, stage: \"Active customers\"}\n    name: active_only",
        )
        .replace(
            "      name: customers",
            "      _notes: {stage: \"Incoming\"}\n      name: customers",
        )
        .replace(
            "      name: results",
            "      _notes: {stage: \"Outgoing\"}\n      name: results",
        );
    let pipeline = parse_yaml(&yaml).expect("annotated customer pipeline");
    let transform = pipeline.stage_notes("active_only").unwrap();
    assert_eq!(transform["stage"], "Active customers");
    assert_eq!(transform["fields"]["is_active"], "CRM flag");
    assert_eq!(
        pipeline.stage_notes("customers").unwrap()["stage"],
        "Incoming"
    );
    assert_eq!(
        pipeline.stage_notes("results").unwrap()["stage"],
        "Outgoing"
    );
    assert!(pipeline.stage_notes("final_flag").is_none());
}
