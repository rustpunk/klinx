//! Compilation provenance independent of any engine or wire transport.

use super::{ContentHash, DocumentId};
use serde::{Deserialize, Serialize};

/// A draft revision identifies exactly one text snapshot for this editor session.
/// Change it on every edit. The inputs revision covers workspace dependencies,
/// including composition and overlay changes outside the edited document.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CompileIdentity {
    pub document: DocumentId,
    pub draft_revision: String,
    pub inputs_revision: String,
    pub target: String,
    pub channel: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CompileRequest {
    pub identity: CompileIdentity,
    pub text: String,
}

/// Byte offsets refer to the exact request text, never a normalized document.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Diagnostic {
    pub message: String,
    pub severity: Severity,
    pub range: Option<std::ops::Range<u32>>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Severity {
    Error,
    Warning,
    Info,
}

/// Unavailable engine evidence cannot be mistaken for an empty resolved graph.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", content = "view", rename_all = "snake_case")]
pub enum CompileOutcome<View> {
    Resolved(View),
    Partial(View),
    Rejected,
}

/// Wire schema for the compile envelope and its graph. Reject unsupported
/// versions during decoding, independently of the engine revision.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CompileSchema {
    V1,
}

/// The backend must verify the requested input revision before echoing it.
/// Validation errors belong in diagnostics. Access and infrastructure errors
/// use the outer workspace result.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CompileResponse<View> {
    pub schema_version: CompileSchema,
    pub identity: CompileIdentity,
    pub draft_hash: ContentHash,
    pub engine_revision: String,
    pub outcome: CompileOutcome<View>,
    pub diagnostics: Vec<Diagnostic>,
}

impl<View> CompileResponse<View> {
    /// Adapt a compiled graph without changing its provenance or resolution state.
    pub fn map_view<T>(self, map: impl FnOnce(View) -> T) -> CompileResponse<T> {
        CompileResponse {
            schema_version: self.schema_version,
            identity: self.identity,
            draft_hash: self.draft_hash,
            engine_revision: self.engine_revision,
            diagnostics: self.diagnostics,
            outcome: match self.outcome {
                CompileOutcome::Resolved(view) => CompileOutcome::Resolved(map(view)),
                CompileOutcome::Partial(view) => CompileOutcome::Partial(map(view)),
                CompileOutcome::Rejected => CompileOutcome::Rejected,
            },
        }
    }

    /// Only apply results, including diagnostics, to the exact active snapshot.
    pub fn is_current(
        &self,
        active: &CompileIdentity,
        draft_hash: &ContentHash,
        engine: &str,
    ) -> bool {
        self.identity == *active && self.draft_hash == *draft_hash && self.engine_revision == engine
    }
}
