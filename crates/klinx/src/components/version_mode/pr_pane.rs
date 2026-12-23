//! PR creation pane — create pull requests from Version Mode.

use dioxus::prelude::*;

use klinx_git::ProviderKind;

use super::command;
use crate::components::toast::ToastState;
use crate::local_backend::branches::{BranchSource, GitActivity};
use crate::state::TabManagerState;

/// PR creation pane component.
#[component]
pub fn PrPane(
    source: (std::path::PathBuf, BranchSource),
    current: bool,
    on_close: EventHandler<()>,
) -> Element {
    let tab_mgr = use_context::<TabManagerState>();
    let toast: Signal<Option<ToastState>> = use_context();
    let (root, source) = source;
    let source_branch = source.branch_name().to_owned();
    let mut title = use_signal(|| humanize_branch(&source_branch));
    let mut body = use_signal(String::new);
    let mut draft = use_signal(|| false);
    let mut target = use_signal(|| None::<String>);
    let mut created_url = use_signal(|| None::<String>);

    // Pin the checkout reviewed when the pane opened. Status refreshes
    // cannot retarget a draft or silently replace its suggested defaults.
    let discovery = use_resource({
        let root = root.clone();
        move || {
            let root = root.clone();
            let source = source.clone();
            async move {
                tokio::task::spawn_blocking(move || source.pull_request_source(&root))
                    .await
                    .unwrap_or_else(|_| Err("Could not inspect the remote.".into()))
            }
        }
    });
    let result = discovery.read();
    let context = result.as_ref().and_then(|r| r.as_ref().ok()).cloned();
    let provider = context
        .as_ref()
        .map(|info| info.provider)
        .unwrap_or(ProviderKind::Unknown);
    let target_branch = target().unwrap_or_else(|| {
        context
            .as_ref()
            .map(|info| info.target.clone())
            .unwrap_or_default()
    });
    let disabled = !current
        || provider != ProviderKind::GitHub
        || title().trim().is_empty()
        || target_branch.trim().is_empty()
        || target_branch == source_branch
        || tab_mgr.git_pending.read().is_some();
    let created = created_url();

    // Show success screen if PR was created
    if let Some(ref url) = created {
        return rsx! {
            div { class: "klinx-pr-success",
                div { class: "klinx-pr-success__icon", "✓" }
                div { class: "klinx-pr-success__title", "PULL REQUEST CREATED" }
                div { class: "klinx-pr-success__meta",
                    "{provider.label()} · {source_branch} → {target_branch}"
                }
                a { class: "klinx-pr-success__url", href: "{url}", "{url}" }
                button {
                    class: "klinx-pr-success__close",
                    onclick: move |_| on_close.call(()),
                    "Done"
                }
            }
        };
    }

    rsx! {
        div { class: "klinx-pr-pane",
            div { class: "klinx-pr-pane__header",
                span { class: "klinx-pr-pane__title", "CREATE PULL REQUEST" }
                button {
                    class: "klinx-pr-pane__close",
                    onclick: move |_| on_close.call(()),
                    "×"
                }
            }

            // Provider indicator
            div { class: "klinx-pr-pane__provider",
                span { class: "klinx-pr-pane__provider-label",
                    if let Some(Err(error)) = result.as_ref() {
                        "{error}"
                    } else if context.is_none() {
                        "Checking remote…"
                    } else if !current && tab_mgr.git_pending.read().is_none() {
                        "Checkout changed or refreshing. Reopen if it changed."
                    } else if provider != ProviderKind::GitHub {
                        "A GitHub origin is required to create a pull request."
                    } else {
                        "Platform: {provider.label()}"
                    }
                }
            }

            // Source → Target
            div { class: "klinx-pr-pane__branches",
                div { class: "klinx-pr-pane__branch",
                    span { class: "klinx-pr-pane__branch-icon", "⑂" }
                    span { class: "klinx-pr-pane__branch-name", "{source_branch}" }
                }
                span { class: "klinx-pr-pane__arrow", "→" }
                div { class: "klinx-pr-pane__branch",
                    input {
                        class: "klinx-pr-pane__branch-input",
                        r#type: "text",
                        value: "{target_branch}",
                        oninput: move |e: FormEvent| target.set(Some(e.value())),
                    }
                }
            }

            // Title
            div { class: "klinx-pr-pane__field",
                label { class: "klinx-pr-pane__label", "TITLE" }
                input {
                    class: "klinx-pr-pane__input",
                    r#type: "text",
                    value: "{title}",
                    oninput: move |e: FormEvent| title.set(e.value()),
                }
            }

            // Description
            div { class: "klinx-pr-pane__field",
                label { class: "klinx-pr-pane__label", "DESCRIPTION" }
                textarea {
                    class: "klinx-pr-pane__textarea",
                    placeholder: "Describe your changes...",
                    value: "{body}",
                    oninput: move |e: FormEvent| body.set(e.value()),
                }
            }

            // Options
            div { class: "klinx-pr-pane__options",
                label { class: "klinx-pr-pane__checkbox",
                    input {
                        r#type: "checkbox",
                        checked: (draft)(),
                        onchange: move |e: FormEvent| draft.set(e.value() == "true"),
                    }
                    "Draft PR"
                }
            }

            // Actions
            div { class: "klinx-pr-pane__actions",
                button {
                    class: "klinx-pr-pane__create-btn",
                    disabled,
                    onclick: move |_| {
                        if disabled {
                            return;
                        }
                        let Some(review) = context.clone() else { return }; // The command belongs to the window. A closed form
                        let params = klinx_git::PrParams {
                            source_branch: source_branch.clone(),
                            target_branch: target_branch.clone(),
                            title: title(),
                            body: body(),
                            draft: draft(),
                        };
                        let (send, receive) = tokio::sync::oneshot::channel();
                        command::run_with_result(
                            tab_mgr,
                            toast,
                            root.clone(),
                            GitActivity::PullRequest,
                            move |selected| review.submit(selected, params),
                            move |pr| {
                                let _ = send.send(pr.url);
                                Ok(format!("PR #{} created", pr.number))
                            },
                        );
                        spawn(async move {
                            if let Ok(url) = receive.await {
                                created_url.set(Some(url));
                            }
                        });
                    },
                    if (draft)() {
                        "Create Draft PR"
                    } else {
                        "Create Pull Request"
                    }
                }
                button {
                    class: "klinx-pr-pane__cancel-btn",
                    onclick: move |_| on_close.call(()),
                    "Cancel"
                }
            }
        }
    }
}

/// Convert a branch name to a human-readable PR title.
fn humanize_branch(branch: &str) -> String {
    // Strip common prefixes
    let name = branch
        .strip_prefix("feat/")
        .or_else(|| branch.strip_prefix("fix/"))
        .or_else(|| branch.strip_prefix("chore/"))
        .or_else(|| branch.strip_prefix("refactor/"))
        .unwrap_or(branch);

    // Replace separators with spaces, capitalize first letter
    let words: String = name.replace(['-', '_'], " ");

    let mut chars = words.chars();
    match chars.next() {
        Some(c) => c.to_uppercase().to_string() + chars.as_str(),
        None => String::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_humanize_branch() {
        assert_eq!(humanize_branch("feat/normalize-stage"), "Normalize stage");
        assert_eq!(humanize_branch("fix/csv-quoting"), "Csv quoting");
        assert_eq!(humanize_branch("main"), "Main");
        assert_eq!(humanize_branch("chore/update_deps"), "Update deps");
    }
}
