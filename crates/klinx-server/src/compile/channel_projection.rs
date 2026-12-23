//! Project the sibling engine's accepted static origins into a browser report.
//! Use only after compilation and application of the selected overlay.
use clinker_channel::ChannelOverlayResult;
use clinker_core_types::Severity;
use clinker_plan::{config::composition::LayerKind, plan::CompiledPlan};
use klinx_api::{ChannelProvenance, OverrideLayer, VariableOverride};

/// Require an exact channel and complete evidence for every overridden
/// declaration. Never surface an earlier winner from a rejected layer stack.
pub fn project(
    plan: &CompiledPlan,
    overlay: &ChannelOverlayResult,
    selected: &str,
) -> Option<ChannelProvenance> {
    if plan.channel_identity()?.channel.as_deref() != Some(selected)
        || overlay
            .diagnostics
            .iter()
            .any(|d| d.severity == Severity::Error)
    {
        return None;
    }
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
        overrides,
    })
}
