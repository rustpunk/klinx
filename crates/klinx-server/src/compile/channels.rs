//! What the files of a channel say, for a list of many channels, and what a
//! pipeline becomes for one of them. The parent
//! owns the paths; the worker sees only text.
use super::{Job, Schemas, Stop, launch};
use clinker_channel::{ChannelManifest, ChannelOverlayResult, OverlayFile, OverlayResolution};
use clinker_core_types::{Diagnostic, Severity};
use clinker_plan::config::pipeline_node::VarScope;
use clinker_plan::config::{
    ClinkerToml, CompileContext, ConfigError, PipelineConfig, PipelineNode,
};
use clinker_plan::plan::CompiledPlan;
use clinker_plan::resources::WorkspaceCatalog;
use clinker_plan::yaml::Spanned;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::io;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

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

/// The start of a long text, so that it costs no more than a short one. Channels
/// are grouped and found by this text, so it ends with a mark of the whole one:
/// two that only start alike stay two.
fn clip(mut text: String) -> String {
    if text.len() > MAX_TEXT {
        let mark = Sha256::digest(text.as_bytes());
        let mark: String = mark.iter().take(6).map(|b| format!("{b:02x}")).collect();
        text.truncate(text.floor_char_boundary(MAX_TEXT));
        text.push_str(&format!("… (version {mark})"));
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

/// Something that is wrong with a channel, or that keeps Klinx from saying so.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) struct Flaw {
    pub message: String,
    /// Whether a run would stop as well. Otherwise only Klinx cannot go on.
    pub sure: bool,
}

impl Flaw {
    pub(crate) fn sure(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            sure: true,
        }
    }

    pub(crate) fn unsure(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            sure: false,
        }
    }
}

impl From<Flaw> for Verdict {
    fn from(flaw: Flaw) -> Self {
        match flaw.sure {
            true => Self::Fails(vec![flaw.message]),
            false => Self::Unsure(flaw.message),
        }
    }
}

const SHARED_STEP: &str = "It uses a shared step, which cannot be shown for a channel yet.";
/// How long one worker goes on with further channels.
const TURN: Duration = Duration::from_secs(2);

/// The own part of a channel in what a run reads.
#[derive(Clone, Serialize, Deserialize)]
pub(crate) struct Own {
    pub id: String,
    pub folder: String,
    /// As in a selection.
    pub own: Option<String>,
    pub files: BTreeMap<String, String>,
}

/// What the runs of one pipeline read for whichever channel.
#[derive(Clone, Serialize, Deserialize)]
pub(crate) struct Common {
    pub pipeline: String,
    pub path: String,
    /// The workspace file, without its channels.
    pub settings: String,
    pub files: BTreeMap<String, String>,
    /// What stops every channel, and cannot be seen from the files.
    pub flaw: Option<Flaw>,
}

impl Common {
    /// The other channels are not listed, because a run only looks whether they
    /// are there. Whoever selects a channel does that for the whole list.
    pub(crate) fn with(&self, own: Own) -> Selection {
        let entry = |text: &str| toml::Value::from(text).to_string();
        let entry = format!("{} = {}", entry(&own.id), entry(&own.folder));
        let mut files = self.files.clone();
        files.extend(own.files);
        files.insert(
            "clinker.toml".into(),
            format!("{}\n[catalog.channels]\n{entry}\n", self.settings),
        );
        Selection {
            id: own.id,
            pipeline: self.pipeline.clone(),
            path: self.path.clone(),
            own: own.own,
            files,
            flaw: self.flaw.clone(),
        }
    }
}

/// Channels to compile a draft for, one after the other.
#[derive(Serialize, Deserialize)]
pub(crate) struct Checks {
    pub text: String,
    pub schemas: super::Schemas,
    pub common: Common,
    pub channels: Vec<Own>,
}

/// What compiling a draft for a channel says about a run.
#[derive(Debug, PartialEq, Serialize, Deserialize)]
pub(crate) enum Verdict {
    /// It compiles. The channel sets these variables, which the draft does not
    /// have.
    Fits(Vec<String>),
    Fails(Vec<String>),
    /// It could not be found out here.
    Unsure(String),
}

