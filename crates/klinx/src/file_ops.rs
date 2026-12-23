//! Desktop synchronous workspace reads and saves.
//! Tabs keep the original content hash for dirty checks and write conflicts.

use std::path::Path;

use klinx_api::{
    ContentHash, DocumentId, WorkspaceBackend, WorkspaceError, WriteCondition, WriteRequest,
};

use crate::{local_backend::LocalBackend, workspace};

/// Compute a blake3 hash of YAML content for dirty-state comparison.
pub fn compute_hash(yaml: &str) -> [u8; 32] {
    *blake3::hash(yaml.as_bytes()).as_bytes()
}

// Standalone files selected through the native dialog use their enclosing
// directory as a workspace until the user creates a manifest.
fn open_document(path: &Path) -> Result<(LocalBackend, DocumentId), WorkspaceError> {
    let path = std::path::absolute(path).map_err(|_| WorkspaceError::InvalidPath)?;
    let parent = path.parent().ok_or(WorkspaceError::InvalidPath)?;
    let root = workspace::detect_workspace(parent);
    let backend = LocalBackend::open(root.as_deref().unwrap_or(parent))?;
    let document = backend.document_id(&path)?;
    Ok((backend, document))
}

/// Read an exact UTF-8 snapshot from the desktop workspace.
pub fn read_pipeline_file(path: &Path) -> Result<String, String> {
    open_document(path)
        .and_then(|(backend, document)| backend.read(&document))
        .map(|snapshot| snapshot.text)
        .map_err(|e| format!("Failed to read {}: {e}", path.display()))
}

/// Save against the tab's last known contents. A different destination has
/// already been confirmed in the Save As dialog and needs its own validator.
pub fn write_pipeline_file(
    path: &Path,
    content: &str,
    saved: Option<[u8; 32]>,
) -> Result<(), String> {
    open_document(path)
        .and_then(|(backend, document)| {
            let expected = match saved {
                Some(hash) => WriteCondition::Match(ContentHash(
                    blake3::Hash::from(hash).to_hex().to_string(),
                )),
                None => match backend.read(&document) {
                    Ok(snapshot) => WriteCondition::Match(snapshot.hash),
                    Err(WorkspaceError::NotFound) => WriteCondition::Create,
                    Err(error) => return Err(error),
                },
            };
            backend.write(&WriteRequest {
                document,
                text: content.to_owned(),
                expected,
            })
        })
        .map(|_| ())
        .map_err(|error| match error {
            WorkspaceError::Conflict { .. } => format!(
                "{} changed on disk. Use Save As to keep your edits in another file.",
                path.display()
            ),
            _ => format!("Failed to write {}: {error}", path.display()),
        })
}
