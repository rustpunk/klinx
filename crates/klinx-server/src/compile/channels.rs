//! What the files of a channel say, for a list of many channels, and what a
//! pipeline becomes for one of them. The parent
//! owns the paths; the worker sees only text.
use super::{Job, launch};
use clinker_channel::{ChannelManifest, ChannelOverlayResult, OverlayFile, OverlayResolution};
use clinker_core_types::{Diagnostic, Severity};
use clinker_plan::config::pipeline_node::VarScope;
use clinker_plan::config::{ClinkerToml, PipelineConfig, PipelineNode};
use clinker_plan::plan::CompiledPlan;
use clinker_plan::resources::WorkspaceCatalog;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;
use std::io;
use std::path::{Path, PathBuf};

/// The manifest file of a channel. Its other files each change one pipeline.
pub(crate) const MANIFEST: &str = "channel.cfg.yaml";
/// The most changes kept of one file, and the longest text kept of a value.
const MAX_CHANGES: usize = 200;
const MAX_TEXT: usize = 120;

/// One setting that a channel changes.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) struct Change {
    /// Where, such as `vars.static.limit` or `sources.orders.options.delimiter`.
    pub place: String,
    pub value: String,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub fixed: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub(crate) struct Sheet {
    /// The name in a manifest.
    pub name: Option<String>,
    pub labels: Vec<(String, String)>,
    /// The pipelines of a manifest, or the one of another file.
    pub targets: Vec<String>,
    pub changes: Vec<Change>,
    /// Changes beyond those listed.
    pub more: usize,
}

/// Read files given as (whether it is a manifest, its text), in their order.
pub(crate) fn read(files: Vec<(bool, String)>) -> io::Result<Vec<Result<Sheet, String>>> {
    let count = files.len();
    let bytes = launch(&Job::Channels(files))?;
    let sheets: Vec<_> = serde_json::from_slice(&bytes)?;
    if sheets.len() != count {
        return Err(io::Error::other("compiler answered for other files"));
    }
    Ok(sheets)
}

/// Start with a clipped text, so a long value costs no more than a short one.
fn clip(mut text: String) -> String {
    if text.len() > MAX_TEXT {
        text.truncate(text.floor_char_boundary(MAX_TEXT));
        text.push('…');
    }
    text
}

fn shown(value: &Value) -> String {
    clip(match value {
        Value::String(text) => text.clone(),
        other => other.to_string(),
    })
}

pub(crate) fn sheet(manifest: bool, text: &str) -> Result<Sheet, String> {
    // The engine decides what is valid. What it accepts is then listed from
    // the plain document, which keeps each setting under its written name.
    let problem = |error: clinker_channel::ChannelError| clip_problem(error.to_string());
    let mut sheet = Sheet::default();
    let path = PathBuf::from("this file");
    if manifest {
        let read = ChannelManifest::from_yaml_bytes(text.as_bytes(), path).map_err(problem)?;
        sheet.name = Some(read.channel.name);
        sheet.targets = (read.channel.targets.into_iter())
            .map(|target| target.value)
            .collect();
        sheet.labels = (read.labels.iter())
            .map(|(key, value)| (clip(key.clone()), shown(value)))
            .collect();
    } else {
        let read = OverlayFile::from_yaml_bytes(text.as_bytes(), path).map_err(problem)?;
        sheet.targets = vec![read.channel.target];
    }
    let document: Value =
        clinker_plan::yaml::from_str(text).map_err(|error| clip_problem(error.to_string()))?;
    let mut found = Vec::new();
    collect(&document, &mut found);
    sheet.more = found.len().saturating_sub(MAX_CHANGES);
    found.truncate(MAX_CHANGES);
    sheet.changes = found;
    Ok(sheet)
}

/// Enough of an engine message to say what is wrong and where.
fn clip_problem(mut text: String) -> String {
    text.truncate(text.floor_char_boundary(600));
    text
}

