//! Version Mode — full-viewport git operations layout.
//!
//! Fifth layout preset: branch bar, tab bar, file list + content area.

use dioxus::prelude::*;

use crate::state::TabManagerState;

use super::branch_bar::BranchBar;
use super::changes_tab::ChangesTab;
use super::conflicts_tab::ConflictsTab;
use super::diff_tab::DiffTab;
use super::log_tab::LogTab;
use super::pr_pane::PrPane;
use super::stash_tab::StashTab;

/// Active sub-tab within Version Mode.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum VersionTab {
    #[default]
    Changes,
    Diff,
    Log,
    Stash,
    Conflicts,
}

impl VersionTab {
    fn label(self) -> &'static str {
        match self {
            Self::Changes => "Changes",
            Self::Diff => "Diff",
            Self::Log => "Log",
            Self::Stash => "Stash",
            Self::Conflicts => "Conflicts",
        }
    }
}

const VERSION_TABS: [VersionTab; 5] = [
    VersionTab::Changes,
    VersionTab::Diff,
    VersionTab::Log,
    VersionTab::Stash,
    VersionTab::Conflicts,
];

/// Version Mode root component.
#[component]
pub fn VersionMode() -> Element {
    let tab_mgr = use_context::<TabManagerState>();
    let mut active_tab = use_signal(|| VersionTab::Changes);
    let mut pr_source = use_signal(|| {
        None::<(
            std::path::PathBuf,
            crate::local_backend::branches::BranchSource,
        )>
    });
    use_effect(move || {
        let workspace = tab_mgr.workspace.read();
        if pr_source
            .peek()
            .as_ref()
            .is_some_and(|(root, _)| workspace.as_ref().is_none_or(|ws| &ws.root != root))
        {
            pr_source.set(None);
        }
    });
    let current_tab = (active_tab)();
    let selected = pr_source();
    let is_open = selected.is_some();

    let git = (tab_mgr.git_state)();

    let checkout = super::branch_bar::use_checkout(tab_mgr);
    let ready = checkout.clone().and_then(Result::ok);
    if git.is_none() {
        return rsx! {
            div { class: "klinx-version-mode klinx-version-mode--no-repo",
                div { class: "klinx-version-mode__empty",
                    "No git repository detected."
                    br {}
                    "Open a workspace with a .git directory to use Version Mode."
                }
            }
        };
    }

    rsx! {
        div {
            class: "klinx-version-mode",
            "inert": (tab_mgr.git_pending)().is_some().then_some(""),
            // ── 2px ok mode indicator ───────────────────────────────
            div { class: "klinx-version-mode__indicator" }

            // ── Branch bar ──────────────────────────────────────────
            div { class: "klinx-version-mode__branch-row",
                BranchBar { source: checkout.clone() }
                button {
                    class: "klinx-branch-bar__btn klinx-branch-bar__btn--pr",
                    disabled: ready.is_none() || is_open,
                    onclick: {
                        let ready = ready.clone();
                        move |_| pr_source.set(ready.clone())
                    },
                    "⊕ Create PR"
                }
            }

            if let Some(source) = selected {
                PrPane {
                    current: ready.as_ref() == Some(&source),
                    source,
                    on_close: move |_| pr_source.set(None),
                }
            } else {
                // ── Tab bar ─────────────────────────────────────────
                div { class: "klinx-version-tabs",
                    for tab in VERSION_TABS {
                        button {
                            class: if current_tab == tab { "klinx-version-tab klinx-version-tab--active" } else { "klinx-version-tab" },
                            onclick: move |_| active_tab.set(tab),
                            "{tab.label()}"
                        }
                    }
                }

                // ── Content area ────────────────────────────────────
                div { class: "klinx-version-content",
                    match current_tab {
                        VersionTab::Changes => rsx! {
                            ChangesTab { source: checkout.clone() }
                        },
                        VersionTab::Diff => rsx! {
                            DiffTab { source: checkout.clone() }
                        },
                        VersionTab::Log => rsx! {
                            LogTab { source: checkout.clone() }
                        },
                        VersionTab::Stash => rsx! {
                            StashTab { source: checkout.clone() }
                        },
                        VersionTab::Conflicts => rsx! {
                            ConflictsTab { source: checkout.clone() }
                        },
                    }
                }
            }
        }
    }
}
