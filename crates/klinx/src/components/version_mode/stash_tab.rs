//! Saved stashes for the selected checkout.

use super::{branch_bar::Checkout, command};
use crate::components::toast::ToastState;
use crate::local_backend::branches::GitActivity;
use crate::state::TabManagerState;
use dioxus::prelude::*;
use klinx_api::{Stash, StashAction};

/// List the current stashes and confirm destructive removal.
#[component]
pub fn StashTab(#[props(!optional)] source: Option<Checkout>) -> Element {
    let tabs = use_context::<TabManagerState>();
    let toast: Signal<Option<ToastState>> = use_context();
    let mut confirming = use_signal(|| None::<(Checkout, Stash)>);
    let result = command::use_read(&source, &Some(()), |source, root, ()| source.stashes(root));
    let checkout = source.clone();
    let run = use_callback(move |(entry, action): (Stash, StashAction)| {
        let Some(Ok((root, source))) = checkout.clone() else {
            return;
        };
        confirming.set(None);
        command::run(
            tabs,
            toast,
            root,
            GitActivity::Stash(action),
            move |selected| source.stash(selected, entry, action),
        );
    });
    let confirmation = confirming();
    let entries = match result {
        None => {
            return rsx! {
                div { class: "klinx-stash-tab__empty", "Loading stashes…" }
            };
        }
        Some(Err(error)) => {
            return rsx! {
                div { class: "klinx-stash-tab__empty",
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
    rsx! {
        div { class: "klinx-stash-tab",
            if entries.is_empty() {
                div { class: "klinx-stash-tab__empty", "No stashes saved." }
            }
            for entry in entries {
                {
                    let idx = entry.index;
                    let msg = entry.message.clone();
                    let short = entry.id.chars().take(8).collect::<String>();
                    let apply = entry.clone();
                    let pop = entry.clone();
                    let drop_entry = entry.clone();
                    let selection = source.clone().map(|s| (s, entry));
                    let confirm = selection.is_some() && confirmation == selection;
                    rsx! {
                        div { class: "klinx-stash-card",
                            div { class: "klinx-stash-card__header",
                                span { class: "klinx-stash-card__title", "stash@{{{idx}}} · {short}" }
                                span { class: "klinx-stash-card__msg", "{msg}" }
                            }
                            div { class: "klinx-stash-card__actions",
                                if confirm {
                                    button {
                                        class: "klinx-stash-card__btn klinx-stash-card__btn--drop",
                                        onclick: move |_| run.call((drop_entry.clone(), StashAction::Drop)),
                                        "Confirm drop"
                                    }
                                    button {
                                        class: "klinx-stash-card__btn",
                                        onclick: move |_| confirming.set(None),
                                        "Cancel"
                                    }
                                } else {
                                    button {
                                        class: "klinx-stash-card__btn klinx-stash-card__btn--apply",
                                        onclick: move |_| run.call((apply.clone(), StashAction::Apply)),
                                        "Apply"
                                    }
                                    button {
                                        class: "klinx-stash-card__btn klinx-stash-card__btn--pop",
                                        onclick: move |_| run.call((pop.clone(), StashAction::Pop)),
                                        "Pop"
                                    }
                                    button {
                                        class: "klinx-stash-card__btn klinx-stash-card__btn--drop",
                                        onclick: move |_| confirming.set(selection.clone()),
                                        "Drop"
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