/// A channel, with all that a run of one pipeline for it reads beside that
/// pipeline.
#[derive(Clone, Serialize, Deserialize)]
pub(crate) struct Selection {
    pub id: String,
    /// The name of the pipeline in the workspace file, and its path from there.
    pub pipeline: String,
    pub path: String,
    /// The file of the channel for this pipeline alone, or where one would be.
    #[serde(default)]
    pub own: Option<String>,
    /// The text of files by their path. The pipeline itself is not among them,
    /// because its draft takes its place.
    pub files: BTreeMap<String, String>,
}

impl Selection {
    /// Put a draft in place of its file for this pipeline.
    pub(crate) fn redraft(&mut self, text: String) -> Option<()> {
        self.files.insert(self.own.clone()?, text);
        Some(())
    }

    /// Tells whether any of it changed.
    pub(crate) fn revision(&self) -> String {
        let mut hash = blake3::Hasher::new();
        hash.update(super::INPUTS.as_bytes());
        let names = [&self.id, &self.pipeline, &self.path];
        let files = self.files.iter().flat_map(|(path, text)| [path, text]);
        for part in names.into_iter().chain(files) {
            hash.update(&(part.len() as u64).to_le_bytes())
                .update(part.as_bytes());
        }
        hash.finalize().to_hex().to_string()
    }

    /// Give a draft the steps and sources it has in a run for this channel, as
    /// the command line does. Its variables come later, from `settle`.
    pub(super) fn apply(
        &self,
        root: &Path,
        text: &str,
        config: &mut PipelineConfig,
    ) -> Result<OverlayResolution, String> {
        // The engine reads a workspace from a folder. This one holds nothing of
        // the workspace but the files of the selection.
        let folder = root.join("workspace");
        let resolution = self.resolve(&folder, text);
        let _ = std::fs::remove_dir_all(&folder);
        let resolution = resolution?;
        if let Some(patches) = resolution.source_patches() {
            clinker_plan::config::apply_source_patches(config, patches)
                .map_err(|error| error.to_string())?;
        }
        let nodes = std::mem::take(&mut config.nodes);
        config.nodes = clinker_plan::apply_overlay_ops(nodes, resolution.op_stream().to_vec())
            .map_err(|error| error.to_string())?;
        if (config.nodes.iter()).any(|node| matches!(node.value, PipelineNode::Composition { .. }))
        {
            return Err("It uses a shared step, which cannot be shown for a channel yet.".into());
        }
        Ok(resolution)
    }

    /// Variables that its file for this pipeline sets and the draft does not
    /// have. A manifest or a group may set some for other pipelines.
    pub(super) fn unknown(&self, config: &PipelineConfig) -> Vec<String> {
        let own = (self.own.iter())
            .filter_map(|path| sheet(false, self.files.get(path)?).ok())
            .flat_map(|sheet| sheet.changes);
        own.filter_map(|change| {
            let mut parts = change.place.strip_prefix("vars.")?.split('.');
            let (scope, name) = (parts.next()?, parts.next_back()?);
            (!declares(config, scope, name)).then(|| name.to_owned())
        })
        .collect()
    }

    fn resolve(&self, folder: &Path, text: &str) -> Result<OverlayResolution, String> {
        let draft = (&self.path, text);
        let files = self.files.iter().map(|(path, text)| (path, text.as_str()));
        for (path, text) in files.chain([draft]) {
            let path = folder.join(path);
            let write = || {
                std::fs::create_dir_all(path.parent().unwrap_or(folder))?;
                std::fs::write(&path, text)
            };
            write().map_err(|_| "Its files could not be prepared.")?;
        }
        // Messages name files by their place in the workspace.
        let problem = |error: String| {
            let folder = folder.display().to_string();
            clip_problem(
                error
                    .replace(&format!("{folder}/"), "")
                    .replace(&folder, ""),
            )
        };
        let settings =
            ClinkerToml::load_from_workspace(folder).map_err(|error| problem(error.to_string()))?;
        let catalog = WorkspaceCatalog::load(folder, &settings.catalog)
            .map_err(|error| problem(error.to_string()))?;
        let channel = Some(self.id.as_str());
        clinker_channel::resolve_target_channel(
            folder,
            &catalog,
            &settings.group,
            &self.pipeline,
            channel,
            &[],
            true,
        )
        .map_err(|error| problem(error.to_string()))
    }
}

