//! Changes tab — staged/unstaged file list + commit interface.

use dioxus::prelude::*;

use super::{branch_bar::Checkout, command};
use crate::components::toast::ToastState;
use crate::local_backend::branches::GitActivity;
use crate::state::TabManagerState;

/// Changes tab component.
#[component]
pub fn ChangesTab(#[props(!optional)] source: Option<Checkout>) -> Element {
    let tab_mgr = use_context::<TabManagerState>();
    let toast: Signal<Option<ToastState>> = use_context();
    let mut draft = tab_mgr.commit_draft;
    let root = tab_mgr.workspace.read().as_ref().map(|ws| ws.root.clone());
    let msg = draft
        .read()
        .as_ref()
        .filter(|(path, _)| Some(path) == root.as_ref())
        .map(|(_, msg)| msg.clone())
        .unwrap_or_default();
    let files = tab_mgr
        .git_state
        .read()
        .as_ref()
        .map(|status| status.files.clone())
        .unwrap_or_default();
    let has_changes = !files.is_empty();
    let checkout = source.and_then(Result::ok);
    let disabled = msg.trim().is_empty()
        || !has_changes
        || checkout.is_none()
        || (tab_mgr.git_pending)().is_some();
    let reviewed = files.clone();
    let submit = use_callback(move |push: bool| {
        let Some((root, source)) = checkout.clone() else {
            return;
        };
        let Some((path, message)) = draft.peek().clone() else {
            return;
        };
        if path != root || disabled {
            return;
        }
        let submitted = (path, message.clone());
        let files = reviewed.clone();
        command::run_with_result(
            tab_mgr,
            toast,
            root,
            GitActivity::Commit { push },
            move |selected| source.commit(selected, &files, message, push),
            move |result| {
                if draft.peek().as_ref() == Some(&submitted) {
                    draft.set(None);
                }
                let short = result.id.chars().take(8).collect::<String>();
                if result.push_failed {
                    Err(format!(
                        "Committed {short} locally. Push not confirmed. Check Git status and retry Push only."
                    ))
                } else if push {
                    Ok(format!("Committed and pushed {short}"))
                } else {
                    Ok(format!("Committed {short}"))
                }
            },
        );
    });
    rsx! {
        div { class: "klinx-changes-tab",
            // ── File list sidebar ───────────────────────────────────
            div { class: "klinx-changes-sidebar",
                if files.is_empty() {
                    div { class: "klinx-changes-sidebar__empty",
                        "No changes detected."
                    }
                }

                if has_changes {
                    div { class: "klinx-changes-sidebar__section",
                        div { class: "klinx-changes-sidebar__header",
                            "CHANGES"
                            span { class: "klinx-changes-sidebar__count", "{files.len()}" }
                        }

                        for file in files {
                            {
                                let path_str = file.path.display().to_string();
                                let letter = file.status.letter();
                                let status_modifier = file.status.css_modifier();

                                rsx! {
                                    div {
                                        class: "klinx-changes-file klinx-changes-file--{status_modifier}",
                                        span { class: "klinx-changes-file__status", "{letter}" }
                                        span { class: "klinx-changes-file__path", "{path_str}" }
                                    }
                                }
                            }
                        }
                    }
                }
            }

            // ── Commit area ─────────────────────────────────────────
            div { class: "klinx-changes-commit",
                div { class: "klinx-changes-commit__header", "COMMIT" }

                textarea {
                    class: "klinx-changes-commit__input",
                    placeholder: "Commit message...",
                    value: "{msg}",
                    oninput: move |e: FormEvent| if let Some(path)=&root {draft.set(Some((path.clone(),e.value())))},
                }

                small { "Stages all repository changes, including untracked files." }
                div { class: "klinx-changes-commit__actions",
                    button {
                        class: "klinx-changes-commit__btn klinx-changes-commit__btn--commit",
                        disabled,
                        onclick: move |_| submit.call(false),
                        "Commit"
                    }
                    button {
                        class: "klinx-changes-commit__btn klinx-changes-commit__btn--push",
                        disabled,
                        onclick: move |_| submit.call(true),
                        "Commit & Push"
                    }
                }
            }
        }
    }
}
