//! Pipeline presentation and source-preserving YAML operations shared by Klinx clients.
//! The host owns workspace I/O and executor-backed recovery of invalid drafts.

pub mod composition_scope;
pub mod parse_diagnostics;
pub mod pipeline_view;
pub mod snapshot;
pub mod stage_search;
pub mod sync;
pub mod templates;
mod trace;
pub mod yaml_patch;

#[cfg(test)]
#[path = "../tests/support/mod.rs"]
mod support;
