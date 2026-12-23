//! JSON workspace requests. The server supplies the authenticated session and
//! rechecks access to the active checkout before acting on these identifiers.

use super::{ContentHash, DocumentId, Query, WorkspaceId, WorkspacePath, WriteCondition};
use serde::{Deserialize, Serialize};

/// Prefix for JSON operations. Provider redirects have their own stable URLs.
pub const PREFIX: &str = "/api/v1";

/// Request the assigned files in a named data location for this editor.
#[derive(Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct DataList {
    pub document: DocumentId,
    pub location: String,
}

/// Read a bounded text preview of an assigned file, relative to its data location.
#[derive(Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct DataRead {
    pub document: DocumentId,
    pub location: String,
    pub path: WorkspacePath,
}

/// Branch and commit observed together when opening a linked document.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Reference {
    pub branch: String,
    pub head: String,
}

/// List the assigned or tracked pipelines available in this checkout.
#[derive(Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Catalog {
    pub workspace: WorkspaceId,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub git_ref: Option<Reference>,
}

/// Search the authorized catalog, optionally narrowed by a path substring.
#[derive(Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Search {
    pub workspace: WorkspaceId,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub git_ref: Option<Reference>,
    pub query: Query,
    #[serde(default)]
    pub path_filter: String,
    #[serde(default)]
    pub all_occurrences: bool,
}

/// Select a pipeline or recover a previously committed selection by request ID.
#[derive(Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Selection {
    pub document: DocumentId,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub git_ref: Option<Reference>,
    pub path: WorkspacePath,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub request_id: Option<String>,
    #[serde(default)]
    pub recover: bool,
}

/// Poll for changes after the supplied content cursor on the observed branch.
#[derive(Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Subscription {
    pub workspace: WorkspaceId,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub after: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub git_ref: Option<Reference>,
}

/// Save exact YAML against the reviewed content and optional Git baseline.
#[derive(Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Save {
    pub document: DocumentId,
    pub expected: WriteCondition,
    pub text: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub git_ref: Option<Reference>,
}

/// List recent commits touching the authorized pipeline.
#[derive(Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct History {
    pub document: DocumentId,
}

/// Compare two history entries or load a base for the current editor draft.
#[derive(Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Compare {
    pub document: DocumentId,
    pub base: String,
    // Omit the second commit when the browser compares against live editor evidence.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub draft: Option<String>,
}

/// Request line attribution for the exact saved bytes and checkout.
#[derive(Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Attribution {
    pub document: DocumentId,
    pub hash: ContentHash,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub git_ref: Option<Reference>,
}

/// Create a pipeline or schema at an assigned vacant destination using a template offer.
#[derive(Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Create {
    pub document: DocumentId,
    pub path: WorkspacePath,
    pub template: String,
}

/// Save the active draft at a vacant, assigned path without altering the source.
#[derive(Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct SaveAs {
    pub document: DocumentId,
    pub path: WorkspacePath,
    pub text: String,
}
