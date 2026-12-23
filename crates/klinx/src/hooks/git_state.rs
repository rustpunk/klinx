//! Keep one desktop repository status subscription per selected workspace.

use std::time::Duration;

use crate::{local_backend::LocalBackend, workspace::Workspace};
use dioxus::prelude::*;
use klinx_api::{EventRequest, FileChange, WorkspaceBackend};

fn affects_status(change: &FileChange) -> bool {
    match change {
        FileChange::Rescan => true,
        FileChange::Changed { path } | FileChange::Removed { path } => {
            let relative = path.as_str();
            let temporary = relative
                .strip_prefix(".klinx-")
                .and_then(|name| name.strip_suffix(".tmp"))
                .is_some_and(|id| uuid::Uuid::parse_str(id).is_ok());
            relative != ".kiln-state.json" && !temporary
        }
    }
}

/// Only the UI task publishes results. The resource cancels the old task on
/// workspace changes, including while its blocking worker is reading Git.
pub fn use_git_state(
    workspace: Signal<Option<Workspace>>,
    mut git_state: Signal<Option<klinx_git::RepoStatus>>,
    git_pending: Signal<Option<crate::local_backend::branches::GitActivity>>,
) -> Callback<()> {
    use_effect(move || {
        let _ = workspace.read();
        git_state.set(None);
    });
    let mut monitor = use_resource(move || {
        // Restart from a fresh snapshot after a checkout, even if it produced
        // no filesystem notifications or the command failed.
        let pending = git_pending();
        let selected = workspace.read().as_ref().map(|ws| ws.root.clone());
        async move {
            if pending.is_some() {
                return;
            }
            let Some(root) = selected else { return };
            let current = || workspace.peek().as_ref().is_some_and(|ws| ws.root == root);
            let path = root.clone();
            let Ok(Ok(mut backend)) =
                tokio::task::spawn_blocking(move || LocalBackend::open_monitor(&path)).await
            else {
                return;
            };
            let mut after = None;
            loop {
                let Ok((next, cursor, update)) = tokio::task::spawn_blocking(move || {
                    let initial = after.is_none();
                    let batch = backend.events(&EventRequest {
                        workspace: backend.workspace_id().clone(),
                        after,
                    });
                    // Discovery still works on volumes without filesystem notifications.
                    let refresh = initial
                        || batch
                            .as_ref()
                            .is_ok_and(|b| b.changes.iter().any(affects_status));
                    let status = refresh.then(|| backend.desktop_status());
                    (backend, batch.ok().map(|b| b.cursor), status)
                })
                .await
                else {
                    return;
                };
                if git_pending.peek().is_some() || !current() {
                    return;
                }
                if let Some(status) = update {
                    git_state.set(status);
                }
                let Some(cursor) = cursor else { return };
                backend = next;
                after = Some(cursor);
                backend.notified().await;
                tokio::time::sleep(Duration::from_millis(500)).await;
            }
        }
    });
    use_callback(move |_| monitor.restart())
}
