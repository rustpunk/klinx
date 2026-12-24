use dioxus::prelude::*;

use crate::state::use_app_state;
use crate::sync::{EditSource, ScopedDraft};

struct Binding {
    tab: Option<crate::tab::TabId>,
    stage: String,
    generation: uuid::Uuid,
    initial_text: String,
    draft: ScopedDraft,
}

/// Writable node-scoped YAML editor.
///
/// The full YAML buffer remains authoritative. Edits splice this node block
/// back into `state.yaml_text`, mark the source as YAML, and let the normal
/// debounced parse path reconcile the model.
#[component]
pub fn ScopedYamlEditor(stage_id: String) -> Element {
    let state = use_app_state();
    let tabs = use_context::<crate::state::TabManagerState>();
    let tab = (tabs.active_tab_id)();
    // Keep the textarea and its scoped history for local keystrokes only.
    // A new stage, tab or externally edited buffer gets a new DOM identity.
    let binding = use_hook(|| std::rc::Rc::new(std::cell::RefCell::new(None::<Binding>)));
    let text = state.yaml_text.read();
    let mut active = binding.borrow_mut();
    if !active
        .as_ref()
        .is_some_and(|b| b.tab == tab && b.stage == stage_id && b.draft.matches(&text))
    {
        *active = ScopedDraft::open(&text, &stage_id).map(|draft| Binding {
            tab,
            stage: stage_id,
            generation: uuid::Uuid::new_v4(),
            initial_text: draft.block().1.replace("\r\n", "\n"),
            draft,
        });
    }
    let Some(selected) = active.as_ref() else {
        return rsx! {
            div { class: "klinx-inspector-yaml",
                div {
                    class: "klinx-section-header",
                    span { class: "klinx-diamond", "\u{25C6}" }
                    span { class: "klinx-section-title", "STAGE YAML" }
                    span { class: "klinx-section-rule" }
                }
                div { class: "klinx-inspector-empty",
                    "YAML range is not available for this selected node."
                }
            }
        };
    };

    let generation = selected.generation;
    let (start_line, block) = selected.draft.block();
    let line_count = scoped_line_count(block);
    let initial = selected.initial_text.clone();
    drop(active);
    drop(text);
    let section_title = "STAGE YAML";

    rsx! {
        div {
            class: "klinx-inspector-yaml",

            div {
                class: "klinx-section-header",
                span { class: "klinx-diamond", "\u{25C6}" }
                span { class: "klinx-section-title", "{section_title}" }
                span { class: "klinx-section-rule" }
            }

            div {
                class: "klinx-yaml-code-area klinx-inspector-yaml-area klinx-scoped-yaml-editor",

                div {
                    class: "klinx-yaml-gutter",
                    for i in 0..line_count {
                        {
                            let line_num = start_line + i;
                            rsx! {
                                div {
                                    key: "gutter-{i}",
                                    class: "klinx-yaml-line-num",
                                    "{line_num}"
                                }
                            }
                        }
                    }
                }

                for generation in [generation] {
                    {
                        let binding = binding.clone();
                        rsx! {
                            textarea {
                                key: "{generation}",
                                class: "klinx-scoped-yaml-textarea",
                                id: "scoped-{generation}",
                                onmounted: move |_| {
                                    let script = include_str!("scoped_history.js")
                                        .replace("__GENERATION__", &generation.to_string());
                                    document::eval(&script);
                                },
                                spellcheck: "false",
                                initial_value: "{initial}",
                                oninput: move |event: FormEvent| {
                                    if *tabs.active_tab_id.peek() != tab { return; }
                                    let current = state.yaml_text.peek();
                                    let mut pending = binding.borrow_mut();
                                    let Some(bound) = pending.as_mut() else { return; };
                                    if bound.generation != generation { return; }
                                    let Some(next) = bound.draft.replace(&current, &event.value()) else {
                                        return;
                                    };
                                    drop(current);
                                    drop(pending);
                                    let mut edit_source = state.edit_source;
                                    if *edit_source.peek() != EditSource::Yaml {
                                        edit_source.set(EditSource::Yaml);
                                    }
                                    let mut yaml = state.yaml_text;
                                    yaml.set(next);
                                },
                            }
                        }
                    }
                }
            }
        }
    }
}

fn scoped_line_count(text: &str) -> usize {
    text.lines().count().max(1)
}
