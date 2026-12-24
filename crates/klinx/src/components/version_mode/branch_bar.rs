//! Branch bar — shows current branch + Push/Pull/Fetch buttons.

use dioxus::prelude::*;

use super::command;
use crate::local_backend::branches::{BranchSource, GitActivity, RemoteAction};

use crate::components::toast::ToastState;
use crate::state::TabManagerState;

pub(crate) type Checkout = Result<(std::path::PathBuf, BranchSource), String>;

pub(crate) fn use_checkout(tab_mgr: TabManagerState) -> Option<Checkout> {
    let checkout = use_resource(move || {
        let root = tab_mgr.workspace.read().as_ref().map(|ws| ws.root.clone());
        let branch = tab_mgr
            .git_state
            .read()
            .as_ref()
            .map(|git| git.branch.clone());
        let busy = (tab_mgr.git_pending)().is_some();
        async move {
            if busy {
                return None;
            }
            let selected = root?;
            let path = selected.clone();
            let branch = branch?;
            let expected = branch.clone();
            let result =
                tokio::task::spawn_blocking(move || BranchSource::capture(&path, &expected))
                    .await
                    .unwrap_or_else(|_| Err("Could not read this checkout.".to_owned()));
            Some((selected, branch, result))
        }
    });
    let git = (tab_mgr.git_state)();
    let git = git.as_ref();

    let branch = git.map(|g| g.branch.as_str()).unwrap_or("unknown");
    let ready = checkout.read();
    let source = ready
        .as_ref()
        .and_then(Option::as_ref)
        .filter(|(path, expected, _)| {
            !checkout.pending()
                && expected == branch
                && tab_mgr
                    .workspace
                    .read()
                    .as_ref()
                    .is_some_and(|ws| &ws.root == path)
        });
    source.map(|(path, _, result)| result.clone().map(|source| (path.clone(), source)))
}

/// Branch bar component for Version Mode.
#[component]
pub fn BranchBar(#[props(!optional)] source: Option<Checkout>) -> Element {
    let tab_mgr = use_context::<TabManagerState>();
    let toast: Signal<Option<ToastState>> = use_context();
    let git = (tab_mgr.git_state)();
    let git = git.as_ref();

    let branch = git.map(|g| g.branch.as_str()).unwrap_or("unknown");
    let ahead = git.map(|g| g.ahead).unwrap_or(0);
    let behind = git.map(|g| g.behind).unwrap_or(0);

    let command_source = source.clone().and_then(Result::ok);
    let disabled = command_source.is_none() || (tab_mgr.git_pending)().is_some();
    let run = use_callback(move |action: RemoteAction| {
        let Some((root, source)) = command_source.clone() else {
            return;
        };
        command::run(
            tab_mgr,
            toast,
            root,
            GitActivity::Remote(action),
            move |path| source.remote(path, action),
        );
    });
    rsx! {
        div { class: "klinx-branch-bar",
            // Left: branch info
            div { class: "klinx-branch-bar__info",
                span { class: "klinx-branch-bar__icon", "⑂" }
                span { class: "klinx-branch-bar__name", "{branch}" }
                if ahead > 0 {
                    span { class: "klinx-branch-bar__ahead", "↑{ahead}" }
                }
                if behind > 0 {
                    span { class: "klinx-branch-bar__behind", "↓{behind}" }
                }
            }

            // Right: action buttons
            div { class: "klinx-branch-bar__actions",
                if let Some(Err(error)) = source {
                    span { "{error}" }
                    button { class: "klinx-branch-bar__btn", onclick: move |_| tab_mgr.refresh_git.call(()), "Refresh status" }
                }
                button {
                    class: "klinx-branch-bar__btn",
                    disabled,
                    onclick: move |_| run.call(RemoteAction::Push),
                    if ahead > 0 {
                        "Push ↑{ahead}"
                    } else {
                        "Push"
                    }
                }
                button {
                    class: "klinx-branch-bar__btn",
                    disabled,
                    onclick: move |_| run.call(RemoteAction::Pull),
                    if behind > 0 {
                        "Pull ↓{behind}"
                    } else {
                        "Pull"
                    }
                }
                button {
                    class: "klinx-branch-bar__btn klinx-branch-bar__btn--subtle",
                    disabled,
                    onclick: move |_| run.call(RemoteAction::Fetch),
                    "Fetch"
                }
            }
        }
    }
}