fn declares(config: &PipelineConfig, scope: &str, name: &str) -> bool {
    let wanted = match scope {
        "static" => {
            return config
                .pipeline
                .vars
                .iter()
                .flatten()
                .any(|(k, _)| k == name);
        }
        "pipeline" => VarScope::Pipeline,
        "source" => VarScope::Source,
        _ => VarScope::Record,
    };
    config.nodes.iter().any(|node| match &node.value {
        PipelineNode::Transform { config, .. } => {
            (config.declares.iter()).any(|entry| entry.scope == wanted && entry.name == name)
        }
        _ => false,
    })
}

/// The variables a draft has in a run for the channel, or why there is none.
pub(super) fn settle(
    resolution: &OverlayResolution,
    plan: &mut CompiledPlan,
    config: &PipelineConfig,
) -> Result<ChannelOverlayResult, String> {
    let result = resolution.apply_config_and_vars(plan, config);
    let wrong = |found: &&Diagnostic| found.severity == Severity::Error;
    let problems: Vec<_> = (result.diagnostics.iter())
        .filter(wrong)
        .map(|found| format!("{} {}", found.code, found.message))
        .collect();
    match problems.is_empty() {
        true => Ok(result),
        false => Err(clip_problem(problems.join("\n"))),
    }
}

fn entries(value: Option<&Value>) -> impl Iterator<Item = (&String, &Value)> {
    value.and_then(Value::as_object).into_iter().flatten()
}

