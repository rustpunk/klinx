//! Read-only view of the unmerged index and current working text.

use super::{branch_bar::Checkout, command};
use crate::state::TabManagerState;
use dioxus::prelude::*;

/// Display unmerged files without staging resolutions.
#[component]
pub fn ConflictsTab(#[props(!optional)] source: Option<Checkout>) -> Element {
    let tabs = use_context::<TabManagerState>();
    let mut selected_file = use_signal(|| None::<(Checkout, klinx_api::WorkspacePath)>);
    let list = command::use_read(&source, &Some(()), |source, root, ()| {
        source.conflicts(root)
    });
    let selected = selected_file()
        .filter(|(checkout, path)| {
            Some(checkout) == source.as_ref()
                && matches!(&list,Some(Ok(entries)) if entries.iter().any(|entry|entry.path==*path))
        })
        .map(|(_, path)| path);
    let text = command::use_read(&source, &selected, |source, root, path| {
        source.conflict_text(root, path)
    });
    let conflict_list = match list {
        None => {
            return rsx! {
                div { class: "klinx-conflicts-tab__empty", "Loading conflicts…" }
            };
        }
        Some(Err(error)) => {
            return rsx! {
                div { class: "klinx-conflicts-tab__empty",
                    "{error}"
                    button {
                        class: "klinx-branch-bar__btn",
                        onclick: move |_| tabs.refresh_git.call(()),
                        "Refresh status"
                    }
                }
            };
        }
        Some(Ok(entries)) => entries,
    };
    let has_conflicts = !conflict_list.is_empty();
    let content = text
        .as_ref()
        .and_then(|r| r.as_deref().ok())
        .unwrap_or_default();
    rsx! {
        div { class: "klinx-conflicts-tab",
            if !has_conflicts {
                div { class: "klinx-conflicts-tab__empty",
                    span { class: "klinx-conflicts-tab__led klinx-conflicts-tab__led--ok" }
                    "No merge conflicts"
                }
            }

            if has_conflicts {
                // ── Conflict file list ───────────────────────────────
                div { class: "klinx-conflicts-sidebar",
                    div { class: "klinx-conflicts-sidebar__header",
                        "CONFLICTS"
                        span { class: "klinx-conflicts-sidebar__count", "{conflict_list.len()}" }
                    }

                    for entry in &conflict_list {
                        {
                            let path = entry.path.as_str();
                            let is_active = selected.as_ref() == Some(&entry.path);

                            let class = if is_active {
                                "klinx-conflicts-file klinx-conflicts-file--active"
                            } else {
                                "klinx-conflicts-file"
                            };
                            let selection = source.clone().map(|s| (s, entry.path.clone()));

                            rsx! {
                                div { class: "{class}", onclick: move |_| selected_file.set(selection.clone()),
                                    span { class: "klinx-conflicts-file__led klinx-conflicts-file__led--unresolved" }
                                    span { class: "klinx-conflicts-file__path", "{path}" }
                                    span { class: "klinx-conflicts-file__count", "{entry.conflict_count}" }
                                }
                            }
                        }
                    }

                }

                // ── Conflict content area ───────────────────────────
                div { class: "klinx-conflicts-content",
                    if selected.is_none() {
                        div { class: "klinx-conflicts-content__empty",
                            "Select a file to inspect its conflicts."
                        }
                    } else if let Some(Err(error)) = &text {
                        div { class: "klinx-conflicts-content__empty",
                            "{error}"
                            button {
                                class: "klinx-branch-bar__btn",
                                onclick: move |_| tabs.refresh_git.call(()),
                                "Refresh status"
                            }
                        }
                    } else if text.is_none() {
                        div { class: "klinx-conflicts-content__empty", "Loading file…" }
                    } else if content.is_empty() {
                        div { class: "klinx-conflicts-content__empty", "The unmerged file is empty." }
                    } else {
                        // Render conflict markers with highlighting
                        div { class: "klinx-conflicts-content__text",
                            for (i , line) in content.lines().enumerate() {
                                {
                                    let line_str = line.to_string();
                                    let class = if line.starts_with("<<<<<<<")
                                        || line.starts_with("=======")
                                        || line.starts_with(">>>>>>>")
                                    {
                                        "klinx-conflict-line klinx-conflict-line--marker"
                                    } else {
                                        "klinx-conflict-line"
                                    };

                                    rsx! {
                                        div { class: "{class}",
                                            span { class: "klinx-conflict-line__num", "{i + 1}" }
                                            span { class: "klinx-conflict-line__text", "{line_str}" }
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
}
