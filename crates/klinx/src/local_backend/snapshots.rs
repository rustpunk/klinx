//! Historical comparisons never resolve inputs in the live checkout.
use super::{LocalBackend, io_error};
use klinx_api::{
    CompileIdentity, CompileRequest, CompileResponse, WorkspaceBackend, WorkspaceError,
    WorkspacePath,
};
use klinx_core::pipeline_view::PipelineView;
use klinx_git::GitCliOps;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use uuid::Uuid;

struct Scratch(PathBuf);

impl Scratch {
    fn create() -> io::Result<Self> {
        let path = std::env::temp_dir().join(format!("klinx-snapshot-{}", Uuid::new_v4()));
        let mut builder = fs::DirBuilder::new();
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            builder.mode(0o700);
        }
        builder.create(&path)?;
        Ok(Self(path))
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

impl LocalBackend {
    /// A trusted local caller can explicitly select the enclosing repository.
    /// Requests against a nested workspace retain their original scope.
    pub(crate) fn open_repository(path: &Path) -> Result<Self, WorkspaceError> {
        let git = GitCliOps::discover(path).map_err(|_| WorkspaceError::NotFound)?;
        Self::open(git.root())
    }

    /// Compile one self-contained revision under its own empty workspace.
    pub(crate) fn compile_snapshot(
        path: &WorkspacePath,
        revision: &str,
        text: String,
        target: String,
    ) -> Result<CompileResponse<PipelineView>, WorkspaceError> {
        let scratch = Scratch::create().map_err(io_error)?;
        let relative = Path::new(path.as_str());
        fs::create_dir_all(
            scratch
                .0
                .join(relative.parent().ok_or(WorkspaceError::InvalidPath)?),
        )
        .map_err(io_error)?;
        // No document bytes are materialized. Only the parent must exist for
        // LocalBackend to resolve an unsaved document.
        let backend = LocalBackend::open(&scratch.0)?;
        backend.compile(&CompileRequest {
            identity: CompileIdentity {
                document: backend.document_id(relative)?,
                draft_revision: revision.into(),
                inputs_revision: backend.inputs_revision()?,
                target,
                channel: None,
            },
            text,
        })
    }
}
