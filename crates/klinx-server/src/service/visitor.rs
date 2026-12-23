//! In-memory samples for the validated, isolated visitor host only.
//! Display names never enter the filesystem or the data browser.
use super::{Host, compile::preview::fixture::Binding};
use std::fmt::Write;

#[derive(Default)]
pub(super) struct Samples(Option<blake3::Hash>);

impl Host {
    pub(super) fn preview_allowed(&self, checkout: &super::Checkout) -> bool {
        checkout.remote.as_ref().is_none_or(|remote| {
            remote.tangled_account().is_none()
                && remote.workspace_folder.is_none()
                && self.locations.1.permits_repository(
                    checkout.owner,
                    &remote.repository.id,
                    &remote.repository.name,
                )
        })
    }

    pub(crate) fn enable_visitor_samples(&mut self, owner: blake3::Hash) {
        self.locations.1 = Samples(Some(owner));
    }
}

pub(super) struct Sample {
    pub id: &'static str,
    pub path: &'static str,
    node: &'static str,
    csv: fn() -> String,
}

const FULFILLMENT: &[Sample] = &[
    Sample {
        id: "orders",
        path: "orders.csv",
        node: "orders",
        csv: || {
            format!(
                "{ORDER_HEADER}1,2026-01-01,2,125,P1,urgent\n2,2026-01-02,5,120,P2,normal\n3,2026-01-03,1,85,P3,high\n4,2026-01-04,1,10,P1,normal\n"
            )
        },
    },
    Sample {
        id: "rush",
        path: "rush.csv",
        node: "orders",
        csv: || {
            format!(
                "{ORDER_HEADER}11,2026-01-01,6,125,P1,urgent\n12,2026-01-02,1,120,P2,normal\n13,2026-01-03,3,85,P3,high\n"
            )
        },
    },
    Sample {
        id: "products",
        path: "products.csv",
        node: "products",
        csv: || {
            format!(
                "{PRODUCT_HEADER}P1,Desk lamp,Lighting,2\nP2,Work chair,Furniture,8\nP3,Reading light,Lighting,1\n"
            )
        },
    },
    Sample {
        id: "seasonal",
        path: "seasonal.csv",
        node: "products",
        csv: || {
            format!(
                "{PRODUCT_HEADER}P1,Patio lamp,Outdoor,3\nP2,Deck chair,Outdoor,6\nP3,Garden light,Outdoor,2\n"
            )
        },
    },
];
const ORDER_HEADER: &str = "order_id,order_date,quantity,unit_price,product_code,priority_level\n";
const PRODUCT_HEADER: &str = "product_code,product_name,category,weight_kg\n";

const LIFECYCLE: &[Sample] = &[Sample {
    id: "sample",
    path: "orders.csv",
    node: "orders",
    csv: orders,
}];
const GROUPED: &[Sample] = &[
    Sample {
        id: "returns",
        path: "returns.csv",
        node: "returns",
        csv: || "amount\n3\n1\n".into(),
    },
    Sample {
        id: "credits",
        path: "credits.csv",
        node: "credits",
        csv: || "amount\n2\n1\n".into(),
    },
];

impl Samples {
    fn permits_repository(&self, owner: Option<blake3::Hash>, id: &str, name: &str) -> bool {
        self.0.is_some() && self.0 == owner && id == "1" && name == "demo/pipelines"
    }

    pub(super) fn inputs(&self, owner: Option<blake3::Hash>, pipeline: &str) -> &'static [Sample] {
        if self.0.is_some() && self.0 == owner {
            match pipeline {
                "order_debug.yaml" => FULFILLMENT,
                "order_lifecycle.yaml" => LIFECYCLE,
                "grouped_review.yaml" => GROUPED,
                _ => &[],
            }
        } else {
            &[]
        }
    }

    pub(super) fn find(
        &self,
        owner: Option<blake3::Hash>,
        pipeline: &str,
        id: &str,
    ) -> Option<&'static Sample> {
        self.inputs(owner, pipeline).iter().find(|s| s.id == id)
    }
}

impl Sample {
    pub(super) fn binding(&self) -> Binding {
        let legacy = self.id == "sample";
        let fields = if legacy {
            Vec::new()
        } else if matches!(self.node, "orders" | "products") {
            // A join displays only fields permitted by both assignments.
            [
                "order_id",
                "order_date",
                "quantity",
                "unit_price",
                "product_code",
                "priority_level",
                "order_ref",
                "order_date_iso",
                "line_total",
                "product_name",
                "category",
                "weight_kg",
                "is_high_value",
                "shipping_cost",
            ]
            .map(String::from)
            .to_vec()
        } else {
            [
                "total",
                "amount",
                "$meta.synthetic",
                "$meta.synthesized_by",
                "$meta.mutated_by",
            ]
            .map(String::from)
            .to_vec()
        };
        Binding {
            node: self.node.into(),
            fields,
            legacy,
        }
    }

    pub(super) fn read(&self) -> String {
        (self.csv)()
    }
}

