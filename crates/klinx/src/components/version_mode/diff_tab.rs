//! Diff tab — unified diff viewer with YAML syntax tokens.

use dioxus::prelude::*;

use super::{branch_bar::Checkout, command};

use crate::state::TabManagerState;

/// Diff tab component.
#[component]
pub fn DiffTab(#[props(!optional)] source: Option<Checkout>) -> Element {
    let tab_mgr = use_context::<TabManagerState>();
    let mut selected_file = use_signal(|| None::<(Checkout, std::path::PathBuf)>);
    let git = (tab_mgr.git_state)();
    let files = git.as_ref().map(|s| s.files.as_slice()).unwrap_or_default();
    let selected = (selected_file)();
    let current_file = selected
        .filter(|(checkout, path)| {
            Some(checkout) == source.as_ref() && files.iter().any(|f| f.path == *path)
        })
        .map(|(_, path)| path);
    let result = command::use_read(&source, &current_file, |source, root, path| {
        source.diff(root, &path)
    });
    let diff_text = result
        .as_ref()
        .and_then(|r| r.as_deref().ok())
        .unwrap_or_default();

    rsx! {
        div { class: "klinx-diff-tab",
            // ── File list sidebar ───────────────────────────────────
            div { class: "klinx-diff-sidebar",
                for file in files {
                    {
                        let path_str = file.path.display().to_string();
                        let is_active = current_file.as_ref() == Some(&file.path);
                        let class = if is_active {
                            "klinx-diff-file klinx-diff-file--active"
                        } else {
                            "klinx-diff-file"
                        };
                        let selection = source.clone().map(|checkout|(checkout,file.path.clone()));

                        rsx! {
                            div {
                                class: "{class}",
                                onclick: move |_|selected_file.set(selection.clone()),
                                span { class: "klinx-diff-file__status", "{file.status.letter()}" }
                                span { class: "klinx-diff-file__path", "{path_str}" }
                            }
                        }
                    }
                }
            }

            // ── Diff content area ───────────────────────────────────
            div { class: "klinx-diff-content",
                if current_file.is_none() {
                    div { class: "klinx-diff-content__empty",
                        "Select a file to view its diff."
                    }
                } else if let Some(Err(error))=&result {
                    div { class: "klinx-diff-content__empty", "{error}"
                        button { class:"klinx-branch-bar__btn", onclick:move |_|tab_mgr.refresh_git.call(()),"Refresh status" }
                    }
                } else if result.is_none() {
                    div { class: "klinx-diff-content__empty", "Loading diff…" }
                } else if diff_text.is_empty() {
                    div { class: "klinx-diff-content__empty",
                        "No unstaged diff. Staged and untracked content is excluded."
                    }
                } else {
                    div { class: "klinx-diff-content__unified",
                        for (i, line) in diff_text.lines().enumerate() {
                            {
                                let line_str = line.to_string();
                                let class = if line.starts_with('+') && !line.starts_with("+++") {
                                    "klinx-diff-line klinx-diff-line--added"
                                } else if line.starts_with('-') && !line.starts_with("---") {
                                    "klinx-diff-line klinx-diff-line--removed"
                                } else if line.starts_with("@@") {
                                    "klinx-diff-line klinx-diff-line--hunk"
                                } else {
                                    "klinx-diff-line klinx-diff-line--context"
                                };

                                rsx! {
                                    div { class: "{class}",
                                        span { class: "klinx-diff-line__num", "{i + 1}" }
                                        span { class: "klinx-diff-line__text", "{line_str}" }
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}
