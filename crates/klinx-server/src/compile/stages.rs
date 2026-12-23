//! The worker sees only YAML. The parent owns paths and validators.
use super::{Job, launch};
use clinker_core_types::span::FileId;
use clinker_plan::config::composition::CompositionFile;
use klinx_core::{stage_search, sync};
use serde::{Deserialize, Serialize};
use std::io;

#[derive(Serialize, Deserialize)]
pub(crate) struct Hit {
    pub file: usize,
    pub stage: String,
    pub stage_type: String,
    pub detail: String,
}

#[derive(Default, Serialize, Deserialize)]
pub(crate) struct Results {
    pub hits: Vec<Hit>,
    pub truncated: bool,
}

pub(crate) fn search(query: String, sources: Vec<String>) -> io::Result<Results> {
    let bytes = launch(&Job::Stages { query, sources })?;
    Ok(serde_json::from_slice(&bytes)?)
}

fn search_document(text: &str, query: &str) -> Option<Vec<stage_search::StageMatch>> {
    if sync::is_composition_yaml(text) {
        // Use the same in-memory origin as standalone compilation. Never
        // resolve a caller or follow a nested use path during search.
        let file = FileId::new(std::num::NonZeroU32::MIN);
        let composition = CompositionFile::parse(text, file, std::path::PathBuf::new()).ok()?;
        return stage_search::composition_matches(&composition, query);
    }
    let config = sync::parse_yaml(text).ok()?;
    Some(stage_search::matches(&config, query))
}

pub(super) fn scan(query: &str, sources: &[String]) -> Results {
    let mut result = Results::default();
    for (file, text) in sources.iter().enumerate() {
        // Clinker interpolates the raw YAML, including comments.
        if text.contains('\0') || text.contains("${") {
            result.truncated = true;
            continue;
        }
        let Some(items) = search_document(text, query) else {
            result.truncated = true;
            continue;
        };
        for item in items {
            if result.hits.len() == 100 {
                result.truncated = true;
                return result;
            }
            if item.stage.len() > 512
                || item.detail.len() > 2048
                || item.stage.trim().is_empty()
                || item.stage.chars().any(char::is_control)
            {
                result.truncated = true;
                continue;
            }
            result.hits.push(Hit {
                file,
                stage: item.stage,
                stage_type: item.stage_type,
                detail: item.detail,
            });
        }
    }
    result
}

#[derive(Default, Serialize, Deserialize)]
pub(crate) struct SchemaUses {
    pub pairs: Vec<(usize, usize)>,
    pub partial: bool,
}

pub(crate) fn find_schema_uses(
    targets: Vec<String>,
    sources: Vec<String>,
) -> io::Result<SchemaUses> {
    let bytes = launch(&Job::SchemaUses { targets, sources })?;
    Ok(serde_json::from_slice(&bytes)?)
}

