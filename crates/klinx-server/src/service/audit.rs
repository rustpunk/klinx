//! The operator owns the append-only destination on stdout. Neither HTTP
//! requests nor writable checkouts can choose a log path or supply log fields.
use super::Error;
use klinx_api::DocumentId;
use serde::Serialize;
use std::{
    io::{self, Write},
    sync::atomic::{AtomicBool, Ordering},
    time::{SystemTime, UNIX_EPOCH},
};
use uuid::Uuid;

#[derive(Clone, Copy, Serialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum Operation {
    Save,
    SaveAs,
    Create,
    Clone,
    Branch,
    Stage,
    Unstage,
    Commit,
    Push,
    Fetch,
    Pull,
    Switch,
    DataList,
    DataRead,
}

#[derive(Serialize)]
#[serde(rename_all = "snake_case")]
enum Outcome {
    Started,
    Succeeded,
    Conflict,
    Failed,
}

pub(super) struct Target {
    actor: blake3::Hash,
    workspace: String,
    document: blake3::Hash,
}

impl Target {
    pub(super) fn new(
        owner: Option<blake3::Hash>,
        document: &DocumentId,
        remote: Option<(u64, &str)>,
    ) -> Self {
        let workspace = document.workspace.0.clone();
        // Token-mode sessions have no IdP subject. Never hash a login token.
        let actor = owner.unwrap_or_else(|| blake3::hash(workspace.as_bytes()));
        let mut target = blake3::Hasher::new_derive_key("klinx audit document v1");
        target.update(actor.as_bytes());
        if let Some((user, repo)) = remote {
            target.update(b"github\0");
            target.update(&user.to_le_bytes());
            target.update(repo.as_bytes());
        }
        target.update(b"\0");
        target.update(document.path.as_str().as_bytes());
        Self {
            actor,
            workspace,
            document: target.finalize(),
        }
    }

    pub(super) fn tangled(
        owner: Option<blake3::Hash>,
        document: &DocumentId,
        account: &str,
        repository: &str,
    ) -> Self {
        let mut target = Self::new(owner, document, None);
        let mut hash = blake3::Hasher::new_derive_key("klinx audit tangled document v1");
        hash.update(target.document.as_bytes());
        hash.update(account.as_bytes());
        hash.update(b"\0");
        hash.update(repository.as_bytes());
        target.document = hash.finalize();
        target
    }

    pub(super) fn data(mut self, location: &str, path: Option<&str>) -> Self {
        let mut hash = blake3::Hasher::new_derive_key("klinx audit data v1");
        hash.update(self.document.as_bytes());
        hash.update(&(location.len() as u64).to_le_bytes());
        hash.update(location.as_bytes());
        if let Some(path) = path {
            hash.update(path.as_bytes());
        }
        self.document = hash.finalize();
        self
    }

    pub(super) fn start(self, operation: Operation) -> Result<Attempt, Error> {
        let mut attempt = Attempt {
            target: self,
            id: Uuid::new_v4(),
            operation,
            pending: false,
        };
        attempt.emit(Outcome::Started)?;
        attempt.pending = true;
        Ok(attempt)
    }

    // Unlike an irreversible write, a preview can still be withheld if the
    // audit destination fails while recording the outcome.
    pub(super) fn inspect<T>(
        self,
        operation: Operation,
        read: impl FnOnce() -> Result<T, Error>,
    ) -> Result<T, Error> {
        let mut attempt = self.start(operation)?;
        let result = read();
        attempt.pending = false;
        attempt.emit(if result.is_ok() {
            Outcome::Succeeded
        } else {
            Outcome::Failed
        })?;
        result
    }

    pub(super) fn run<T>(
        self,
        operation: Operation,
        mutate: impl FnOnce() -> Result<T, Error>,
    ) -> Result<T, Error> {
        let attempt = self.start(operation)?;
        let result = mutate();
        attempt.finish(&result);
        result
    }
}