fn collect(document: &Value, found: &mut Vec<Change>) {
    let mut add = |place: String, leaf: &Value, key: &str| {
        found.push(Change {
            place: clip(place),
            value: leaf.get(key).map(shown).unwrap_or_default(),
            fixed: leaf.get("fixed").and_then(Value::as_bool) == Some(true),
        })
    };
    for block in ["config", "resources"] {
        for (key, leaf) in entries(document.get(block)) {
            add(format!("{block}.{key}"), leaf, "value");
        }
    }
    for (scope, names) in entries(document.get("vars")) {
        for (name, leaf) in entries(Some(names)) {
            if scope == "source" {
                for (inner, leaf) in entries(Some(leaf)) {
                    add(format!("vars.source.{name}.{inner}"), leaf, "default");
                }
            } else {
                add(format!("vars.{scope}.{name}"), leaf, "default");
            }
        }
    }
    let mut whole = |place: String, value: String| {
        found.push(Change {
            place: clip(place),
            value,
            fixed: false,
        })
    };
    for (source, patch) in entries(document.get("sources")) {
        for (part, settings) in entries(Some(patch)) {
            match settings.as_object() {
                Some(named) => {
                    for (name, value) in named {
                        whole(format!("sources.{source}.{part}.{name}"), shown(value));
                    }
                }
                None => whole(format!("sources.{source}.{part}"), shown(settings)),
            }
        }
    }
    let steps = document.get("overrides").and_then(Value::as_array);
    for change in steps.into_iter().flatten() {
        let text = |key: &str| change.get(key).and_then(Value::as_str);
        let node = change.get("node").and_then(|node| node.get("name"));
        let step = text("target")
            .or(text("alias"))
            .or(node.and_then(Value::as_str))
            .unwrap_or_default();
        let value = match (text("field"), change.get("value")) {
            (Some(field), Some(value)) => format!("{field}: {}", shown(value)),
            _ => String::new(),
        };
        let kind = text("op").unwrap_or_default();
        whole(format!("steps.{step}.{kind}"), clip(value));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn change(place: &str, value: &str, fixed: bool) -> Change {
        Change {
            place: place.into(),
            value: value.into(),
            fixed,
        }
    }

    #[test]
    fn a_manifest_lists_its_labels_pipelines_and_changes() {
        let read = sheet(
            true,
            "channel:\n  name: north\n  targets: [daily, weekly]\nlabels: { tier: gold, seats: 40 }\nconfig:\n  check.limit: { value: 5, fixed: true }\nvars:\n  static:\n    unit: { type: string, default: kg }\n  source:\n    readings:\n      zone: { type: string, default: utc }\n",
        )
        .unwrap();
        assert_eq!(read.name.as_deref(), Some("north"));
        assert_eq!(read.targets, ["daily", "weekly"]);
        let labels = [("tier", "gold"), ("seats", "40")];
        assert_eq!(
            read.labels,
            labels.map(|(key, value)| (key.to_owned(), value.to_owned()))
        );
        assert_eq!(
            read.changes,
            [
                change("config.check.limit", "5", true),
                change("vars.static.unit", "kg", false),
                change("vars.source.readings.zone", "utc", false),
            ]
        );
    }

    #[test]
    fn a_pipeline_file_lists_changed_sources_and_steps() {
        let read = sheet(
            false,
            "channel: { target: daily }\nsources:\n  readings:\n    options: { delimiter: \"|\" }\noverrides:\n  - { op: set, target: hot, field: config.cxl, value: 'filter celsius > 3' }\n  - { op: bypass, target: rounded }\n",
        )
        .unwrap();
        assert_eq!(read.targets, ["daily"]);
        assert_eq!(
            read.changes,
            [
                change("sources.readings.options.delimiter", "|", false),
                change("steps.hot.set", "config.cxl: filter celsius > 3", false),
                change("steps.rounded.bypass", "", false),
            ]
        );
    }

    #[test]
    fn a_file_the_engine_refuses_says_why() {
        let problem = sheet(true, "channel: { name: north }\n").unwrap_err();
        assert!(problem.contains("channel.targets"), "{problem}");
        assert!(sheet(false, "[").is_err());
    }

    #[test]
    fn long_files_are_cut_and_say_by_how_much() {
        let mut text = "channel: { name: north, targets: [daily] }\nvars:\n  static:\n".to_owned();
        for i in 0..MAX_CHANGES + 5 {
            let value = "é".repeat(MAX_TEXT);
            text.push_str(&format!("    v{i}: {{ type: string, default: {value} }}\n"));
        }
        let read = sheet(true, &text).unwrap();
        assert_eq!((read.changes.len(), read.more), (MAX_CHANGES, 5));
        assert!(read.changes[0].value.len() <= MAX_TEXT + "…".len());
    }

    #[test]
    fn a_variable_the_pipeline_does_not_have_is_named() {
        let config = clinker_plan::config::parse_config_without_env(
            "pipeline:\n  name: t\n  vars: { least: { type: int, default: 1 } }\nnodes:\n  - type: source\n    name: a\n    config: { name: a, type: csv, path: a.csv, schema: [{ name: x, type: int }] }\n  - type: transform\n    name: b\n    input: a\n    config:\n      declares: [{ name: seen, scope: record, type: int }]\n      cxl: 'emit x = x'\n",
        )
        .unwrap();
        let int = "{ type: int, default: 2 }";
        let vars = |inner: &str| format!("channel: {{ target: t }}\nvars: {{ {inner} }}\n");
        let group = "group: { name: g, targets: { pipelines: [t] }, priority: 1 }\nvars: { static: { elsewhere: { type: int, default: 2 } } }\n";
        let unknown = |inner: String| {
            Selection {
                id: "north".into(),
                pipeline: "t".into(),
                path: "t.yaml".into(),
                own: Some("channel/north/t.channel.yaml".into()),
                files: [
                    ("channel/north/t.channel.yaml".into(), vars(&inner)),
                    ("group/g.group.yaml".into(), group.into()),
                ]
                .into(),
            }
            .unknown(&config)
        };
        let known = format!("static: {{ least: {int} }}, record: {{ seen: {int} }}");
        assert!(unknown(known).is_empty());
        let wrong = format!("static: {{ laest: {int} }}, pipeline: {{ seen: {int} }}");
        assert_eq!(unknown(wrong), ["laest", "seen"]);
    }
}
