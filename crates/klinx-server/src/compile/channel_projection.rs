//! Where the variables of a pipeline come from in a run for a channel. Use only
//! after compilation, with an overlay that was accepted.
use clinker_channel::{ChannelOverlayResult, OverlayResolution};
use clinker_plan::{config::composition::LayerKind, plan::CompiledPlan};
use klinx_api::{ChannelProvenance, OverrideLayer, VariableOverride};

/// Require an exact channel and complete evidence for every overridden
/// declaration.
pub fn project(
    plan: &CompiledPlan,
    overlay: &ChannelOverlayResult,
    resolution: &OverlayResolution,
    unknown: Vec<String>,
) -> Option<ChannelProvenance> {
    let selected = resolution.channel_id()?;
    let mut overrides = Vec::new();
    for (key, _) in plan.config().pipeline.vars.iter().flatten() {
        if !overlay.static_vars.contains_key(key) {
            continue;
        }
        let (layer, source) = overlay.static_origin(key)?;
        let layer = match layer {
            LayerKind::Group { .. } => OverrideLayer::Group,
            LayerKind::ChannelWide if source == selected => OverrideLayer::Channel,
            LayerKind::ChannelPerTarget if source == selected => OverrideLayer::Target,
            _ => return None,
        };
        overrides.push(VariableOverride {
            key: key.clone(),
            layer,
            source: source.to_owned(),
        });
    }
    Some(ChannelProvenance {
        channel: selected.to_owned(),
        groups: (resolution.applied_groups().iter())
            .map(|group| group.name.clone())
            .collect(),
        overrides,
        unknown,
    })
}
