//! Validation for compiling self-contained pipeline revisions without a checkout.
use clinker_plan::{
    config::{CxlFieldScope, PipelineConfig, PipelineNode, SourceSchema},
    resources::collect_direct_imports,
    yaml::Spanned,
};
use std::path::{Component, Path};

mod composition;
pub use composition::{
    CompositionBindings, SharedFile, SharedProblem, SharedSteps, composition_bindings,
    composition_inputs, direct_composition_paths, shared_steps,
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

/// Why the fields that a step keeps in another file cannot be used.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct SchemaProblem {
    pub stage: String,
    /// The file as the step names it.
    pub path: String,
    /// What is wrong with its content. Absent if the file was not given.
    pub detail: Option<String>,
}

/// Put schemas that steps keep in other files into the pipeline itself, as the
/// engine does when it loads one. `files` holds their text by the path that the
/// step names. Reads nothing from the disk.
///
/// # Errors
///
/// The first step whose file is missing from `files` or is not a schema. Steps
/// before it are already changed.
pub fn include_schemas(
    config: &mut PipelineConfig,
    files: &std::collections::BTreeMap<String, String>,
) -> Result<(), SchemaProblem> {
    for node in &mut config.nodes {
        let stage = node.value.name().to_owned();
        let schema = match &mut node.value {
            PipelineNode::Source { config, .. } => &mut config.schema,
            PipelineNode::Sink { config, .. } => match &mut config.sink.schema {
                Some(schema) => schema,
                None => continue,
            },
            _ => continue,
        };
        let SourceSchema::File(path) = schema else {
            continue;
        };
        let path = path.clone();
        let problem = |detail| SchemaProblem {
            stage: stage.clone(),
            path: path.clone(),
            detail,
        };
        let text = files.get(&path).ok_or_else(|| problem(None))?;
        *schema = schema_file(text).map_err(|detail| problem(Some(detail)))?;
    }
    Ok(())
}

/// Read the text of a schema file.
///
/// # Errors
///
/// What is wrong with it.
pub fn schema_file(text: &str) -> Result<SourceSchema, String> {
    match clinker_plan::yaml::from_str(text) {
        Ok(SourceSchema::File(_)) => {
            Err("A schema file cannot point at another schema file.".into())
        }
        Ok(found) => Ok(found),
        Err(e) => Err(e.to_string()),
    }
}

/// What a pipeline needs beyond its own text and one named file per source.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Needs {
    /// Steps kept in another file.
    SharedSteps,
    /// Data from elsewhere, or files chosen by a pattern or a property where
    /// those cannot be given.
    OtherData,
    /// A path that is empty, begins at the top of the disk or leaves the
    /// pipeline's folder. A caller that can stand in for a disk moves the second
    /// kind first.
    Path,
    /// Fields described in another file, or in a form no longer supported.
    Schema,
    /// Rules kept in another file.
    Rules,
    /// Values from the environment of the machine that runs it.
    Environment,
}

/// Whether the files of a source are only those it names, or any it can find.
#[derive(Clone, Copy, PartialEq)]
enum Files {
    Named,
    Found,
}

