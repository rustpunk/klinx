//! Explicit desktop Git actions live for the window, including after a
//! dropdown closes or the user navigates away from Version mode.

use crate::components::toast::{ToastState, toast_error, toast_success};
use crate::local_backend::branches::GitActivity;
use crate::state::TabManagerState;
use dioxus::prelude::*;
use std::path::{Path, PathBuf};

pub(crate) fn run(
    tabs: TabManagerState,
    toast: Signal<Option<ToastState>>,
    root: PathBuf,
    activity: GitActivity,
    action: impl FnOnce(&Path) -> Result<String, String> + Send + 'static,
) {
    run_with_result(tabs, toast, root, activity, action, Ok);
}

/// The completion runs on the window task. Only window-owned signals may be
/// captured here because a command can outlive the originating view.
pub(crate) fn run_with_result<T: Send + 'static>(
    mut tabs: TabManagerState,
    mut toast: Signal<Option<ToastState>>,
    root: PathBuf,
    activity: GitActivity,
    action: impl FnOnce(&Path) -> Result<T, String> + Send + 'static,
    complete: impl FnOnce(T) -> Result<String, String> + 'static,
) {
    if tabs.git_pending.peek().is_some()
        || tabs
            .workspace
            .peek()
            .as_ref()
            .is_none_or(|ws| ws.root != root)
    {
        return;
    }
    tabs.git_pending.set(Some(activity));
    dioxus::dioxus_core::Runtime::current().spawn(tabs.git_pending.origin_scope(), async move {
        let selected = root.clone();
        let result = tokio::task::spawn_blocking(move || action(&selected)).await;
        let outcome = result
            .unwrap_or_else(|_| Err("Check Git status before retrying.".into()))
            .and_then(complete);
        tabs.git_pending.set(None);
        if tabs
            .workspace
            .peek()
            .as_ref()
            .is_none_or(|ws| ws.root != root)
        {
            return;
        }
        match outcome {
            Ok(message) => toast_success(&mut toast, message),
            Err(error) => toast_error(&mut toast, error),
        }
    });
}

/// Read-only results belong to a checkout and a specific selection. A
/// canceled blocking worker may still finish after navigation.
pub(crate) fn use_read<K, T>(
    checkout: &Option<super::branch_bar::Checkout>,
    selection: &Option<K>,
    read: fn(&crate::local_backend::branches::BranchSource, &Path, K) -> Result<T, String>,
) -> Option<Result<T, String>>
where
    K: Clone + PartialEq + Send + 'static,
    T: Clone + Send + 'static,
{
    let tabs = use_context::<TabManagerState>();
    let request = checkout
        .as_ref()
        .and_then(|r| r.as_ref().ok())
        .cloned()
        .zip(selection.clone());
    let result = use_resource(use_reactive((&request,), move |(request,)| {
        // A working file can change without changing HEAD or status kind.
        let _status = tabs.git_state.read();
        async move {
            let key = request?;
            let ((root, source), item) = key.clone();
            let output = tokio::task::spawn_blocking(move || read(&source, &root, item))
                .await
                .unwrap_or_else(|_| Err("Git read failed. Refresh status to retry.".into()));
            Some((key, output))
        }
    }));
    if let Some(Err(error)) = checkout {
        return Some(Err(error.clone()));
    }
    let ready = result.read();
    let (key, output) = ready.as_ref()?.as_ref()?;
    (!result.pending() && Some(key) == request.as_ref()).then(|| output.clone())
}
