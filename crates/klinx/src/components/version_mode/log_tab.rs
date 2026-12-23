//! Log tab — scrollable commit history.

use dioxus::prelude::*;

use super::{branch_bar::Checkout, command};

use crate::state::TabManagerState;

/// Log tab component.
#[component]
pub fn LogTab(#[props(!optional)] source: Option<Checkout>) -> Element {
    let tabs = use_context::<TabManagerState>();
    let commit_list = match command::use_read(&source, &Some(()), |source, root, ()| {
        source.history(root)
    }) {
        Some(Ok(entries)) => entries,
        Some(Err(error)) => {
            return rsx! {div { class:"klinx-log-tab__empty", "{error}"
                button { class:"klinx-branch-bar__btn", onclick:move |_|tabs.refresh_git.call(()),"Refresh status" }
            }};
        }
        None => return rsx! {div { class:"klinx-log-tab__empty", "Loading history…" }},
    };

    rsx! {
        div { class: "klinx-log-tab",
            if commit_list.is_empty() {
                div { class: "klinx-log-tab__empty",
                    "No commits found."
                }
            }

            for commit in commit_list {
                {
                    let short_hash = if commit.id.len() > 7 {
                        commit.id[..7].to_string()
                    } else {
                        commit.id.clone()
                    };
                    let subject = commit.subject.clone();
                    let author = commit.author.clone();
                    let time = relative_time(commit.timestamp);

                    rsx! {
                        div { class: "klinx-log-entry",
                            div { class: "klinx-log-entry__graph",
                                span { class: "klinx-log-entry__dot", "●" }
                                div { class: "klinx-log-entry__line" }
                            }
                            div { class: "klinx-log-entry__info",
                                div { class: "klinx-log-entry__header",
                                    span { class: "klinx-log-entry__hash", "{short_hash}" }
                                    span { class: "klinx-log-entry__subject", "{subject}" }
                                }
                                div { class: "klinx-log-entry__meta",
                                    span { class: "klinx-log-entry__author", "{author}" }
                                    span { class: "klinx-log-entry__time", " · {time}" }
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}

/// Convert unix timestamp to relative time string.
fn relative_time(timestamp: i64) -> String {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs() as i64;

    let diff = now - timestamp;

    if diff < 60 {
        "just now".to_string()
    } else if diff < 3600 {
        let mins = diff / 60;
        format!("{mins}m ago")
    } else if diff < 86400 {
        let hours = diff / 3600;
        format!("{hours}h ago")
    } else if diff < 604800 {
        let days = diff / 86400;
        if days == 1 {
            "yesterday".to_string()
        } else {
            format!("{days} days ago")
        }
    } else {
        let weeks = diff / 604800;
        format!("{weeks}w ago")
    }
}
