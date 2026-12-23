//! Convert native recovery results into the portable view model.
pub use klinx_core::pipeline_view::*;

use clinker_exec::partial::{PartialItem, PartialPipelineConfig};

fn recover<'a, T>(
    item: &'a PartialItem<T>,
    valid: impl FnOnce(&'a T) -> RecoveredStage<'a>,
) -> RecoveredStage<'a> {
    match item {
        PartialItem::Ok(stage) => valid(stage),
        PartialItem::Err { index, message } => RecoveredStage::Error {
            index: *index,
            message,
        },
    }
}

/// Retain partially parsed stages and their diagnostics when strict parsing fails.
pub fn derive_partial_pipeline_view(partial: &PartialPipelineConfig) -> PipelineView {
    recovered_pipeline_view(
        partial.inputs.iter().map(|item| {
            recover(item, |s| RecoveredStage::Source {
                name: &s.name,
                target: s.display_target(),
            })
        }),
        partial.transformations.iter().map(|item| {
            recover(item, |s| RecoveredStage::Transform {
                name: &s.name,
                cxl: s.cxl_source(),
                description: s.description.as_deref(),
            })
        }),
        partial.outputs.iter().map(|item| {
            recover(item, |s| RecoveredStage::Output {
                name: &s.name,
                path: &s.path,
            })
        }),
    )
}
