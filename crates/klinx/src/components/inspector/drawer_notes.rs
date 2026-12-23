use dioxus::prelude::*;

use crate::notes::{NoteEntry, parse_notes, stage_note_is_editable, with_note};
use crate::state::use_app_state;
use crate::sync::EditSource;

/// Notes drawer — editable stage-level note + field-level annotations.
///
/// Both the stage note and field annotations are edited in place (no
/// display/edit toggle). Edits write back through the sync engine:
/// mutate PipelineConfig._notes → EditSource::Inspector → serialize → YAML.
#[component]
pub fn DrawerNotes(stage_id: String) -> Element {
    let state = use_app_state();

    // Read current notes from the pipeline config
    let (stage_note_text, annotations, stage_editable) = {
        let pipeline_guard = (state.pipeline).read();
        let Some(config) = pipeline_guard.as_ref() else {
            return rsx! { DrawerNotesEmpty {} };
        };

        let notes_value = config.stage_notes(&stage_id);

        let notes = parse_notes(notes_value);
        let annotations: Vec<(String, String)> = {
            let mut v: Vec<_> = notes
                .field_annotations
                .iter()
                .map(|(k, v)| (k.clone(), v.clone()))
                .collect();
            v.sort_by(|a, b| a.0.cmp(&b.0));
            v
        };
        (
            notes.stage_note.clone(),
            annotations,
            stage_note_is_editable(notes_value),
        )
    };
    // pipeline_guard dropped here — safe to write in closures below

    let stage_id_for_save = stage_id.clone();

    // Write one edited note back to the pipeline config
    let save_note = move |entry: NoteEntry, text: String| {
        let mut pipeline_sig = state.pipeline;
        let mut edit_src = state.edit_source;

        if let Some(ref mut config) = *pipeline_sig.write() {
            let updated = with_note(config.stage_notes(&stage_id_for_save), &entry, text);
            config.set_stage_notes(&stage_id_for_save, updated);
        }
        edit_src.set(EditSource::Inspector);
    };

    rsx! {
        div {
            class: "klinx-drawer-content klinx-drawer-content--notes",

            // ── Stage note (read-only when not text) ─────────────────────
            div {
                class: "klinx-notes-section",

                div {
                    class: "klinx-notes-section-header",
                    span { class: "klinx-notes-section-label", "STAGE NOTE" }
                }

                {
                    let save = save_note.clone();
                    rsx! {
                        textarea {
                            class: "klinx-notes-textarea",
                            readonly: !stage_editable,
                            placeholder: if stage_editable {
                                "Add a note about this stage..."
                            } else {
                                "These notes cannot be edited here. Edit them in the YAML."
                            },
                            value: "{stage_note_text}",
                            oninput: move |e: FormEvent| save(NoteEntry::Stage, e.value()),
                        }
                    }
                }
            }

            // ── Field annotations (always editable inputs) ────────────────
            div {
                class: "klinx-notes-section",

                div {
                    class: "klinx-notes-section-header",
                    span { class: "klinx-notes-section-label", "FIELD ANNOTATIONS" }
                    {
                        let count = annotations.len();
                        let suffix = if count != 1 { "s" } else { "" };
                        rsx! {
                            span {
                                class: "klinx-notes-count",
                                "{count} annotation{suffix}"
                            }
                        }
                    }
                }

                for (key, text) in annotations.iter() {
                    {
                        let save = save_note.clone();
                        let key = key.clone();
                        rsx! {
                            div {
                                key: "annot-{key}",
                                class: "klinx-notes-annotation",

                                div {
                                    class: "klinx-notes-field-key",
                                    "\u{270E} {key}"
                                }

                                input {
                                    class: "klinx-notes-field-input",
                                    r#type: "text",
                                    value: "{text}",
                                    oninput: {
                                        let key = key.clone();
                                        move |e: FormEvent| save(NoteEntry::Field(key.clone()), e.value())
                                    },
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}

#[component]
fn DrawerNotesEmpty() -> Element {
    rsx! {
        div {
            class: "klinx-drawer-content klinx-drawer-content--notes",
            div {
                class: "klinx-drawer-placeholder",
                "No notes \u{2014} add _notes to the YAML to annotate this stage"
            }
        }
    }
}