fn orders() -> String {
    let mut csv = String::from(ORDER_HEADER);
    for i in 1..=100 {
        let priority = if i % 10 == 0 { "urgent" } else { "normal" };
        let quantity = i % 7 + 1;
        writeln!(csv, "{i},2026-01-01,{quantity},{},P-{i},{priority}", i + 50).unwrap();
    }
    csv
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::compile::preview::count_orders;

    #[test]
    fn only_the_enabled_owner_can_select_a_fixed_input() {
        let owner = Some(blake3::hash(b"visitor"));
        assert!(
            Samples::default()
                .inputs(owner, "order_lifecycle.yaml")
                .is_empty()
        );
        let samples = Samples(owner);
        for user in [None, Some(blake3::hash(b"other"))] {
            assert!(samples.inputs(user, "order_lifecycle.yaml").is_empty());
            assert!(
                samples
                    .find(user, "order_lifecycle.yaml", "sample")
                    .is_none()
            );
        }
        for id in [
            "",
            "orders.csv",
            "../orders.csv",
            "/etc/passwd",
            "sample/../credits",
            "sample\0",
        ] {
            assert!(samples.find(owner, "order_lifecycle.yaml", id).is_none());
        }
    }

    #[test]
    fn only_the_disposable_repository_can_use_visitor_inputs() {
        let owner = Some(blake3::hash(b"visitor"));
        let samples = Samples(owner);
        assert!(samples.permits_repository(owner, "1", "demo/pipelines"));
        assert!(!Samples::default().permits_repository(owner, "1", "demo/pipelines"));
        assert!(!samples.permits_repository(None, "1", "demo/pipelines"));
        assert!(!samples.permits_repository(owner, "2", "demo/pipelines"));
        assert!(!samples.permits_repository(owner, "1", "other/pipelines"));
    }

    #[test]
    fn captures_are_independent_and_only_contain_synthetic_rows() {
        let owner = Some(blake3::hash(b"visitor"));
        let samples = Samples(owner);
        let sample = samples
            .find(owner, "order_lifecycle.yaml", "sample")
            .unwrap();
        let mut first = sample.read();
        first.clear();
        assert_eq!(count_orders(&sample.read()), Some(100));
        assert!(sample.binding().legacy);
        for (id, csv) in [("returns", "amount\n3\n1\n"), ("credits", "amount\n2\n1\n")] {
            let sample = samples.find(owner, "grouped_review.yaml", id).unwrap();
            assert_eq!(sample.read(), csv);
            assert_eq!(sample.binding().node, id);
            assert!(!sample.binding().legacy);
        }
    }

    #[test]
    fn visitor_fulfillment_join_and_sink_inputs() {
        use crate::compile::preview::{
            fixture::{self, Fixture, Variables},
            visitor_projection,
        };
        use serde_json::json;
        const TEXT: &str = include_str!("../../../../examples/debugger/order_debug.yaml");
        let owner = Some(blake3::hash(b"visitor"));
        let samples = Samples(owner);
        let path = "order_debug.yaml";
        assert!(samples.find(owner, path, "sample").is_none());
        assert!(
            samples
                .find(owner, "order_lifecycle.yaml", "orders")
                .is_none()
        );
        assert!(samples.inputs(owner, "order_fulfillment.yaml").is_empty());
        let fixture = |id: &str| {
            let sample = samples.find(owner, path, id).unwrap();
            let adapter = fixture::adapters(TEXT, vec![sample.binding()], &Variables::new())
                .pop()
                .unwrap()
                .unwrap();
            assert!(!adapter.binding.legacy);
            Fixture {
                adapter,
                csv: sample.read(),
                additional: vec![],
                vars: Variables::new(),
            }
        };
        let inspect = |input: &Fixture, stage: &str, output: Option<&str>| {
            let request = serde_json::from_value(json!({
                "draft": {
                    "text": TEXT,
                    "identity": {
                        "document": {"workspace":"test","path":path},
                        "draft_revision":"1", "inputs_revision":"1",
                        "target":"$document", "channel":null
                    }
                },
                "stage":stage, "mode":"output", "output":output, "input":null
            }))
            .unwrap();
            let result = visitor_projection(request, input);
            assert!(result["display"]["events"].is_array(), "{result}");
            result["display"]["events"].as_array().unwrap().clone()
        };
        let cell = |row: &serde_json::Value, name: &str| {
            row["cells"]
                .as_array()
                .unwrap()
                .iter()
                .find(|c| c["name"] == name)
                .unwrap()["value"]
                .clone()
        };
        for orders in ["orders", "rush"] {
            for products in ["products", "seasonal"] {
                let mut input = fixture(orders);
                let catalog = fixture(products);
                let rows = input.adapter.count(&input.csv).unwrap();
                assert!(rows + catalog.adapter.count(&catalog.csv).unwrap() <= 100);
                input.additional.push(catalog);
                let joined = inspect(&input, "product_lookup", None);
                assert_eq!(joined.len(), rows);
                assert_eq!(
                    cell(&joined[0], "product_name"),
                    if products == "products" {
                        "Desk lamp"
                    } else {
                        "Patio lamp"
                    }
                );
                assert_eq!(cell(&joined[0], "is_high_value"), orders == "rush");
                input
                    .vars
                    .insert("high_value_threshold".into(), "100".into());
                input.vars.insert("express_surcharge".into(), "7.5".into());
                let priority = inspect(&input, "route_priority", Some("priority_report"));
                assert_eq!(priority.len(), 2);
                assert_eq!(cell(&priority[0], "is_high_value"), true);
                assert_eq!(
                    cell(&priority[0], "shipping_cost"),
                    if orders == "orders" { "32.5" } else { "82.5" }
                );
                let normal = inspect(&input, "route_priority", Some("fulfilled_orders"));
                assert_eq!(normal.len(), rows - 2);
            }
        }
    }
}
