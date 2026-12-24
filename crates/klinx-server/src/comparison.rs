//! Historical reads shared by the authorized service and trusted local export.
//! Only the CLI takes a checkout path. HTTP callers supply a checked handle.
use crate::compile;
use klinx_api::{
    AuthoringView, CompileIdentity, CompileOutcome, CompileRequest, CompileResponse, DocumentId,
    WorkspaceError, WorkspaceId, WorkspacePath,
};
use klinx_core::pipeline_view::PipelineView;
use klinx_git::{GitCliOps, GitOps};
use std::ffi::OsString;
use std::io::{self, Write};
use std::path::Path;

type Snapshot = CompileResponse<AuthoringView<PipelineView>>;
type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;
const USAGE: &str = "Usage: klinx-server compare-json <repo> <path> <full-base-oid> <full-draft-oid> [other-full-oid ...]";
const LIMIT: usize = 8 * 1024 * 1024;

/// The caller must authorize both the document and the exact commit before reading.
pub(crate) fn snapshot(
    git: &dyn GitOps,
    document: &DocumentId,
    revision: String,
) -> std::result::Result<Snapshot, WorkspaceError> {
    compile::compile(read_revision(git, document, revision)?)
}

fn read_revision(
    git: &dyn GitOps,
    document: &DocumentId,
    revision: String,
) -> std::result::Result<CompileRequest, WorkspaceError> {
    let text = git
        .yaml_at_commit(&revision, Path::new(document.path.as_str()), 1024 * 1024)
        .map_err(|_| WorkspaceError::InvalidRequest)?;
    Ok(CompileRequest {
        identity: CompileIdentity {
            document: document.clone(),
            draft_revision: revision,
            inputs_revision: compile::INPUTS.into(),
            target: "$document".into(),
            channel: None,
        },
        text,
    })
}

pub(crate) fn run(args: &[OsString]) -> Result<()> {
    if let [help] = args
        && help == "--help"
    {
        println!("{USAGE}");
        return Ok(());
    }
    let [repo, path, commits @ ..] = args else {
        return Err(USAGE.into());
    };
    if !(2..=16).contains(&commits.len()) {
        return Err("select 2 to 16 distinct revisions".into());
    }
    let path = path.to_str().ok_or(USAGE)?;
    if path.len() > 4096 || path.chars().any(char::is_control) {
        return Err("expected a repository-relative YAML path".into());
    }
    let path = WorkspacePath::try_from(path)?;
    let mut seen = std::collections::HashSet::new();
    if commits
        .iter()
        .any(|oid| !seen.insert(oid.to_ascii_lowercase()))
    {
        return Err("choose distinct commits".into());
    }
    let git = GitCliOps::discover(Path::new(repo))?;
    // Buffer the final envelope until all revisions pass. Release each graph
    // before compiling the next so sixteen large revisions cannot accumulate.
    let end = if commits.len() > 2 {
        b"]}\n".as_slice()
    } else {
        b"}\n"
    };
    let mut bytes = Vec::new();
    let scope = DocumentId {
        workspace: WorkspaceId(uuid::Uuid::new_v4().to_string()),
        path: path.clone(),
    };
    for (index, oid) in commits.iter().enumerate() {
        let document = DocumentId {
            workspace: WorkspaceId(uuid::Uuid::new_v4().to_string()),
            path: path.clone(),
        };
        let result = read_revision(&git, &document, oid.to_str().ok_or(USAGE)?.to_owned())
            .and_then(|request| compile::export(request, &scope))
            .map_err(|err| match err {
                WorkspaceError::InvalidRequest => {
                    "expected a full commit ID and a regular YAML file up to 1 MiB"
                }
                _ => "snapshot compiler unavailable",
            })?;
        if matches!(result.outcome, CompileOutcome::Partial(_)) {
            return Err("local export requires a self-contained pipeline".into());
        }
        if index == 0 && !matches!(result.outcome, CompileOutcome::Resolved(_)) {
            return Err(format!("base compilation failed: {:?}", result.diagnostics).into());
        }
        bytes.extend_from_slice(match index {
            0 => b"{\"base\":",
            1 => b",\"draft\":",
            2 => b",\"revisions\":[",
            _ => b",",
        });
        serde_json::to_writer(&mut bytes, &result)?;
        if bytes.len() + end.len() > LIMIT {
            return Err("comparison exceeds 8 MiB, select fewer revisions".into());
        }
    }
    bytes.extend_from_slice(end);
    io::stdout().lock().write_all(&bytes)?;
    Ok(())
}
