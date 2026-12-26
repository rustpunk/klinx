//! Workspace operations shared by native and browser clients.
//!
//! A backend is bound to a trusted session. Request identifiers select resources,
//! never the acting user. Authorize each operation before resolving its paths,
//! reading content or returning a conflict. Keep credentials out of payloads.

mod compile;
mod git;
pub mod v1;
mod variables;

pub use compile::*;
pub use git::*;
use serde::{Deserialize, Serialize};
pub use variables::*;

/// Opaque checkout identifier. Different users can open the same repository.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct WorkspaceId(pub String);

/// Slash-separated workspace-relative name. Validation is lexical only.
/// A storage backend still has to confine access, including through symlinks.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(try_from = "String")]
pub struct WorkspacePath(String);

impl WorkspacePath {
    /// The backend receives the exact validated spelling, without decoding it again.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl TryFrom<String> for WorkspacePath {
    type Error = WorkspaceError;

    fn try_from(path: String) -> Result<Self, Self::Error> {
        if path.contains(['\\', ':', '\0'])
            || path
                .split('/')
                .any(|part| matches!(part, "" | "." | "..") || part.eq_ignore_ascii_case(".git"))
        {
            return Err(WorkspaceError::InvalidPath);
        }
        Ok(Self(path))
    }
}

impl TryFrom<&str> for WorkspacePath {
    type Error = WorkspaceError;

    fn try_from(value: &str) -> Result<Self, Self::Error> {
        Self::try_from(value.to_owned())
    }
}

/// The same path in two checkouts identifies different documents.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DocumentId {
    pub workspace: WorkspaceId,
    pub path: WorkspacePath,
}

/// Opaque validator over the exact UTF-8 bytes, including line endings.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct ContentHash(pub String);

/// Saved text and its validator from one read.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Document {
    pub id: DocumentId,
    pub text: String,
    pub hash: ContentHash,
}

/// A create requires absence. An update requires the previously read hash.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WriteCondition {
    Create,
    Match(ContentHash),
}

impl WriteCondition {
    /// Run inside the same critical section as the replacement. A missing
    /// document conflicts with an update, even when its old content was empty.
    pub fn check(&self, current: Option<&ContentHash>) -> Result<(), WorkspaceError> {
        match (self, current) {
            (Self::Create, None) => Ok(()),
            (Self::Match(expected), Some(actual)) if expected == actual => Ok(()),
            _ => Err(WorkspaceError::Conflict {
                current: current.cloned(),
            }),
        }
    }
}

/// The caller retains this draft if the backend rejects the write.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WriteRequest {
    pub document: DocumentId,
    pub text: String,
    pub expected: WriteCondition,
}

/// Validator for the next edit of this document.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SavedDocument {
    pub document: DocumentId,
    pub hash: ContentHash,
}

/// A missing directory selects the checkout root.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ListRequest {
    pub workspace: WorkspaceId,
    pub directory: Option<WorkspacePath>,
}

/// One immediate child, with its path relative to the workspace root.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Entry {
    pub path: WorkspacePath,
    pub kind: EntryKind,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EntryKind {
    File,
    Directory,
}

/// Search modes correspond to the native text and pipeline topology searches.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "mode", rename_all = "snake_case", deny_unknown_fields)]
pub enum Query {
    Text {
        query: String,
        regex: bool,
        case_sensitive: bool,
        whole_word: bool,
    },
    Structural {
        query: String,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SearchRequest {
    pub workspace: WorkspaceId,
    pub query: Query,
}

/// Text matches use a one-based line and a half-open UTF-8 byte range on that line.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum SearchHit {
    Text {
        document: DocumentId,
        line: u32,
        content: String,
        start_byte: u32,
        end_byte: u32,
    },
    Stage {
        document: DocumentId,
        stage: String,
        stage_type: String,
        detail: String,
    },
}

/// A cursor is scoped to one authenticated checkout. None starts a subscription.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EventRequest {
    pub workspace: WorkspaceId,
    pub after: Option<String>,
}

/// A notification invalidates saved evidence. It must never replace a draft.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct EventBatch {
    pub workspace: WorkspaceId,
    pub cursor: String,
    pub changes: Vec<FileChange>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum FileChange {
    Changed {
        path: WorkspacePath,
    },
    Removed {
        path: WorkspacePath,
    },
    /// History was lost or the checkout changed. Refresh cached file identities.
    Rescan,
}

/// Client-visible failure categories. Keep native paths, tokens and stderr private.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum WorkspaceError {
    Unauthenticated,
    Forbidden,
    InvalidPath,
    InvalidRequest,
    NotFound,
    /// An absent validator means the target no longer exists.
    Conflict {
        current: Option<ContentHash>,
    },
    StaleInputs,
    Unavailable,
    /// Every place in a queue is taken, so the same request can work later.
    Busy,
}

impl std::fmt::Display for WorkspaceError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Unauthenticated => "Sign in to continue",
            Self::Forbidden => "Access denied",
            Self::InvalidPath => "Invalid workspace path",
            Self::InvalidRequest => "Invalid workspace request",
            Self::NotFound => "Resource not found",
            Self::Conflict { .. } => "The saved document changed",
            Self::StaleInputs => "The compilation inputs changed",
            Self::Unavailable => "Workspace operation unavailable",
            Self::Busy => "Every place is taken. Try again in a moment",
        })
    }
}

impl std::error::Error for WorkspaceError {}

/// Blocking workspace boundary. Run native work off the UI or HTTP event loop.
pub trait WorkspaceBackend: Send + Sync {
    /// Owned projection suitable for the client. Native engine handles stay local.
    type View;

    fn read(&self, document: &DocumentId) -> Result<Document, WorkspaceError>;

    /// Atomically check the precondition and write the exact text. Never commit or push.
    fn write(&self, request: &WriteRequest) -> Result<SavedDocument, WorkspaceError>;

    fn list(&self, request: &ListRequest) -> Result<Vec<Entry>, WorkspaceError>;
    fn search(&self, request: &SearchRequest) -> Result<Vec<SearchHit>, WorkspaceError>;

    /// Compile the supplied unsaved text without changing the checkout.
    fn compile(
        &self,
        request: &CompileRequest,
    ) -> Result<CompileResponse<Self::View>, WorkspaceError>;

    /// Execute one explicit operation under the session's repository permissions.
    fn git(&self, request: &GitRequest) -> Result<GitResponse, WorkspaceError>;

    /// Read a batch of changes for polling or stream delivery.
    fn events(&self, request: &EventRequest) -> Result<EventBatch, WorkspaceError>;
}