/// Compile for as many of the channels as one worker has time for, from the
/// first on.
pub(crate) fn check(checks: Checks) -> io::Result<Vec<Verdict>> {
    let count = checks.channels.len();
    let bytes = launch(&Job::ChannelChecks(Box::new(checks)))?;
    let verdicts: Vec<_> = serde_json::from_slice(&bytes)?;
    if verdicts.is_empty() || verdicts.len() > count {
        return Err(io::Error::other("incomplete"));
    }
    Ok(verdicts)
}

impl Checks {
    pub(crate) fn run(self, root: &Path) -> Vec<Verdict> {
        let started = Instant::now();
        let Self {
            text,
            schemas,
            common,
            channels,
        } = self;
        (channels.into_iter().enumerate())
            .take_while(|(at, _)| *at == 0 || started.elapsed() < TURN)
            .map(|(_, own)| verdict(&text, &schemas, root, &common.with(own)))
            .collect()
    }
}

fn verdict(text: &str, schemas: &super::Schemas, root: &Path, channel: &Selection) -> Verdict {
    // What is known to stop every run does so whatever else is not known.
    let unsure = |message: String| match channel.flaw.clone().filter(|flaw| flaw.sure) {
        Some(flaw) => flaw.into(),
        None => Verdict::Unsure(message),
    };
    if text.contains('\0') || text.contains("${") {
        return unsure("It takes values from the machine it runs on.".into());
    }
    if klinx_core::sync::is_composition_yaml(text) {
        return unsure("A shared step does not run for a channel by itself.".into());
    }
    let (mut config, resolution) = match super::prepare(text, schemas, root, Some(channel)) {
        Ok(ready) => ready,
        Err(Stop::Wrong(messages)) => return Verdict::Fails(messages),
        Err(Stop::Unable(message)) => return unsure(message),
    };
    if let Err(problem) = super::outputs(&mut config, Some(&channel.id)) {
        return Verdict::Fails(vec![clip_problem(problem)]);
    }
    let wrong = |found: Vec<Diagnostic>| -> Vec<String> {
        (found.into_iter())
            .filter(|one| one.severity == Severity::Error)
            .map(|one| clip_problem(format!("{} {}", one.code, one.message)))
            .collect()
    };
    let mut plan = match config.compile_with_diagnostics(&CompileContext::new(root)) {
        Ok((plan, found)) => match wrong(found) {
            messages if messages.is_empty() => plan,
            messages => return Verdict::Fails(messages),
        },
        Err(found) => return Verdict::Fails(wrong(found)),
    };
    match resolution.map(|resolution| settle(&resolution, &mut plan, &config)) {
        Some(Err(problem)) => Verdict::Fails(vec![problem]),
        _ => Verdict::Fits(channel.unknown(&config)),
    }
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
    /// The text of files by their path, or nothing for a folder, whose path ends
    /// with a slash. The pipeline itself is not among them, because its draft
    /// takes its place.
    pub files: BTreeMap<String, String>,
    /// What stops its runs, and cannot be seen from the files.
    #[serde(default)]
    pub flaw: Option<Flaw>,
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
        let flaw = self.flaw.iter().map(|flaw| &flaw.message);
        for part in names.into_iter().chain(files).chain(flaw) {
            hash.update(&(part.len() as u64).to_le_bytes())
                .update(part.as_bytes());
        }
        hash.finalize().to_hex().to_string()
    }

    /// Give a draft the steps and sources it has in a run for this channel, as
    /// the command line does. Its variables come later, from `settle`.
    fn apply(
        &self,
        root: &Path,
        text: &str,
        schemas: &Schemas,
        config: &mut PipelineConfig,
    ) -> Result<OverlayResolution, Flaw> {
        let shared = |config: &PipelineConfig| {
            let call = |node: &PipelineNode| matches!(node, PipelineNode::Composition { .. });
            match config.nodes.iter().any(|node| call(&node.value)) {
                true => Err(Flaw::unsure(SHARED_STEP)),
                false => Ok(()),
            }
        };
        self.flaw.clone().map_or(Ok(()), Err)?;
        shared(config)?;
        // The engine reads a workspace from a folder. This one holds nothing of
        // the workspace but the files of the selection.
        let folder = root.join("workspace");
        let resolution = self.resolve(&folder, text);
        let _ = std::fs::remove_dir_all(&folder);
        let resolution = resolution?;
        let twice = (resolution.applied_groups().windows(2))
            .find(|two| (&two[0].name, two[0].priority) == (&two[1].name, two[1].priority));
        if let Some(two) = twice {
            return Err(Flaw::unsure(format!(
                "Two groups have the name {} and the same priority. Clinker applies them in the order in which the disk lists their files, which can differ between machines. Give one another name or priority.",
                two[0].name
            )));
        }
        if let Some(patches) = resolution.source_patches().filter(|all| !all.is_empty()) {
            let folder = root.join("patched");
            accepted(&folder, text, schemas, |draft| {
                clinker_plan::config::load_config_with_vars_and_patches(draft, &[], patches)
            })?;
            clinker_plan::config::apply_source_patches(config, patches)
                .map_err(|error| Flaw::sure(error.to_string()))?;
        }
        let before = ends(config);
        let nodes = std::mem::take(&mut config.nodes);
        config.nodes = clinker_plan::apply_overlay_ops(nodes, resolution.op_stream().to_vec())
            .map_err(|error| Flaw::sure(error.to_string()))?;
        shared(config)?;
        unopened(&before, &ends(config)).map_or(Ok(()), Err)?;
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

    fn resolve(&self, folder: &Path, text: &str) -> Result<OverlayResolution, Flaw> {
        let draft = (&self.path, text);
        let files = self.files.iter().map(|(path, text)| (path, text.as_str()));
        for (path, text) in files.chain([draft]) {
            let place = folder.join(path);
            let write = || {
                if path.ends_with('/') {
                    return std::fs::create_dir_all(&place);
                }
                std::fs::create_dir_all(place.parent().unwrap_or(folder))?;
                std::fs::write(&place, text)
            };
            // This says nothing about a run, which reads the files in place.
            write().map_err(|_| Flaw::unsure("Its files could not be prepared."))?;
        }
        // Messages name files by their place in the workspace.
        let problem = |error: String| {
            let folder = folder.display().to_string();
            Flaw::sure(clip_problem(
                error
                    .replace(&format!("{folder}/"), "")
                    .replace(&folder, ""),
            ))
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

fn patches_inputs(resolution: &OverlayResolution) -> bool {
    (resolution.source_patches()).is_some_and(|patches| !patches.is_empty())
}

/// Let the engine read a draft from a file, only to see whether it accepts it.
/// The engine checks the settings of a channel while it reads a file and has no
/// other way to check them.
fn accepted<T>(
    folder: &Path,
    text: &str,
    schemas: &Schemas,
    read: impl FnOnce(&Path) -> Result<T, ConfigError>,
) -> Result<(), Flaw> {
    let draft = folder.join("draft.yaml");
    let written = (std::fs::create_dir_all(folder).ok())
        .and_then(|()| name_schemas(folder, text, schemas))
        .and_then(|text| std::fs::write(&draft, text).ok());
    let checked = match written {
        Some(()) => {
            (read(&draft).map(|_| ())).map_err(|error| Flaw::sure(clip_problem(error.to_string())))
        }
        None => Err(Flaw::unsure(
            "The settings it gives the inputs could not be checked.",
        )),
    };
    let _ = std::fs::remove_dir_all(folder);
    checked
}

/// Write the schema files of a draft to a folder, and name them there. The
/// engine looks for such a file from where the program runs.
fn name_schemas(folder: &Path, text: &str, schemas: &Schemas) -> Option<String> {
    #[derive(Deserialize)]
    struct Document {
        nodes: Vec<Node>,
    }
    #[derive(Deserialize)]
    struct Node {
        config: Option<Fields>,
    }
    #[derive(Deserialize)]
    struct Fields {
        schema: Option<Spanned<Value>>,
    }
    let document: Document = clinker_plan::yaml::from_str(text).ok()?;
    let mut places = Vec::new();
    for schema in (document.nodes.into_iter()).filter_map(|node| node.config?.schema) {
        let Value::String(name) = &schema.value else {
            continue;
        };
        let file = folder.join(format!("{}.schema.yaml", places.len()));
        std::fs::write(&file, schemas.get(name)?).ok()?;
        let span = schema.referenced.span();
        let from = usize::try_from(span.byte_offset()?).ok()?;
        let to = from + usize::try_from(span.byte_len()?).ok()?;
        places.push((from..to, serde_json::to_string(file.to_str()?).ok()?));
    }
    let mut text = text.to_owned();
    places.sort_by_key(|(place, _)| std::cmp::Reverse(place.start));
    for (place, file) in places {
        text.get(place.clone())?;
        text.replace_range(place, &file);
    }
    Some(text)
}

/// Why a draft cannot be read for a run.
pub(super) enum Unread {
    /// What the engine says of the draft itself.
    Draft(String),
    Schema(klinx_core::snapshot::SchemaProblem),
    Channel(Flaw),
}

/// Read a draft with its schema files, and then with the steps and sources that
/// a channel gives it. The command line has the same order, so a channel can
/// change the fields of a schema file, and correct a setting of an input.
pub(super) fn open_draft(
    text: &str,
    schemas: &Schemas,
    root: &Path,
    channel: Option<&Selection>,
) -> Result<(PipelineConfig, Option<OverlayResolution>), Unread> {
    use clinker_plan::config::{interpolate_env_vars_with_metadata, parse_config_without_env};
    let unchecked = || {
        let text = interpolate_env_vars_with_metadata(text, &[]).ok()?.text;
        clinker_plan::yaml::from_str(&text).ok()
    };
    let (mut config, wrong) = match parse_config_without_env(text) {
        Ok(config) => (config, None),
        Err(error) => match channel.and_then(|_| unchecked()) {
            Some(config) => (config, Some(error.to_string())),
            None => return Err(Unread::Draft(error.to_string())),
        },
    };
    klinx_core::snapshot::include_schemas(&mut config, schemas).map_err(Unread::Schema)?;
    let resolution = (channel.map(|one| one.apply(root, text, schemas, &mut config)))
        .transpose()
        .map_err(Unread::Channel)?;
    match wrong {
        // The settings of the channel were checked together with the draft's.
        Some(wrong) if !resolution.as_ref().is_some_and(patches_inputs) => {
            Err(Unread::Draft(wrong))
        }
        _ => Ok((config, resolution)),
    }
}

/// What each input and output opens, by its kind and name. The fields of an
/// input are not among it, because the engine takes those from the plan.
fn ends(config: &PipelineConfig) -> BTreeMap<(&'static str, String), Option<Value>> {
    let ends = config.nodes.iter().filter_map(|node| match &node.value {
        PipelineNode::Source { header, config } => {
            let mut opens = serde_json::to_value(config).ok();
            if let Some(Value::Object(opens)) = &mut opens {
                opens.remove("schema");
            }
            Some((("input", header.name.clone()), opens))
        }
        PipelineNode::Sink { header, config } => Some((
            ("output", header.name.clone()),
            serde_json::to_value(config).ok(),
        )),
        _ => None,
    });
    ends.collect()
}

/// The engine opens the files of a pipeline as they are without the steps that
/// a channel changes, and then runs it with them. An input or output that only
/// the channel has is therefore never opened, and the run stops. One that it
/// replaces is read or written partly in the old way.
fn unopened(
    before: &BTreeMap<(&'static str, String), Option<Value>>,
    after: &BTreeMap<(&'static str, String), Option<Value>>,
) -> Option<Flaw> {
    let added = after.keys().find(|end| !before.contains_key(end));
    if let Some((kind, name)) = added {
        return Some(Flaw::sure(format!(
            "It adds the {kind} {name}. Clinker opens only the inputs and outputs that the pipeline itself has, so the run stops."
        )));
    }
    let (kind, name) = (before.iter())
        .find(|(end, opens)| opens.is_none() || after.get(end) != Some(opens))?
        .0;
    Some(Flaw::unsure(format!(
        "It replaces or removes the {kind} {name}. Clinker still opens the one of the pipeline itself, so Klinx cannot tell what a run does."
    )))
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
    fn a_draft_is_compiled_for_each_of_several_channels() {
        let own = |id: &str, text: &str| Own {
            id: id.into(),
            folder: format!("channel/{id}"),
            own: Some(format!("channel/{id}/daily.channel.yaml")),
            files: [
                (
                    format!("channel/{id}/channel.cfg.yaml"),
                    format!("channel: {{ name: {id}, targets: [daily] }}\n"),
                ),
                (
                    format!("channel/{id}/daily.channel.yaml"),
                    format!("channel: {{ target: daily }}\n{text}"),
                ),
            ]
            .into(),
        };
        let text = "pipeline:\n  name: daily\n  vars:\n    least: { type: int, default: 1 }\nnodes:\n  - type: source\n    name: readings\n    config:\n      name: readings\n      type: csv\n      path: 'Z:\\in\\readings.csv'\n      schema:\n        - { name: site, type: string }\n        - { name: value, type: int }\n  - type: transform\n    name: kept\n    input: readings\n    config:\n      cxl: |\n        filter value >= $vars.least\n        emit site = site\n  - type: sink\n    name: out\n    input: kept\n    config: { name: out, type: csv, path: ./out.csv }\n";
        let checks = |text: &str| Checks {
            text: text.into(),
            schemas: Default::default(),
            common: Common {
                pipeline: "daily".into(),
                path: "daily.yaml".into(),
                settings: "[catalog.pipelines]\ndaily = \"daily.yaml\"\n".into(),
                files: BTreeMap::new(),
                flaw: None,
            },
            channels: vec![
                own("same", ""),
                own(
                    "more.north",
                    "vars: { static: { least: { type: int, default: 5 } } }\n",
                ),
                own(
                    "wrong",
                    "vars: { static: { least: { type: string, default: many } } }\n",
                ),
                own(
                    "late",
                    "vars: { static: { old: { type: int, default: 5 } } }\n",
                ),
                own("broken", "sources: [\n"),
            ],
        };
        let run = |text: &str| {
            let root = std::env::temp_dir().join(uuid::Uuid::new_v4().to_string());
            std::fs::create_dir(&root).unwrap();
            let verdicts = checks(text).run(&root);
            assert_eq!(std::fs::read_dir(&root).unwrap().count(), 0);
            std::fs::remove_dir(&root).unwrap();
            verdicts
        };
        let verdicts = run(text);
        let [same, more, wrong, late, broken] = verdicts.as_slice() else {
            panic!("{verdicts:?}");
        };
        assert_eq!(*same, Verdict::Fits(vec![]));
        assert_eq!(*more, Verdict::Fits(vec![]));
        assert!(
            matches!(wrong, Verdict::Fails(why) if why[0].contains("least")),
            "{wrong:?}"
        );
        assert_eq!(*late, Verdict::Fits(vec!["old".into()]));
        assert!(matches!(broken, Verdict::Fails(_)), "{broken:?}");
        // What this server cannot find out is no failure.
        for text in [
            text.replace("./out.csv", "../out.csv"),
            text.replace("./out.csv", "./${NAME}.csv"),
        ] {
            let verdicts = run(&text);
            assert!(matches!(verdicts[0], Verdict::Unsure(_)), "{verdicts:?}");
        }
        assert!(matches!(run("nodes: [")[0], Verdict::Fails(_)));
    }

    /// The command line starts none of the refused ones for this channel.
    #[test]
    fn a_compile_and_a_check_agree_on_outputs() {
        use klinx_api::{CompileIdentity, DocumentId, WorkspaceId, WorkspacePath};
        let sink = |name: &str, path: &str| {
            format!(
                "  - {{ type: sink, name: {name}, input: a, config: {{ name: {name}, type: csv, path: '{path}' }} }}\n"
            )
        };
        let clash = sink("o", "./{channel}.csv") + &sink("b", "./north.csv");
        for (outputs, why) in [
            (sink("o", "./{channel}.csv"), None),
            (sink("o", "./{channel}/"), None),
            (clash, Some("E322")),
            (sink("o", "./{nope}.csv"), Some("nope")),
            (sink("o", "./{timestamp}.csv"), None),
            (sink("o", "."), Some("names a folder")),
            (sink("o", "/"), Some("names a folder")),
            (sink("o", r"Z:\"), Some("names a folder")),
            (sink("o", r"\\srv\share"), Some("names a folder")),
            (sink("o", r"\\srv\share\o.csv"), None),
            (String::new(), Some("no output")),
        ] {
            let text = format!(
                "pipeline: {{ name: t }}\nnodes:\n  - type: source\n    name: a\n    config: {{ name: a, type: csv, path: a.csv, schema: [{{ name: x, type: int }}] }}\n{outputs}"
            );
            let channel = north("channel: { target: t }\n".into());
            let root = std::env::temp_dir().join(uuid::Uuid::new_v4().to_string());
            std::fs::create_dir(&root).unwrap();
            let checked = match verdict(&text, &Schemas::new(), &root, &channel) {
                Verdict::Fits(_) => vec![],
                Verdict::Fails(why) => why,
                Verdict::Unsure(why) => panic!("{why}"),
            };
            let request = klinx_api::CompileRequest {
                identity: CompileIdentity {
                    document: DocumentId {
                        workspace: WorkspaceId("w".into()),
                        path: WorkspacePath::try_from("t.yaml").unwrap(),
                    },
                    draft_revision: "1".into(),
                    inputs_revision: channel.revision(),
                    target: "$document".into(),
                    channel: Some(channel.id.clone()),
                },
                text,
            };
            let projection = super::super::Projection::Default;
            let compiled = super::super::evaluate_with(
                request,
                &Schemas::new(),
                &root,
                projection,
                None,
                Some(&channel),
            )
            .unwrap();
            std::fs::remove_dir(&root).unwrap();
            let told = compiled.diagnostics.into_iter().map(|d| d.message);
            assert_eq!(told.collect::<Vec<_>>(), checked);
            assert_eq!(checked.len(), usize::from(why.is_some()), "{checked:?}");
            assert!(
                checked.iter().all(|m| m.contains(why.unwrap())),
                "{checked:?}"
            );
            // The graph is there to be looked at all the same. It has none of
            // the names that were filled in to check them.
            assert!(matches!(
                compiled.outcome,
                klinx_api::CompileOutcome::Resolved(_)
            ));
            let sent = serde_json::to_string(&compiled.outcome).unwrap();
            assert!(!sent.contains("2000-01-01"), "{sent}");
        }
    }

    /// A channel whose file for the pipeline `t.yaml` has this text.
    fn north(changes: String) -> Selection {
        let own = "channel/north/t.channel.yaml";
        let files = [
            ("clinker.toml", "[catalog.pipelines]\nt = \"t.yaml\"\n[catalog.channels]\nnorth = \"channel/north\"\n".into()),
            ("channel/north/channel.cfg.yaml", "channel: { name: north, targets: [t] }\n".into()),
            (own, changes),
        ];
        Selection {
            id: "north".into(),
            pipeline: "t".into(),
            path: "t.yaml".into(),
            own: Some(own.into()),
            flaw: None,
            files: files
                .map(|(path, text): (&str, String)| (path.to_owned(), text))
                .into(),
        }
    }

    /// Every verdict here is what the command line does with the same files,
    /// except where it says that Klinx cannot tell.
    #[test]
    fn an_input_or_output_that_only_a_channel_has_is_not_opened() {
        let text = "pipeline: { name: t }\nnodes:\n  - type: source\n    name: a\n    config: { name: a, type: csv, path: a.csv, schema: [{ name: x, type: int }, { name: y, type: string }] }\n  - type: transform\n    name: b\n    input: a\n    config: { cxl: 'emit x = x' }\n  - type: sink\n    name: out\n    input: b\n    config: { name: out, type: csv, path: ./out.csv }\n";
        let apply = |changes: &str| {
            let root = std::env::temp_dir().join(uuid::Uuid::new_v4().to_string());
            std::fs::create_dir(&root).unwrap();
            let channel = north(format!("channel: {{ target: t }}\noverrides:\n{changes}"));
            let mut config = clinker_plan::config::parse_config_without_env(text).unwrap();
            let applied = channel
                .apply(&root, text, &Schemas::new(), &mut config)
                .map(|_| ());
            std::fs::remove_dir(&root).unwrap();
            applied
        };
        let sink = |name: &str, path: &str| {
            format!(
                "node: {{ type: sink, name: {name}, input: b, config: {{ name: {name}, type: csv, path: {path} }} }}"
            )
        };
        let source = |name: &str, path: &str| {
            format!(
                "node: {{ type: source, name: {name}, config: {{ name: {name}, type: csv, path: {path}, schema: [{{ name: x, type: int }}] }} }}"
            )
        };
        for (changes, end) in [
            (
                format!("  - {{ op: add, {} }}\n", sink("extra", "./b.csv")),
                "output extra",
            ),
            (
                format!("  - {{ op: add, {} }}\n", source("c", "c.csv")),
                "input c",
            ),
            (
                format!(
                    "  - {{ op: remove, target: out }}\n  - {{ op: add, {} }}\n",
                    sink("extra", "./b.csv")
                ),
                "output extra",
            ),
        ] {
            let flaw = apply(&changes).unwrap_err();
            assert!(flaw.sure && flaw.message.contains(end), "{flaw:?}");
        }
        for (changes, end) in [
            (
                format!(
                    "  - {{ op: replace, target: out, {} }}\n",
                    sink("out", "./b.csv")
                ),
                "output out",
            ),
            (
                format!(
                    "  - {{ op: replace, target: a, {} }}\n",
                    source("a", "c.csv")
                ),
                "input a",
            ),
            ("  - { op: remove, target: out }\n".into(), "output out"),
        ] {
            let flaw = apply(&changes).unwrap_err();
            assert!(!flaw.sure && flaw.message.contains(end), "{flaw:?}");
        }
        for changes in [
            "  - { op: patch_schema, target: a, schema: { y: { rename: z } } }\n".into(),
            "  - { op: patch_schema, target: a, schema: { y: remove } }\n".into(),
            "  - { op: bypass, target: b }\n".into(),
            "  - { op: set, target: b, field: config.cxl, value: 'emit x = x + 1' }\n".into(),
            "  - { op: add, after: b, node: { type: transform, name: c, input: b, config: { cxl: 'emit x = x' } } }\n".into(),
            format!("  - {{ op: replace, target: out, {} }}\n", sink("out", "./out.csv")),
        ] {
            assert_eq!(apply(&changes), Ok(()), "{changes}");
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
        assert!(read.changes[0].value.len() <= MAX_TEXT + 40);
        // Two that start alike are not the same value.
        let long = |end: &str| clip(format!("{}{end}", "a".repeat(MAX_TEXT)));
        assert_eq!(long("b"), long("b"));
        assert_ne!(long("b"), long("c"));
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
                flaw: None,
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

    /// The command line checks the settings of a draft and its channel together.
    /// A channel can break one that the draft has right, and correct one that it
    /// has wrong.
    #[test]
    fn source_settings_are_checked_with_those_of_the_channel() {
        let read = |own: &str, schema: &str, changes: &str| {
            let text = format!(
                "pipeline: {{ name: t }}\nnodes:\n  - type: source\n    name: a\n    config: {{ name: a, type: csv, path: a.csv, schema: {schema}, options: {{ {own} }} }}\n  - {{ type: sink, name: out, input: a, config: {{ name: out, type: csv, path: ./out.csv }} }}\n"
            );
            let schemas = [(
                "a.schema.yaml".to_owned(),
                "- { name: x, type: int }\n".into(),
            )];
            let root = std::env::temp_dir().join(uuid::Uuid::new_v4().to_string());
            std::fs::create_dir(&root).unwrap();
            let channel = north(format!("channel: {{ target: t }}\n{changes}"));
            let found = super::open_draft(&text, &schemas.into(), &root, Some(&channel));
            // It leaves nothing behind.
            std::fs::remove_dir(&root).unwrap();
            match found {
                Ok((config, _)) => Ok(format!("{:?}", config.source_configs().next())),
                Err(Unread::Draft(message)) => Err((false, message)),
                Err(Unread::Channel(flaw)) => {
                    assert!(flaw.sure, "{flaw:?}");
                    Err((true, flaw.message))
                }
                Err(Unread::Schema(problem)) => panic!("{problem:?}"),
            }
        };
        let gives = |options: &str| format!("sources: {{ a: {{ options: {{ {options} }} }} }}\n");
        for schema in [
            "[{ name: x, type: int }]",
            "a.schema.yaml",
            "'a.schema.yaml'",
            "\"a.schema.yaml\"",
            "&fields a.schema.yaml",
        ] {
            for bad in [
                "delimiter: '\\t'",
                "delimiter: '||'",
                "delimiter: ''",
                "quote_char: ab",
            ] {
                let (of_channel, message) = read("", schema, &gives(bad)).unwrap_err();
                assert!(
                    of_channel && message.contains("one ASCII byte"),
                    "{bad}: {message}"
                );
                assert!(!message.contains("patched"), "{message}");
            }
            assert!(read("", schema, &gives("delimiter: ';'")).is_ok());
            assert!(read("delimiter: ';;'", schema, &gives("delimiter: ';'")).is_ok());
            // The draft alone is wrong, whatever else the channel says.
            for changes in ["", "vars: { static: { x: { type: int, default: 1 } } }\n"] {
                let (of_channel, message) = read("delimiter: ';;'", schema, changes).unwrap_err();
                assert!(
                    !of_channel && message.contains("one ASCII byte"),
                    "{message}"
                );
            }
        }
    }
}