// Match relative names in memory. Never open a path supplied by a pipeline.
pub(super) fn schema_uses(targets: &[String], sources: &[String]) -> SchemaUses {
    use clinker_plan::config::SourceSchema;
    use std::path::{Component, Path};
    let mut result = SchemaUses::default();
    for (file, text) in sources.iter().enumerate() {
        if text.contains('\0') || text.contains("${") {
            result.partial = true;
            continue;
        }
        if sync::is_composition_yaml(text) {
            continue;
        }
        let Ok(config) = sync::parse_yaml(text) else {
            result.partial = true;
            continue;
        };
        let mut matched = vec![false; targets.len()];
        for body in config.source_bodies() {
            let SourceSchema::File(name) = &body.schema else {
                continue;
            };
            let path = Path::new(name);
            if name.is_empty()
                || name.ends_with('/')
                || name.ends_with("/.")
                || path
                    .components()
                    .any(|part| !matches!(part, Component::Normal(_) | Component::CurDir))
            {
                result.partial = true;
                continue;
            }
            let relative = path.strip_prefix(".").unwrap_or(path);
            if let Some(index) = targets
                .iter()
                .position(|target| Path::new(target) == relative)
            {
                matched[index] = true;
            }
        }
        for (index, found) in matched.into_iter().enumerate() {
            if found {
                if result.pairs.len() == 100 {
                    result.partial = true;
                    return result;
                }
                result.pairs.push((index, file));
            }
        }
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    const EXAMPLE: &str = include_str!("../../../../examples/pipelines/customer_etl.yaml");

    const COMPOSITION: &str =
        include_str!("../../../../examples/pipelines/compositions/clean_names.comp.yaml");

    #[test]
    fn schema_references_are_typed_deduplicated_and_bounded() {
        let targets = vec!["data/x.schema.yaml".into()];
        let source = "pipeline: {name: example}\nnodes:\n  - type: source\n    name: a\n    config: {name: a, type: csv, path: data.csv, schema: ./data/x.schema.yaml}\n";
        let second = source
            .split_once("nodes:\n")
            .unwrap()
            .1
            .replace("name: a", "name: b");
        let repeated = format!("{source}{second}");
        let files = vec![
            COMPOSITION.into(),
            repeated.clone(),
            format!("# schema: data/x.schema.yaml\n{EXAMPLE}"),
        ];
        let result = schema_uses(&targets, &files);
        assert!(!result.partial);
        assert_eq!(result.pairs, [(0, 1)]);
        let invalid = vec![
            "nodes: [".into(),
            source.replace("./data", "../data"),
            source.replace("./data", "/data"),
            format!("# ${{EXAMPLE}}\n{source}"),
        ];
        let result = schema_uses(&targets, &invalid);
        assert!(result.partial);
        assert!(result.pairs.is_empty());
        let files = vec![repeated; 101];
        assert!(!schema_uses(&targets, &files[..100]).partial);
        let result = schema_uses(&targets, &files);
        assert_eq!(result.pairs.len(), 100);
        assert!(result.partial);
    }

    #[test]
    fn standalone_body_hits_keep_the_original_file_index() {
        let files = [EXAMPLE.into(), COMPOSITION.into()];
        let result = scan("transform:normalize expr:trim", &files);
        assert!(!result.truncated);
        assert_eq!(result.hits.len(), 1);
        let hit = &result.hits[0];
        assert_eq!(hit.file, 1);
        assert_eq!(hit.stage, "normalize_names");
        assert_eq!(hit.stage_type, "transform");
        assert_eq!(hit.detail, "clean_names");
    }

    #[test]
    fn unsafe_compositions_are_omitted_as_a_whole() {
        let body = COMPOSITION.split_once("nodes:").unwrap().1;
        for omitted in [
            "_compose: [".to_owned(),
            format!("# ${{VAR}}\n{COMPOSITION}"),
            format!("{COMPOSITION}\0"),
            format!("{COMPOSITION}{body}"),
            format!(
                "{COMPOSITION}  - type: composition\n    name: nested\n    input: names\n    use: ./other.comp.yaml\n    inputs: {{names: names}}\n"
            ),
        ] {
            let result = scan("stage:normalize", &[omitted, COMPOSITION.into()]);
            assert!(result.truncated);
            assert_eq!(result.hits.len(), 1);
            assert_eq!(result.hits[0].file, 1);
        }
    }

    #[test]
    fn omissions_do_not_shift_indices() {
        let files = [
            "pipeline: [".into(),
            format!("# ${{VAR}}\n{EXAMPLE}"),
            EXAMPLE.into(),
        ];
        let results = scan("transform:active_only", &files);
        assert!(results.truncated);
        assert_eq!(results.hits.len(), 1);
        let hit = &results.hits[0];
        assert_eq!(
            (hit.file, hit.stage.as_str(), hit.stage_type.as_str()),
            (2, "active_only", "transform")
        );
    }

    #[test]
    fn reports_omissions_only_if_there_are_more_hits() {
        let files = vec![EXAMPLE.to_string(); 101];
        let exact = scan("input:customers", &files[..100]);
        assert_eq!(exact.hits.len(), 100);
        assert!(!exact.truncated);
        let partial = scan("input:customers", &files);
        assert_eq!(partial.hits.len(), 100);
        assert!(partial.truncated);
    }
}