pub(super) struct Attempt {
    target: Target,
    id: Uuid,
    operation: Operation,
    pending: bool,
}

static FAILED: AtomicBool = AtomicBool::new(false);

impl Attempt {
    fn write(&self, outcome: Outcome, mut out: impl Write) -> io::Result<()> {
        let time_ms = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_err(io::Error::other)?
            .as_millis();
        let record = serde_json::json!({
            "version": 1, "time_ms": time_ms, "id": self.id.to_string(),
            "actor": self.target.actor.to_hex().as_str(), "workspace": self.target.workspace,
            "target": self.target.document.to_hex().as_str(),
            "operation": self.operation, "outcome": outcome,
        });
        writeln!(out, "{record}")?;
        out.flush()
    }

    fn emit(&self, outcome: Outcome) -> Result<(), Error> {
        let out = io::stdout().lock();
        if FAILED.load(Ordering::Relaxed) || self.write(outcome, out).is_err() {
            if !FAILED.swap(true, Ordering::Relaxed) {
                let _ = writeln!(
                    io::stderr(),
                    "Audit stream unavailable. Further mutations disabled."
                );
            }
            return Err(Error::Unavailable);
        }
        Ok(())
    }

    pub(super) fn finish<T>(mut self, result: &Result<T, Error>) {
        self.pending = false;
        // An already completed push or commit cannot be safely retried on
        // audit failure. Keep its real result and disable subsequent writes.
        let _ = self.emit(match result {
            Ok(_) => Outcome::Succeeded,
            Err(Error::Conflict { .. } | Error::StaleInputs) => Outcome::Conflict,
            Err(_) => Outcome::Failed,
        });
    }
}

impl Drop for Attempt {
    fn drop(&mut self) {
        // Staged clones can be abandoned during the second authorization check.
        if self.pending {
            let _ = self.emit(Outcome::Failed);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use klinx_api::{WorkspaceId, WorkspacePath};

    fn document(path: &str) -> DocumentId {
        DocumentId {
            workspace: WorkspaceId(Uuid::new_v4().to_string()),
            path: WorkspacePath::try_from(path.to_owned()).unwrap(),
        }
    }

    #[test]
    fn fingerprints_follow_principal_account_repository_and_document() {
        let owner = Some(blake3::hash(b"issuer\0subject"));
        let doc = document("secret.yaml");
        let target = |owner, doc: &DocumentId, remote| Target::new(owner, doc, remote).document;
        let original = target(owner, &doc, Some((1, "23")));
        assert_eq!(
            original,
            target(owner, &document("secret.yaml"), Some((1, "23")))
        );
        assert_ne!(
            original,
            target(owner, &document("other.yaml"), Some((1, "23")))
        );
        assert_ne!(original, target(owner, &doc, Some((12, "3"))));
        assert_ne!(original, target(owner, &doc, Some((1, "24"))));
        assert_ne!(original, target(owner, &doc, None));
        assert_ne!(original, target(None, &doc, Some((1, "23"))));
        assert_ne!(
            target(None, &doc, None),
            target(None, &document("secret.yaml"), None)
        );
    }

    #[test]
    fn serialized_event_does_not_contain_raw_paths_or_conflict_details() {
        let attempt = Attempt {
            id: Uuid::new_v4(),
            operation: Operation::Save,
            pending: false,
            target: Target::new(None, &document("secret.yaml"), None),
        };
        let mut out = Vec::new();
        attempt.write(Outcome::Conflict, &mut out).unwrap();
        let text = String::from_utf8(out).unwrap();
        assert!(!text.contains("secret.yaml"));
        assert_eq!(text.lines().count(), 1);
        let event: serde_json::Value = serde_json::from_str(&text).unwrap();
        assert_eq!(event["outcome"], "conflict");
        assert_eq!(event.as_object().unwrap().len(), 8);
    }
}
