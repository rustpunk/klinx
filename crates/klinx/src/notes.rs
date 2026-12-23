/// Helpers for reading and writing `_notes` metadata in `PipelineConfig`.
///
/// Notes are stored as `serde_json::Value` in the `_notes` field of each
/// config struct. This module provides typed accessors.
///
/// YAML format:
/// ```yaml
/// _notes:
///   stage: |
///     Freeform markdown note about this stage.
///   fields:
///     expr: "Annotation on the expr field."
///     path: "Annotation on the path field."
/// ```
use serde_json::{Map, Value};
use std::collections::HashMap;

/// Parsed notes for a single stage.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct StageNotes {
    /// Freeform markdown note about the stage.
    pub stage_note: String,
    /// Per-field annotations keyed by field path.
    pub field_annotations: HashMap<String, String>,
}

/// Extract `StageNotes` from a `_notes` JSON value.
pub fn parse_notes(notes: Option<&Value>) -> StageNotes {
    let Some(Value::Object(map)) = notes else {
        return StageNotes::default();
    };

    let stage_note = map
        .get("stage")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();

    let field_annotations = map
        .get("fields")
        .and_then(|v| v.as_object())
        .map(|fields| {
            fields
                .iter()
                .filter_map(|(k, v)| v.as_str().map(|s| (k.clone(), s.to_string())))
                .collect()
        })
        .unwrap_or_default();

    StageNotes {
        stage_note,
        field_annotations,
    }
}

/// One text that the notes panel can edit.
#[derive(Clone, Debug, PartialEq)]
pub enum NoteEntry {
    Stage,
    Field(String),
}

/// Whether the panel can edit the stage note. `_notes` is free-form metadata
/// that other tools may also write; text typed here must not replace a value
/// the panel cannot show.
pub fn stage_note_is_editable(notes: Option<&Value>) -> bool {
    match notes {
        None | Some(Value::Null) => true,
        Some(Value::Object(map)) => matches!(
            map.get("stage"),
            None | Some(Value::Null) | Some(Value::String(_))
        ),
        Some(_) => false,
    }
}

/// Set one note and keep everything else in `_notes` as it is. Clearing the
/// stage note removes it, and notes with nothing left are `None`.
pub fn with_note(notes: Option<&Value>, entry: &NoteEntry, text: String) -> Option<Value> {
    let mut map = match notes {
        None | Some(Value::Null) => Map::new(),
        Some(Value::Object(map)) => map.clone(),
        Some(other) => return Some(other.clone()),
    };
    match entry {
        NoteEntry::Stage if !stage_note_is_editable(notes) => {}
        NoteEntry::Stage if text.is_empty() => {
            map.remove("stage");
        }
        NoteEntry::Stage => {
            map.insert("stage".to_string(), Value::String(text));
        }
        NoteEntry::Field(field) => {
            if let Some(Value::String(note)) = map
                .get_mut("fields")
                .and_then(|fields| fields.get_mut(field.as_str()))
            {
                *note = text;
            }
        }
    }
    (!map.is_empty()).then_some(Value::Object(map))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// The panel shows only the stage note and text annotations. Everything
    /// else in `_notes` must come through an edit unchanged.
    #[test]
    fn editing_one_note_keeps_all_other_metadata() {
        let notes = json!({
            "stage": "old",
            "owner": "bob",
            "position": { "x": 1 },
            "fields": { "id": "key", "count": 5, "deep": { "why": "because" } }
        });
        let edit = |entry, text: &str| with_note(Some(&notes), &entry, text.to_string()).unwrap();

        let mut want = notes.clone();
        want["stage"] = json!("new");
        assert_eq!(edit(NoteEntry::Stage, "new"), want);

        let mut want = notes.clone();
        want["fields"]["id"] = json!("new");
        assert_eq!(edit(NoteEntry::Field("id".into()), "new"), want);

        let mut want = notes.clone();
        want.as_object_mut().unwrap().remove("stage");
        assert_eq!(edit(NoteEntry::Stage, ""), want);

        assert_eq!(edit(NoteEntry::Field("count".into()), "new"), notes);
    }

    #[test]
    fn a_note_the_panel_cannot_show_is_never_replaced() {
        for notes in [
            json!("by hand"),
            json!(["a", "b"]),
            json!({ "stage": { "x": 1 } }),
        ] {
            assert!(!stage_note_is_editable(Some(&notes)));
            assert_eq!(
                with_note(Some(&notes), &NoteEntry::Stage, "new".to_string()),
                Some(notes)
            );
        }
    }

    #[test]
    fn a_first_note_starts_the_notes_and_clearing_it_ends_them() {
        for empty in [None, Some(Value::Null)] {
            assert!(stage_note_is_editable(empty.as_ref()));
            let notes = with_note(empty.as_ref(), &NoteEntry::Stage, "a".to_string());
            assert_eq!(notes, Some(json!({ "stage": "a" })));
            assert_eq!(
                with_note(notes.as_ref(), &NoteEntry::Stage, String::new()),
                None
            );
        }
    }
}
