use klinx_core::pipeline_view::{RecoveredStage, recovered_pipeline_view};

#[test]
fn partial_graph_preserves_stage_identity_and_full_unicode_diagnostics() {
    let message = format!("{}échec de validation", "x".repeat(36));
    let view = recovered_pipeline_view(
        [RecoveredStage::Source {
            name: "orders",
            target: "orders.csv".into(),
        }]
        .into_iter(),
        [
            RecoveredStage::Transform {
                name: "calculate",
                cxl: "emit total = amount",
                description: Some("Invoice total"),
            },
            RecoveredStage::Error {
                index: 1,
                message: &message,
            },
        ]
        .into_iter(),
        [RecoveredStage::Output {
            name: "export",
            path: "totals.csv",
        }]
        .into_iter(),
    );

    let [source, calculate, error, output] = view.stages.as_slice() else {
        panic!("expected four recovered stages");
    };
    assert_eq!(source.subtitle, "orders.csv");
    assert_eq!(calculate.cxl_source.as_deref(), Some("emit total = amount"));
    assert_eq!(calculate.description.as_deref(), Some("Invoice total"));
    assert_eq!(error.id, "_err_transform_1");
    assert_eq!(error.label, "transform #2");
    assert_eq!(error.subtitle, format!("{}...", "x".repeat(36)));
    assert_eq!(error.error_message.as_deref(), Some(message.as_str()));
    assert_eq!(output.subtitle, "totals.csv");
    assert!(
        view.stages
            .windows(2)
            .all(|pair| pair[0].canvas_x < pair[1].canvas_x)
    );
    assert!(view.field_edges.is_empty());
    assert!(view.stages.iter().all(|stage| stage.fields.is_empty()));
}
