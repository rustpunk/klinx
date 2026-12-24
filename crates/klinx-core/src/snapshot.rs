//! Validation for compiling self-contained pipeline revisions without a checkout.
use clinker_plan::config::{PipelineConfig, PipelineNode, SourceSchema};
use std::path::{Component, Path};

mod composition;
pub use composition::{
    CompositionBindings, composition_bindings, composition_inputs, direct_composition_paths,
};

fn relative(value: &str) -> bool {
    !value.is_empty()
        && !value.contains(['\0', '\\', ':'])
        && Path::new(value)
            .components()
            .all(|part| matches!(part, Component::CurDir | Component::Normal(_)))
}

fn inline_schema(schema: &SourceSchema) -> bool {
    match schema {
        SourceSchema::Columns(_)
        | SourceSchema::MultiRecord { .. }
        | SourceSchema::Generated(_) => true,
        SourceSchema::File(_) => false,
    }
}

fn independent_node(node: &PipelineNode) -> bool {
    match node {
        PipelineNode::Source { config, .. } => {
            let source = &config.source;
            config.resource.is_none()
                && inline_schema(&config.schema)
                && source.transport.is_file()
                && source.glob.is_none()
                && source.regex.is_none()
                && source.exclude.is_none()
                && source.modified_after.is_none()
                && source.modified_before.is_none()
                && source.min_size.is_none()
                && source.max_size.is_none()
                && source.files.is_none()
                && match (&source.path, &source.paths) {
                    (Some(path), None) => relative(path),
                    (None, Some(paths)) => !paths.is_empty() && paths.iter().all(|p| relative(p)),
                    _ => false,
                }
        }
        PipelineNode::Sink { config, .. } => {
            relative(&config.sink.path) && config.sink.schema.as_ref().is_none_or(inline_schema)
        }
        PipelineNode::Composition { .. } => false,
        PipelineNode::Transform { .. }
        | PipelineNode::Aggregate { .. }
        | PipelineNode::Route { .. }
        | PipelineNode::Merge { .. }
        | PipelineNode::Combine { .. }
        | PipelineNode::Reshape { .. }
        | PipelineNode::Cull { .. }
        | PipelineNode::Envelope { .. } => true,
    }
}

// The unified schema parser ignores the former format_schema key.
// Reject it structurally so that a legacy configuration cannot appear to
// compile under a different schema. Use Clinker's budgeted YAML reader.
fn current_schema_syntax(text: &str) -> bool {
    #[derive(serde::Deserialize)]
    struct Document {
        nodes: Vec<Node>,
    }
    #[derive(serde::Deserialize)]
    struct Node {
        #[serde(default)]
        config: Option<std::collections::HashMap<String, serde::de::IgnoredAny>>,
    }
    clinker_plan::yaml::from_str::<Document>(text).is_ok_and(|document| {
        document.nodes.iter().all(|node| {
            node.config
                .as_ref()
                .is_none_or(|config| !config.contains_key("format_schema"))
        })
    })
}

/// Check the authored schema keys as well as the parsed pipeline. A legacy
/// format schema can be silently ignored by the unified schema parser.
pub fn independent(text: &str, config: &PipelineConfig) -> bool {
    independent_settings(text, config) && config.nodes.iter().all(|n| independent_node(&n.value))
}

fn independent_settings(text: &str, config: &PipelineConfig) -> bool {
    current_schema_syntax(text)
        && config.pipeline.rules_path.is_none()
        && config
            .pipeline
            .metrics
            .as_ref()
            .and_then(|m| m.spool_dir.as_deref())
            .is_none_or(relative)
        && config.error_handling.dlq.as_ref().is_none_or(|d| {
            d.path.as_deref().is_none_or(relative)
                && d.per_source
                    .values()
                    .all(|s| s.path.as_deref().is_none_or(relative))
        })
}
