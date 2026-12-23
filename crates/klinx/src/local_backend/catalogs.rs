//! Clinker catalog operations on the trusted desktop workspace. The engine
//! walks directories and resolves schema links, including during validation.
//! Keep native paths and engine types out of the hosted request contract.

use std::path::{Path, PathBuf};

use clinker_plan::config::{ClinkerToml, PipelineConfig};
use clinker_schema::{SchemaIndex, SchemaParseError, SchemaWarning};
use klinx_api::WorkspaceBackend;

use super::LocalBackend;
use crate::{state::ChannelSummary, workspace::Workspace};

impl LocalBackend {
    /// Apply the manifest's discovery rules to the selected desktop workspace.
    pub(crate) fn desktop_schema_index(
        ws: &Workspace,
    ) -> (SchemaIndex, Vec<(PathBuf, SchemaParseError)>) {
        clinker_schema::build_workspace_schema_index(
            &ws.root,
            &ws.schema_dir(),
            &ws.pipeline_include_globs(),
            &ws.pipeline_exclude_globs(),
        )
    }

    /// Validation can canonicalize both the source reference and index paths.
    pub(crate) fn desktop_schema_warnings(
        ws: &Workspace,
        config: &PipelineConfig,
        index: &SchemaIndex,
    ) -> Vec<SchemaWarning> {
        clinker_schema::validate_pipeline(config, index, &ws.root)
    }

    /// Use the CLI's shard layout. An absent or unreadable catalog is
    /// nonfatal during discovery. Actual channel use reports engine errors.
    pub(crate) fn desktop_channels(&self) -> Option<Vec<ChannelSummary>> {
        let root = &self.selected_root;
        let toml = ClinkerToml::load_from_workspace(root).ok()?;
        let discovered = clinker_channel::scan_channels(&toml.channel, root).ok()?;
        if discovered.is_empty() {
            return None;
        }
        Some(
            discovered
                .into_iter()
                .map(|channel| ChannelSummary {
                    files: self.channel_files(&channel.dir),
                    id: channel.id,
                    dir: channel.dir,
                })
                .collect(),
        )
    }

    /// The channel's manifest and per-target overlay files directly inside its
    /// tenant folder, sorted by path.
    fn channel_files(&self, dir: &Path) -> Vec<PathBuf> {
        let Ok(directory) = self.document_id(dir) else {
            return Vec::new();
        };
        let mut files: Vec<PathBuf> = self
            .list(&klinx_api::ListRequest {
                workspace: directory.workspace,
                directory: Some(directory.path),
            })
            .unwrap_or_default()
            .into_iter()
            .filter(|entry| entry.kind == klinx_api::EntryKind::File)
            .filter_map(|entry| Some(dir.join(Path::new(entry.path.as_str()).file_name()?)))
            .filter(|p| {
                p.file_name().and_then(|n| n.to_str()).is_some_and(|n| {
                    n == clinker_channel::CHANNEL_MANIFEST_FILE || n.ends_with(".channel.yaml")
                })
            })
            .collect();
        files.sort();
        files
    }
}
