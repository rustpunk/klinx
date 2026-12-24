//! Status bar — 22px persistent bottom bar.
//!
//! Context-aware information display. Adapts content per active context:
//! - Pipeline: branch, file changes, cursor, encoding, language
//! - Git: branch, sync state, change counts (prominent)
//! - Docs: pipeline name, stage count
//! - Channels/Runs: minimal (workspace label)
//!
//! Branch segment clickable → opens branch switcher dropdown.
//! Changes segment clickable → switches to Git context.

use dioxus::prelude::*;

use crate::components::version_mode::command;
use crate::local_backend::branches::{BranchMenu, GitActivity};

use crate::components::activity_bar::switch_context;
use crate::components::toast::ToastState;
use crate::state::{KilnTheme, NavigationContext, TabManagerState, use_app_state};

/// Status bar component — anchored to viewport bottom.
#[component]
pub fn StatusBar() -> Element {
    let mut tab_mgr = use_context::<TabManagerState>();
    let state = use_app_state();
    let current_ctx = (state.active_context)();
    let git = (tab_mgr.git_state)();
    let mut show_branch_switcher = use_signal(|| false);
    let is_switcher_open = (show_branch_switcher)();
    let pending = (tab_mgr.git_pending)();
    use_effect(move || {
        let _ = tab_mgr.workspace.read();
        show_branch_switcher.set(false);
    });

    rsx! {
        div {
            class: "klinx-status-bar",

            // ── Context indicator ──────────────────────────────────────
            div {
                class: "klinx-status-segment klinx-status-segment--context",
                "klinx ●"
            }
            div { class: "klinx-status-divider" }
            div {
                class: "klinx-status-segment",
                match current_ctx {
                    NavigationContext::Pipeline => {
                        let mode = (state.pipeline_layout)();
                        format!("Pipeline · {}", mode.label())
                    },
                    other => other.label().to_string(),
                }
            }
            div { class: "klinx-status-divider" }

            // ── Git segments (shown in Pipeline + Git contexts) ──
            if matches!(current_ctx, NavigationContext::Pipeline | NavigationContext::Git) {
                if let Some(ref status) = git {
                    // Branch segment (clickable → branch switcher)
                    div {
                        class: "klinx-status-segment klinx-status-segment--branch klinx-status-segment--clickable",
                        onclick: move |_| {if tab_mgr.git_pending.peek().is_none() {show_branch_switcher.set(!is_switcher_open);}},
                        span { class: "klinx-status__branch-icon", "⑂" }
                        span { class: "klinx-status__branch-name",
                            {
                                if let Some(activity) = pending { activity.label().to_owned() } else if status.branch.chars().nth(20).is_some() {
                                    format!("{}…", status.branch.chars().take(19).collect::<String>())
                                } else {
                                    status.branch.clone()
                                }
                            }
                        }
                        if status.ahead > 0 {
                            span { class: "klinx-status__ahead", "↑{status.ahead}" }
                        }
                        if status.behind > 0 {
                            span { class: "klinx-status__behind", "↓{status.behind}" }
                        }
                    }

                    div { class: "klinx-status-divider" }

                    // Changes segment (clickable → Git context)
                    if status.has_changes() {
                        div {
                            class: "klinx-status-segment klinx-status-segment--changes klinx-status-segment--clickable",
                            onclick: move |_| {
                                switch_context(&state, &tab_mgr, NavigationContext::Git);
                            },
                            if status.added > 0 {
                                span { class: "klinx-status__added", "+{status.added}" }
                            }
                            if status.modified > 0 {
                                span { class: "klinx-status__modified", "~{status.modified}" }
                            }
                            if status.deleted > 0 {
                                span { class: "klinx-status__deleted", "−{status.deleted}" }
                            }
                            if status.untracked > 0 {
                                span { class: "klinx-status__untracked", "?{status.untracked}" }
                            }
                        }
                        div { class: "klinx-status-divider" }
                    }
                }
            }

            // ── Pipeline context: cursor, encoding, language ────────────
            if current_ctx == NavigationContext::Pipeline {
                div {
                    class: "klinx-status-segment klinx-status-segment--cursor",
                    "Ln 1, Col 1"
                }
                div { class: "klinx-status-divider" }
                div {
                    class: "klinx-status-segment klinx-status-segment--encoding",
                    "UTF-8"
                }
                div { class: "klinx-status-divider" }
                div {
                    class: "klinx-status-segment klinx-status-segment--lang",
                    "YAML"
                }
            }

            // ── Schematics layout: pipeline stage count ─────────────────
            if current_ctx == NavigationContext::Pipeline
                && (state.pipeline_layout)() == crate::state::PipelineLayoutMode::Schematics
            {
                if let Some(ref config) = (state.pipeline)() {
                    div {
                        class: "klinx-status-segment",
                        "{config.transform_node_count()} stages"
                    }
                }
            }

            // ── Spacer ─────────────────────────────────────────────────
            div { class: "klinx-status-spacer" }

            // ── Theme toggle ───────────────────────────────────────────
            {
                let current_theme = (tab_mgr.theme)();
                let theme_label = match current_theme {
                    KilnTheme::Oxide => "\u{25D1} OXIDE",  // ◑
                    KilnTheme::Enamel => "\u{25D0} ENAMEL", // ◐
                    KilnTheme::Arc => "\u{26A1} ARC",      // ⚡
                };
                rsx! {
                    button {
                        class: "klinx-status-segment klinx-status-segment--theme klinx-status-segment--clickable",
                        title: "Toggle theme (Ctrl+Shift+T)",
                        onclick: move |_| {
                            tab_mgr.theme.set(current_theme.toggle());
                        },
                        "{theme_label}"
                    }
                    div { class: "klinx-status-divider" }
                }
            }

            // ── Git engine indicator ────────────────────────────────────
            if git.is_some() {
                div {
                    class: "klinx-status-segment klinx-status-segment--engine",
                    "git"
                }
            }
        }

        // ── Branch switcher dropdown ────────────────────────────────────
        if is_switcher_open && pending.is_none() && git.is_some() {
            BranchSwitcher {
                on_close: move |_| show_branch_switcher.set(false),
            }
        }
    }
}

