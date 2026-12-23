//! Workspace-scoped Git commands. Credentials, author identity, remote addresses
//! and process options belong to the backend, outside the client contract.

use super::{WorkspaceId, WorkspacePath};
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GitRequest {
    pub workspace: WorkspaceId,
    pub operation: GitOperation,
}

/// Paths use repository-relative names. An adapter for a nested workspace
/// must check their scope before dispatch, including implicit bulk operations.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum GitOperation {
    /// Open the authorized repository, cloning on first access.
    Open,
    Status,
    Branches,
    Switch {
        branch: String,
    },
    /// Create and switch from the current HEAD. Switch to the desired base first.
    CreateBranch {
        name: String,
    },
    Log {
        limit: u32,
    },
    /// Read a literal repository path at a full commit ID. The backend sets
    /// the size limit and authorizes the repository and requested history.
    YamlAtCommit {
        commit: String,
        path: WorkspacePath,
    },
    Blame {
        path: WorkspacePath,
    },
    Diff {
        path: WorkspacePath,
    },
    Stage {
        paths: Vec<WorkspacePath>,
    },
    Unstage {
        paths: Vec<WorkspacePath>,
    },
    StageAll,
    Commit {
        message: String,
    },
    Fetch,
    Pull,
    Push,
    Conflicts,
    ConflictText {
        path: WorkspacePath,
    },
    Stashes,
    Stash {
        /// Object id shown at this position when the action was chosen.
        expected_id: String,
        index: u32,
        action: StashAction,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StashAction {
    Apply,
    Pop,
    Drop,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", content = "data", rename_all = "snake_case")]
pub enum GitResponse {
    Status(RepoStatus),
    Branches(Vec<Branch>),
    Log(Vec<Commit>),
    YamlAtCommit(String),
    Blame(Vec<BlameLine>),
    Diff(String),
    Committed(Commit),
    Conflicts(Vec<Conflict>),
    ConflictText(String),
    Stashes(Vec<Stash>),
    Completed,
}

/// Server-side Git operations should refresh this snapshot after a mutation.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RepoStatus {
    pub current: Branch,
    pub files: Vec<ChangedFile>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Branch {
    pub name: String,
    pub is_current: bool,
    pub ahead: u32,
    pub behind: u32,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChangedFile {
    pub path: WorkspacePath,
    pub status: FileStatus,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FileStatus {
    Added,
    Modified,
    Deleted,
    Renamed,
    Untracked,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Commit {
    pub id: String,
    pub author: String,
    pub email: String,
    pub timestamp: i64,
    pub subject: String,
    pub body: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct BlameLine {
    pub line: u32,
    pub commit_id: String,
    pub author: String,
    pub email: String,
    pub timestamp: i64,
    pub summary: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Stash {
    /// Full stash commit id. Reflog positions can change.
    pub id: String,
    pub index: u32,
    pub message: String,
}

/// An unmerged path remains a conflict even if it has no visible markers.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Conflict {
    pub path: WorkspacePath,
    pub conflict_count: u32,
}
