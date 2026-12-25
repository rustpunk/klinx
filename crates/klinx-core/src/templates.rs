//! Shared pipeline and source schema starters and metadata removal.

/// Scaffold YAML for new schema files.
pub const NEW_SCHEMA_SCAFFOLD: &str = r#"_schema:
  name: new_schema
  format: csv
  description: ""

fields:
  - name: id
    type: int
    nullable: false
  - name: name
    type: string
"#;

/// A schema file as the engine reads it: a list of fields and nothing else.
pub const SCHEMA_STARTER: &str = "\
# The fields of a file, in order. Several pipelines can share this list.
- { name: id, type: string }
";

/// Stable template identifiers and complete YAML, including gallery metadata.
pub const BUNDLED_TEMPLATES: &[(&str, &str)] = &[
    (
        "csv_transform",
        include_str!("templates/csv_transform.yaml"),
    ),
    ("csv_join", include_str!("templates/csv_join.yaml")),
    ("csv_dedup", include_str!("templates/csv_dedup.yaml")),
    ("json_flatten", include_str!("templates/json_flatten.yaml")),
    ("xml_extract", include_str!("templates/xml_extract.yaml")),
    ("full_etl", include_str!("templates/full_etl.yaml")),
];

/// Strip the `_template` block from YAML, producing a valid pipeline YAML.
///
/// This is a text-level operation — it removes the `_template:` block
/// (from `_template:` to the next top-level key) without parsing/re-serializing
/// the entire YAML, preserving formatting and comments.
pub fn strip_template_block(yaml: &str) -> String {
    let mut result = String::with_capacity(yaml.len());
    let mut in_template_block = false;

    for line in yaml.split_inclusive('\n') {
        if line.starts_with("_template:") {
            in_template_block = true;
            continue;
        }
        if in_template_block {
            if line.trim().is_empty() || line.starts_with([' ', '\t']) {
                continue;
            }
            in_template_block = false;
        }
        result.push_str(line);
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preserve_template_body_bytes() {
        let yaml = "# team\r\n_template:\r\n  name: Sales\r\n\r\npipeline:\r\n  name: sales";
        assert_eq!(
            strip_template_block(yaml),
            "# team\r\npipeline:\r\n  name: sales"
        );
    }
}
