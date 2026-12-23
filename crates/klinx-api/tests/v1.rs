use klinx_api::v1::{Catalog, Save, Search, Selection, Subscription};
use serde_json::json;

#[test]
fn linked_documents_round_trip_the_observed_git_reference() {
    let reference = json!({"branch":"feature/sales","head":"a".repeat(40)});
    let document = json!({"workspace":"checkout","path":"reports/sales.yaml"});
    let save = json!({"document":document,"expected":{"match":"original"},"text":"# revised\r\n","git_ref":reference});
    let parsed: Save = serde_json::from_value(save.clone()).unwrap();
    assert_eq!(serde_json::to_value(parsed).unwrap(), save);
    let mut selection = json!({"document":document,"path":"next.yml","git_ref":reference});
    let parsed: Selection = serde_json::from_value(selection.clone()).unwrap();
    assert!(!parsed.recover);
    assert_eq!(serde_json::to_value(parsed).unwrap()["git_ref"], reference);
    selection["git_ref"]["remote"] = json!("origin");
    assert!(serde_json::from_value::<Selection>(selection).is_err());
}

#[test]
fn assigned_requests_preserve_omitted_baselines_and_reject_actor_fields() {
    let request = json!({"workspace":"assigned"});
    let catalog: Catalog = serde_json::from_value(request.clone()).unwrap();
    assert_eq!(serde_json::to_value(catalog).unwrap(), request);
    let subscription: Subscription = serde_json::from_value(request.clone()).unwrap();
    assert_eq!(serde_json::to_value(subscription).unwrap(), request);
    let mut search =
        json!({"workspace":"assigned","query":{"mode":"structural","query":"type:source"}});
    let parsed: Search = serde_json::from_value(search.clone()).unwrap();
    assert!(parsed.path_filter.is_empty());
    assert!(!parsed.all_occurrences);
    search["owner"] = json!("other");
    assert!(serde_json::from_value::<Search>(search).is_err());
}