fn node_needs(node: &PipelineNode, files: Files) -> Option<Needs> {
    match node {
        PipelineNode::Source { config, .. } => {
            let source = &config.source;
            let found = files == Files::Found;
            let near = config.resource.is_none() && source.transport.is_file();
            let named = source.glob.is_none()
                && source.regex.is_none()
                && source.exclude.is_none()
                && source.modified_after.is_none()
                && source.modified_before.is_none()
                && source.min_size.is_none()
                && source.max_size.is_none()
                && source.files.is_none();
            let paths: Vec<_> = match (&source.path, &source.paths) {
                (Some(path), None) => vec![path],
                (None, Some(paths)) => paths.iter().collect(),
                // A `regex` is not a path. It matches some below the folder.
                _ if found => source.glob.iter().collect(),
                _ => vec![],
            };
            if !near || (!found && (!named || paths.is_empty())) {
                Some(Needs::OtherData)
            } else if !inline_schema(&config.schema) {
                Some(Needs::Schema)
            } else {
                (!paths.iter().all(|p| relative(p))).then_some(Needs::Path)
            }
        }
        PipelineNode::Sink { config, .. } => {
            if !config.sink.schema.as_ref().is_none_or(inline_schema) {
                Some(Needs::Schema)
            } else {
                (!relative(&config.sink.path)).then_some(Needs::Path)
            }
        }
        PipelineNode::Composition { .. } => Some(Needs::SharedSteps),
        PipelineNode::Transform { .. }
        | PipelineNode::Aggregate { .. }
        | PipelineNode::Route { .. }
        | PipelineNode::Merge { .. }
        | PipelineNode::Combine { .. }
        | PipelineNode::Reshape { .. }
        | PipelineNode::Cull { .. }
        | PipelineNode::Envelope { .. } => None,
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

/// Whether a pipeline can be used with nothing but its own text. This checks
/// the authored schema keys as well as the parsed pipeline, because the unified
/// schema parser can silently ignore a legacy format schema.
pub fn independent(text: &str, config: &PipelineConfig) -> bool {
    needs(text, config, Files::Named).is_none()
}

/// The first thing a pipeline needs beyond its own text and the files its
/// sources read, with the stage that needs it, if it is one. A source may
/// choose its files by a pattern or a property.
pub fn needs_beside_files<'a>(
    text: &str,
    config: &'a PipelineConfig,
) -> Option<(Option<&'a str>, Needs)> {
    needs(text, config, Files::Found)
}

/// The same for a pipeline that is given together with the files of its shared
/// steps. What those need is for [`shared_steps`] to say.
pub fn needs_beside_shared<'a>(
    text: &str,
    config: &'a PipelineConfig,
) -> Option<(Option<&'a str>, Needs)> {
    needs_where(text, config, Files::Found, |node| {
        !matches!(node, PipelineNode::Composition { .. })
    })
}

fn needs<'a>(
    text: &str,
    config: &'a PipelineConfig,
    files: Files,
) -> Option<(Option<&'a str>, Needs)> {
    needs_where(text, config, files, |_| true)
}

fn needs_where<'a>(
    text: &str,
    config: &'a PipelineConfig,
    files: Files,
    counts: impl Fn(&PipelineNode) -> bool,
) -> Option<(Option<&'a str>, Needs)> {
    config
        .nodes
        .iter()
        .filter(|n| counts(&n.value))
        .find_map(|n| {
            let needs =
                node_needs(&n.value, files).or_else(|| imports(n).then_some(Needs::Rules))?;
            Some((Some(n.value.name()), needs))
        })
        .or_else(|| Some((None, settings_need(text, config)?)))
}

/// Whether an expression of this step says `use`. One that cannot be read is
/// left to the compiler to report.
fn imports(node: &Spanned<PipelineNode>) -> bool {
    let mut fields = vec![];
    node.value
        .visit_cxl_fields(CxlFieldScope::TopLevel, node.referenced.span(), &mut |f| {
            fields.push(f)
        });
    collect_direct_imports(&fields).is_ok_and(|found| !found.is_empty())
}

fn settings_need(text: &str, config: &PipelineConfig) -> Option<Needs> {
    if !current_schema_syntax(text) {
        return Some(Needs::Schema);
    }
    if config.pipeline.rules_path.is_some() {
        return Some(Needs::Rules);
    }
    let spool = config
        .pipeline
        .metrics
        .iter()
        .filter_map(|m| m.spool_dir.as_deref());
    let errors = config.error_handling.dlq.iter().flat_map(|d| {
        let sources = d.per_source.values().filter_map(|s| s.path.as_deref());
        d.path.as_deref().into_iter().chain(sources)
    });
    // An empty path fails only a run that lists an error in it.
    let errors = errors.filter(|path| !path.is_empty());
    let all_relative = spool.chain(errors).all(relative);
    (!all_relative).then_some(Needs::Path)
}
