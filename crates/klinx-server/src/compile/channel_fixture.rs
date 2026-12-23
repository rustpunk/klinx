use clinker_plan::{
    config::{ChannelLayout, GroupLayout, PipelineConfig, ShardScheme},
    plan::CompiledPlan,
};
use std::{fs, path::Path};
fn files(id: &str) -> Option<Vec<(&'static str, &'static str)>> {
    Some(match id {
        "express-logistics" => vec![
            (
                "channel/express-logistics/channel.cfg.yaml",
                r#"channel:
  name: express-logistics
  targets: [order_fulfillment]
labels: { tier: enterprise }
vars:
  static:
    express_surcharge: { type: float, default: 91.23741 }
"#,
            ),
            (
                "channel/express-logistics/order_fulfillment.channel.yaml",
                r#"channel:
  target: ../../pipeline/order_fulfillment.yaml
vars:
  static:
    express_surcharge: { type: float, default: 82.55571 }
"#,
            ),
            (
                "group/enterprise.group.yaml",
                r#"group:
  name: enterprise
  targets: { pipelines: [order_fulfillment] }
  match: 'tier == "enterprise"'
  priority: 20
vars:
  static:
    high_value_threshold: { type: int, default: 68913 }
"#,
            ),
        ],
        "warehouse-west" => vec![(
            "channel/warehouse-west/channel.cfg.yaml",
            r#"channel:
  name: warehouse-west
  targets: [order_fulfillment]
vars:
  static:
    express_surcharge: { type: float, default: 91.23741 }
"#,
        )],
        "broken" => vec![(
            "channel/broken/channel.cfg.yaml",
            r#"channel:
  name: broken
  targets: [order_fulfillment]
vars:
  static:
    express_surcharge: { type: string, default: rejected_private_value }
"#,
        )],
        _ => return None,
    })
}
pub(crate) fn revision(id: &str) -> Option<String> {
    let mut hash = blake3::Hasher::new();
    hash.update(super::INPUTS.as_bytes());
    for (path, data) in files(id)? {
        hash.update(&[0])
            .update(path.as_bytes())
            .update(&[0])
            .update(data.as_bytes());
    }
    Some(hash.finalize().to_hex().to_string())
}
pub(crate) fn choices() -> Vec<serde_json::Value> {
    ["express-logistics", "warehouse-west", "broken"]
        .map(|id| serde_json::json!({"id":id,"inputs_revision":revision(id).unwrap()}))
        .to_vec()
}
pub(super) fn apply(
    root: &Path,
    id: &str,
    config: &PipelineConfig,
    plan: &mut CompiledPlan,
) -> Option<klinx_api::ChannelProvenance> {
    if config.pipeline.name != "order_fulfillment" {
        return None;
    }
    let dir = root.join("fixture");
    fs::create_dir(&dir).ok()?;
    let result = (|| {
        for (path, data) in files(id)? {
            let p = dir.join(path);
            fs::create_dir_all(p.parent()?).ok()?;
            fs::write(p, data).ok()?;
        }
        let res = clinker_channel::resolve(
            &dir,
            &ChannelLayout {
                root: "channel".into(),
                shard: ShardScheme::None,
            },
            &GroupLayout {
                root: "group".into(),
            },
            "order_fulfillment",
            Some(id),
            &[],
            true,
        )
        .ok()?;
        // Static variable overlays are applied after the ordinary compiler gates.
        if res.modifies_compiled_config() {
            return None;
        }
        let overlay = res.apply_config_and_vars(plan, config);
        super::channel_projection::project(plan, &overlay, id)
    })();
    fs::remove_dir_all(dir).ok()?;
    result
}
