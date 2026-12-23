//! Reconstruct the exact open-file comparison under the checkout lock.
//! Browser object IDs are preconditions, never independent read authority.
use super::*;
use klinx_api::{CompileIdentity, Document};

#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase", deny_unknown_fields)]
pub(super) enum Review {
    Saved {},
    Staged { index: String },
    Unstaged { index: String },
    Push { base: String },
    Pull { target: String },
    Dirty { target: String },
    Diverged { target: String },
    Switch { destination: Destination },
}

pub(super) async fn show(
    State(host): State<App>,
    headers: HeaderMap,
    Json(mut change): Json<Change>,
) -> Result<Json<Value>> {
    let review = change.review.take().ok_or(Error::InvalidRequest)?;
    change
        .dispatch(host, headers, Action::Preview(review))
        .await
}

// The opaque revision covers the literal path, full object ID, mode and stage.
// It is a precondition, never a Git object selector.
pub(super) fn index_revision(review: &klinx_git::IndexReview) -> String {
    blake3::hash(review.entry.as_bytes()).to_hex().to_string()
}

impl Review {
    pub(super) fn compile(
        self,
        git: &GitCliOps,
        current: &PipelineStatus,
        saved: Document,
    ) -> std::result::Result<Value, Error> {
        let path = Path::new(saved.id.path.as_str());
        let (base, draft) = match self {
            Self::Staged { ref index } | Self::Unstaged { ref index } => {
                let staged = matches!(self, Self::Staged { .. });
                let review = current.index_review.as_ref().ok_or(Error::StaleInputs)?;
                if review.staged.is_empty()
                    || (!staged && review.unstaged.is_empty())
                    || index_revision(review) != *index
                {
                    return Err(Error::StaleInputs);
                }
                let text = git
                    .yaml_at_index(path, &review.entry)
                    .map_err(|_| Error::StaleInputs)?;
                let indexed = Snapshot::Index(index, text);
                return if staged {
                    compile_pair(git, &saved, Snapshot::Commit(&current.head), indexed)
                } else {
                    compile_pair(git, &saved, indexed, Snapshot::Saved)
                };
            }
            Self::Saved {} if !current.diff.is_empty() => (&current.head, None),
            Self::Push { base }
                if current.can_publish && current.pending_base.as_ref() == Some(&base) =>
            {
                return snapshots(git, &saved, &base, Some(&current.head));
            }
            Self::Dirty { target } if !current.diff.is_empty() => {
                let incoming = git
                    .pipeline_incoming(path)
                    .map_err(|_| Error::StaleInputs)?;
                if incoming.state != "dirty" || incoming.target != target {
                    return Err(Error::StaleInputs);
                }
                // Compare the saved bytes against the fetched tip without applying it.
                return snapshots(git, &saved, &incoming.target, None);
            }
            Self::Diverged { target } => {
                // This comparison reads the two tips, never a proposed merge.
                let incoming = git
                    .pipeline_incoming(path)
                    .map_err(|_| Error::StaleInputs)?;
                if incoming.state != "diverged" || incoming.target != target {
                    return Err(Error::StaleInputs);
                }
                (&current.head, Some(incoming.target))
            }
            Self::Pull { target } => {
                let incoming = git
                    .pipeline_incoming(path)
                    .map_err(|_| Error::StaleInputs)?;
                if incoming.state != "ready" || incoming.target != target {
                    return Err(Error::StaleInputs);
                }
                (&current.head, Some(incoming.target))
            }
            Self::Switch { destination } => {
                let dest = checked_destination(destination)?;
                let incoming = git
                    .review_switch(path, &dest)
                    .map_err(|_| Error::StaleInputs)?;
                if incoming.state != "ready" || incoming.target != dest.target {
                    return Err(Error::StaleInputs);
                }
                (&current.head, Some(incoming.target))
            }
            _ => return Err(Error::StaleInputs),
        };
        snapshots(git, &saved, base, draft.as_deref())
    }
}

fn snapshots(
    git: &GitCliOps,
    saved: &Document,
    base: &str,
    draft: Option<&str>,
) -> std::result::Result<Value, Error> {
    compile_pair(
        git,
        saved,
        Snapshot::Commit(base),
        draft.map_or(Snapshot::Saved, Snapshot::Commit),
    )
}

enum Snapshot<'a> {
    Commit(&'a str),
    Index(&'a str, String),
    Saved,
}

fn compile_pair(
    git: &GitCliOps,
    saved: &Document,
    base: Snapshot<'_>,
    draft: Snapshot<'_>,
) -> std::result::Result<Value, Error> {
    let snapshot = |source: Snapshot<'_>| {
        let (revision, text) = match source {
            Snapshot::Commit(id) => (
                id,
                git.yaml_at_commit(id, Path::new(saved.id.path.as_str()), 1024 * 1024)
                    .map_err(|_| Error::InvalidRequest)?,
            ),
            Snapshot::Index(id, text) => (id, text),
            Snapshot::Saved => (saved.hash.0.as_str(), saved.text.clone()),
        };
        compile::compile(CompileRequest {
            identity: CompileIdentity {
                document: saved.id.clone(),
                draft_revision: revision.into(),
                inputs_revision: compile::INPUTS.into(),
                target: "$document".into(),
                channel: None,
            },
            text,
        })
    };
    let base = snapshot(base)?;
    let draft = snapshot(draft)?;
    let pair = json!({"base":base,"draft":draft});
    if serde_json::to_vec(&pair)
        .map_err(|_| Error::Unavailable)?
        .len()
        > 8 * 1024 * 1024
    {
        return Err(Error::InvalidRequest);
    }
    Ok(pair)
}

// The file watcher briefly holds this same lock to sample HEAD. Wait only
// before authorization and snapshot checks. Never replay an operation.
pub(super) async fn acquire(root: File) -> std::result::Result<File, Error> {
    for delay in [10, 20, 40, 80] {
        match root.try_lock() {
            Ok(()) => return Ok(root),
            Err(std::fs::TryLockError::WouldBlock) => {
                tokio::time::sleep(std::time::Duration::from_millis(delay)).await;
            }
            Err(_) => return Err(Error::Unavailable),
        }
    }
    root.try_lock().map_err(|_| Error::Unavailable)?;
    Ok(root)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn preview_waits_for_brief_contention_but_fails_when_busy() {
        let path = std::env::temp_dir().join(uuid::Uuid::new_v4().to_string());
        std::fs::create_dir(&path).unwrap();
        let open = || File::open(&path).unwrap();
        let watcher = open();
        let first = open();
        let second = open();
        std::fs::remove_dir(&path).unwrap();
        watcher.try_lock().unwrap();
        let (result, ()) = tokio::join!(acquire(first), async {
            tokio::task::yield_now().await;
            drop(watcher);
        });
        let _guard = result.unwrap();
        assert!(matches!(acquire(second).await, Err(Error::Unavailable)));
    }

    #[test]
    fn saved_review_cannot_select_a_revision() {
        assert!(serde_json::from_value::<Review>(json!({"kind":"saved","target":"HEAD"})).is_err());
    }
}