/// Branch switcher dropdown — opens above the status bar.
#[component]
fn BranchSwitcher(on_close: EventHandler<()>) -> Element {
    let tab_mgr = use_context::<TabManagerState>();
    let toast: Signal<Option<ToastState>> = use_context();
    let mut search = use_signal(String::new);
    let mut new_branch_input = use_signal(|| false);
    let mut new_branch_name = use_signal(String::new);
    let root = use_hook(move || tab_mgr.workspace.peek().as_ref().map(|ws| ws.root.clone()));
    let selected = root.clone();
    let result = use_resource(move || {
        let selected = selected.clone();
        async move {
            let path = selected.ok_or_else(|| "No workspace selected.".to_owned())?;
            tokio::task::spawn_blocking(move || BranchMenu::load(&path))
                .await
                .map_err(|_| "Branch discovery failed.".to_owned())?
        }
    });
    let loaded = result.read();
    let menu = loaded.as_ref().and_then(|m| m.as_ref().ok());
    let branch_list = menu.map_or(&[][..], |menu| menu.branches.as_slice());
    let source = menu.map(|menu| menu.source.clone());
    let change = use_callback(move |(name, create): (String, bool)| {
        let (Some(root), Some(source)) = (root.clone(), source.clone()) else {
            return;
        };
        command::run(
            tab_mgr,
            toast,
            root,
            GitActivity::Checkout,
            move |selected| {
                let success = if create {
                    format!("Created and switched to {name}")
                } else {
                    format!("Switched to {name}")
                };
                source.apply(selected, name, create)?;
                Ok(success)
            },
        );
        on_close.call(());
    });

    let query = (search)();
    let show_new = (new_branch_input)();

    let filtered: Vec<_> = branch_list
        .iter()
        .filter(|b| query.is_empty() || b.name.to_lowercase().contains(&query.to_lowercase()))
        .collect();

    rsx! {
        // Backdrop
        div {
            class: "klinx-branch-switcher-backdrop",
            onclick: move |_| on_close.call(()),
        }

        // Dropdown
        div {
            class: "klinx-branch-switcher",
            onclick: move |e: MouseEvent| e.stop_propagation(),

            // Search input
            input {
                class: "klinx-branch-switcher__search",
                r#type: "text",
                placeholder: "Search branches...",
                value: "{query}",
                autofocus: true,
                oninput: move |e: FormEvent| search.set(e.value()),
            }

            // Branch list
            div { class: "klinx-branch-switcher__list",
                if loaded.is_none() {
                    div { class: "klinx-branch-switcher__item", "Loading branches…" }
                } else if let Some(Err(message)) = loaded.as_ref() {
                    div { class: "klinx-branch-switcher__item", "{message}" }
                } else if filtered.is_empty() {
                    div { class: "klinx-branch-switcher__item", "No matching branches" }
                }
                for branch in filtered {
                    {
                        let name = branch.name.clone();
                        let is_current = branch.is_current;
                        let ahead = branch.ahead;
                        let behind = branch.behind;

                        rsx! {
                            div {
                                class: if is_current {
                                    "klinx-branch-switcher__item klinx-branch-switcher__item--current"
                                } else {
                                    "klinx-branch-switcher__item"
                                },
                                onclick: {
                                    let name = name.clone();
                                    move |_| {
                                        if !is_current {
                                            change.call((name.clone(),false));
                                        }
                                    }
                                },

                                if is_current {
                                    span { class: "klinx-branch-switcher__dot", "●" }
                                }
                                span { class: "klinx-branch-switcher__name", "{name}" }
                                if ahead > 0 {
                                    span { class: "klinx-status__ahead", "↑{ahead}" }
                                }
                                if behind > 0 {
                                    span { class: "klinx-status__behind", "↓{behind}" }
                                }
                            }
                        }
                    }
                }
            }

            // New branch section
            div { class: "klinx-branch-switcher__footer",
                if show_new {
                    div { class: "klinx-branch-switcher__new-row",
                        input {
                            class: "klinx-branch-switcher__new-input",
                            r#type: "text",
                            placeholder: "New branch name...",
                            value: "{new_branch_name}",
                            autofocus: true,
                            oninput: move |e: FormEvent| new_branch_name.set(e.value()),
                            onkeydown: move |e: KeyboardEvent| {
                                if e.key() == Key::Enter {
                                    let name = (new_branch_name)();
                                    if !name.is_empty() {
                                        change.call((name,true));
                                    }
                                }
                            },
                        }
                    }
                } else {
                    button {
                        class: "klinx-branch-switcher__new-btn",
                        disabled: menu.is_none(),
                        onclick: move |_| new_branch_input.set(true),
                        "+ New Branch"
                    }
                }
            }
        }
    }
}
