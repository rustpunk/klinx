//! The worker sees only YAML. The parent owns paths and validators.
use super::{Job, launch};
use clinker_core_types::span::FileId;
use clinker_plan::config::composition::CompositionFile;
use clinker_plan::config::{
    CompileContext, NodeInput, OutputFormat, PipelineConfig, PipelineNode, SourceSchema,
};
use clinker_plan::plan::CompiledPlan;
use klinx_core::pipeline_view::{
    Connection, PipelineView, StageView, derive_resolved_pipeline_view, loose_reads,
};
use klinx_core::snapshot::{include_schemas, needs_beside_files, schema_file};
use klinx_core::{stage_search, sync};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::io;
use std::path::{Component, Path};

/// The most pipelines one answer about schema files names.
pub(crate) const MAX_USES: usize = 100;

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
// Undefined for a name that leaves the workspace or is no file.
fn plain(name: &str) -> Option<&Path> {
    let path = Path::new(name);
    let near = path
        .components()
        .all(|part| matches!(part, Component::Normal(_) | Component::CurDir));
    (near && !name.is_empty() && !name.ends_with('/') && !name.ends_with("/."))
        .then(|| path.strip_prefix(".").unwrap_or(path))
}

/// The steps that keep their fields in another file, with its name.
fn schema_files(config: &PipelineConfig) -> impl Iterator<Item = (&str, &str)> {
    config.nodes.iter().filter_map(|node| {
        let schema = match &node.value {
            PipelineNode::Source { config, .. } => &config.schema,
            PipelineNode::Sink { config, .. } => config.sink.schema.as_ref()?,
            _ => return None,
        };
        match schema {
            SourceSchema::File(name) => Some((node.value.name(), name.as_str())),
            _ => None,
        }
    })
}

/// A pipeline that can use a schema file. None when it cannot be read.
fn reader(text: &str) -> Option<Option<PipelineConfig>> {
    if text.contains('\0') || text.contains("${") {
        return None;
    }
    if sync::is_composition_yaml(text) {
        return Some(None);
    }
    sync::parse_yaml(text).ok().map(Some)
}

pub(super) fn schema_uses(targets: &[String], sources: &[String]) -> SchemaUses {
    let mut result = SchemaUses::default();
    for (file, text) in sources.iter().enumerate() {
        let Some(config) = reader(text) else {
            result.partial = true;
            continue;
        };
        let mut matched = vec![false; targets.len()];
        for (_, name) in config.iter().flat_map(schema_files) {
            let Some(path) = plain(name) else {
                result.partial = true;
                continue;
            };
            if let Some(index) = targets.iter().position(|target| Path::new(target) == path) {
                matched[index] = true;
            }
        }
        for (index, found) in matched.into_iter().enumerate() {
            if found {
                if result.pairs.len() == MAX_USES {
                    result.partial = true;
                    return result;
                }
                result.pairs.push((index, file));
            }
        }
    }
    result
}

/// What a draft of a schema file does to the pipelines that use it.
#[derive(Serialize, Deserialize)]
pub(crate) struct SchemaCheck {
    /// The file, from the root of the workspace.
    pub target: String,
    pub draft: String,
    /// Every schema file as saved, by its path from the root.
    pub saved: BTreeMap<String, String>,
    pub sources: Vec<String>,
    /// Drafts of some pipelines that go with the draft, by place in `sources`.
    pub drafts: BTreeMap<usize, String>,
    /// Fields that the draft gives another name, as (old, new).
    pub renames: Vec<(String, String)>,
}

#[derive(Default, Serialize, Deserialize)]
pub(crate) struct SchemaEffects {
    /// Why the draft is not a schema.
    pub problem: Option<String>,
    pub uses: Vec<SchemaUse>,
    /// Some pipelines could not be read, or too many use the file.
    pub partial: bool,
}

#[derive(Debug, Serialize, Deserialize)]
pub(crate) struct SchemaUse {
    /// Its place in the sources.
    pub file: usize,
    pub steps: Vec<String>,
    /// Why the pipeline does not compile with the saved file, or the draft.
    pub was: Option<String>,
    pub now: Option<String>,
    /// It needs more than schema files, so it was not compiled.
    pub unchecked: bool,
    /// Whether the draft of the pipeline does what the saved one did, apart
    /// from the new names. Absent unless both compile.
    pub kept: Option<bool>,
}

pub(crate) fn check_schema(check: SchemaCheck) -> io::Result<SchemaEffects> {
    let bytes = launch(&Job::SchemaCheck(Box::new(check)))?;
    Ok(serde_json::from_slice(&bytes)?)
}

/// What the steps of a pipeline ask of their lists of columns, which the
/// engine only finds out while it writes or reads.
struct Listed {
    /// Of each output that has a list: what it writes, what its list has, and
    /// which of that can hold several values.
    outputs: BTreeMap<String, [BTreeSet<String>; 3]>,
    /// Columns of the inputs that can hold several values.
    several: BTreeSet<String>,
    /// Outputs that write nothing but the columns in their list.
    strict: BTreeSet<String>,
    /// Of each input, the columns that it takes apart, by the names in its
    /// files, and whether its list has them.
    apart: BTreeMap<String, Vec<(String, bool)>>,
    /// Of each merge, two of its inputs that do not give it the same columns.
    unlike: BTreeMap<String, Option<[String; 2]>>,
    /// The whole list of each input and output that has one, in their order.
    lists: Vec<SourceSchema>,
}

impl Listed {
    fn new(config: &PipelineConfig, plan: &CompiledPlan) -> Self {
        let view = derive_resolved_pipeline_view(plan);
        let mut listed = Self {
            outputs: BTreeMap::new(),
            several: BTreeSet::new(),
            strict: BTreeSet::new(),
            apart: BTreeMap::new(),
            unlike: BTreeMap::new(),
            lists: Vec::new(),
        };
        for node in &config.nodes {
            match &node.value {
                PipelineNode::Source { header, config } => {
                    listed.lists.push(config.schema.clone());
                    let source = &config.source;
                    let columns = config.schema.as_columns().unwrap_or_default();
                    let several = columns.iter().filter(|c| c.is_multiple());
                    listed.several.extend(several.map(|c| c.name.clone()));
                    let rows = source.split_to_rows.iter().flatten();
                    let values = source.split_values.iter().flatten();
                    let names = rows
                        .flat_map(|s| [Some(&s.field), s.position_column.as_ref()])
                        .chain(values.map(|s| Some(&s.field)));
                    let known = |name: &String| {
                        let has = columns.iter().any(|c| c.physical_name() == name);
                        (name.clone(), has)
                    };
                    let names = names.flatten().map(known).collect();
                    listed.apart.insert(header.name.clone(), names);
                }
                PipelineNode::Sink { header, config } => {
                    let sink = &config.sink;
                    listed.lists.extend(sink.schema.clone());
                    let Some(columns) = sink.schema.as_ref().and_then(|s| s.as_columns()) else {
                        continue;
                    };
                    let stage = view.stages.iter().find(|s| s.id == header.name);
                    let written = (stage.iter().flat_map(|s| &s.fields))
                        .map(|f| f.name.clone())
                        .filter(|name| !name.starts_with('$'));
                    let several = columns.iter().filter(|c| c.is_multiple());
                    let of = [
                        written.collect(),
                        columns.iter().map(|c| c.name.clone()).collect(),
                        several.map(|c| c.name.clone()).collect(),
                    ];
                    listed.outputs.insert(header.name.clone(), of);
                    if matches!(sink.format, OutputFormat::FixedWidth(_)) {
                        listed.strict.insert(header.name.clone());
                    }
                }
                PipelineNode::Merge { header, .. } => {
                    let from = header.inputs.iter().map(|input| match &input.value {
                        NodeInput::Single(node) | NodeInput::Port { node, .. } => node,
                    });
                    let columns = |id: &String| {
                        let stage = view.stages.iter().find(|s| s.id == *id);
                        let names = stage.iter().flat_map(|s| &s.fields).map(|f| &f.name);
                        names.collect::<Vec<_>>()
                    };
                    let mut from = from.map(|id| (id, columns(id)));
                    let odd = from.next().and_then(|(first, has)| {
                        let (other, _) = from.find(|(_, names)| *names != has)?;
                        Some([first.clone(), other.clone()])
                    });
                    listed.unlike.insert(header.name.clone(), odd);
                }
                _ => {}
            }
        }
        listed
    }

    /// Whether every list says the same of each column, such as its width or
    /// the format of its dates, apart from the new names. A column that the
    /// files call by its name is taken to have the new name there too.
    fn only_renamed(&self, was: &Self, renames: &[(String, String)]) -> bool {
        let same = |(old, new): (&SourceSchema, &SourceSchema)| {
            let (Some(old), Some(new)) = (old.as_columns(), new.as_columns()) else {
                let text = |list| serde_json::to_string(list).ok();
                return text(old).is_some_and(|old| Some(old) == text(new));
            };
            old.len() == new.len()
                && old.iter().zip(new).all(|(old, new)| {
                    let to = renames.iter().find(|(from, _)| *from == old.name);
                    let named = old.name == new.name || to.is_some_and(|(_, to)| *to == new.name);
                    let (from, to) = (old.physical_name(), new.physical_name());
                    let read = from == to || (from == old.name && to == new.name);
                    let mut old = old.clone();
                    old.name.clone_from(&new.name);
                    old.source_name.clone_from(&new.source_name);
                    named && read && old == *new
                })
        };
        self.lists.len() == was.lists.len() && was.lists.iter().zip(&self.lists).all(same)
    }

    /// Why a run would now end, though it did not before.
    fn stops(&self, was: &Self, renames: &[(String, String)]) -> Option<String> {
        let mut told = Vec::new();
        for (step, [writes, has, _]) in &self.outputs {
            let Some([wrote, had, several]) = was.outputs.get(step) else {
                continue;
            };
            let named = |old: &String| {
                let new = renames.iter().find(|(from, _)| from == old);
                new.map_or(old, |(_, to)| to).clone()
            };
            let lost: BTreeSet<_> = if !self.strict.contains(step) {
                // Several values go in one cell only if the list of the output
                // or of an input says so.
                (several.iter().filter(|old| wrote.contains(*old)))
                    .map(|old| {
                        if writes.contains(old) {
                            old.clone()
                        } else {
                            named(old)
                        }
                    })
                    .filter(|name| {
                        writes.contains(name) && !has.contains(name) && !self.several.contains(name)
                    })
                    .collect()
            } else if wrote.is_subset(had) {
                writes.difference(has).cloned().collect()
            } else {
                BTreeSet::new()
            };
            if !lost.is_empty() {
                let lost: Vec<_> = lost.into_iter().collect();
                told.push(format!(
                    "The output {step} writes {}, which its list of columns does not have.",
                    lost.join(", ")
                ));
            }
        }
        for (step, now) in &self.apart {
            let before = was.apart.get(step).into_iter().flatten();
            for ((name, has), (_, had)) in now.iter().zip(before) {
                if *had && !has {
                    told.push(format!(
                        "The input {step} splits {name}, which no field in its list is called in the files."
                    ));
                }
            }
        }
        for (step, now) in &self.unlike {
            if let (Some([one, other]), Some(None)) = (now, was.unlike.get(step)) {
                told.push(format!(
                    "The merge {step} needs the same fields in the same order from each input, and {one} and {other} now differ."
                ));
            }
        }
        (!told.is_empty()).then(|| told.join(" "))
    }
}

/// Whether two plans have the same steps, fields and links between them, when
/// each step either knows a renamed field by its old name or by its new one.
fn only_renamed(was: &CompiledPlan, now: &CompiledPlan, renames: &[(String, String)]) -> bool {
    let reads = loose_reads(now);
    let (was, now) = (
        derive_resolved_pipeline_view(was),
        derive_resolved_pipeline_view(now),
    );
    if was.stages.len() != now.stages.len() {
        return false;
    }
    let mut names: Vec<BTreeMap<&str, &str>> = Vec::with_capacity(was.stages.len());
    for (old, new) in was.stages.iter().zip(&now.stages) {
        let has = |stage: &StageView, name: &str| stage.fields.iter().any(|f| f.name == name);
        let mut here = BTreeMap::new();
        for (from, to) in renames {
            if has(old, from) && !has(new, from) {
                // Two fields of one name would become one.
                if has(old, to) {
                    return false;
                }
                here.insert(from.as_str(), to.as_str());
            }
        }
        let expected = old.fields.iter().map(|f| {
            (
                *here.get(f.name.as_str()).unwrap_or(&f.name.as_str()),
                &f.ty,
            )
        });
        if old.id != new.id
            || old.kind != new.kind
            || !(old.branches.iter().map(|b| &b.name)).eq(new.branches.iter().map(|b| &b.name))
            || !expected.eq(new.fields.iter().map(|f| (f.name.as_str(), &f.ty)))
        {
            return false;
        }
        names.push(here);
    }
    // A step that still asks for the old name, which its records no longer have,
    // finds nothing there and says nothing.
    let asks = |step: usize, field: &str| {
        let of = reads.get(now.stages[step].id.as_str());
        of.is_some_and(|names| names.contains(field))
    };
    let left_behind = |c: &Connection| names[c.from].keys().any(|old| asks(c.to, old));
    if now.connections.iter().any(left_behind) {
        return false;
    }
    let links = |view: &PipelineView, known: Option<&[BTreeMap<&str, &str>]>| {
        let name = |node: usize, field: &str| {
            let new = known.and_then(|all| all[node].get(field).copied());
            new.unwrap_or(field).to_owned()
        };
        let edges = view.field_edges.iter().map(|e| {
            let from = (e.from_node, name(e.from_node, &e.from_field));
            (
                from,
                (e.to_node, name(e.to_node, &e.to_field)),
                e.kind as u8,
            )
        });
        edges.collect::<BTreeSet<_>>()
    };
    links(&was, Some(&names)) == links(&now, None)
}

impl SchemaCheck {
    pub(super) fn run(&self, root: &Path) -> SchemaEffects {
        let mut result = SchemaEffects {
            problem: schema_file(&self.draft).err(),
            ..Default::default()
        };
        let target = Path::new(&self.target);
        for (file, text) in self.sources.iter().enumerate() {
            let Some(config) = reader(text) else {
                result.partial = true;
                continue;
            };
            let Some(config) = config else { continue };
            let files: Vec<_> = schema_files(&config).collect();
            let uses = files.iter().filter(|(_, name)| plain(name) == Some(target));
            let steps: Vec<_> = uses.map(|(step, _)| (*step).to_owned()).collect();
            if steps.is_empty() {
                continue;
            }
            if result.uses.len() == MAX_USES {
                result.partial = true;
                break;
            }
            let given = |draft: bool| -> BTreeMap<String, String> {
                files
                    .iter()
                    .filter_map(|(_, name)| {
                        let path = plain(name)?;
                        let text = if draft && path == target {
                            &self.draft
                        } else {
                            self.saved.get(path.to_str()?)?
                        };
                        Some(((*name).to_owned(), text.clone()))
                    })
                    .collect()
            };
            let changed = self.drafts.get(&file);
            // The plan, or what is wrong with the pipeline.
            type Tried = Result<(CompiledPlan, Listed), String>;
            let compile = |draft: bool| -> Result<Tried, ()> {
                let (text, mut config) = match changed.filter(|_| draft) {
                    Some(text) => match reader(text) {
                        Some(Some(config)) => (text, config),
                        _ => return Ok(Err("The changed pipeline cannot be read.".into())),
                    },
                    None => (text, config.clone()),
                };
                if let Err(problem) = include_schemas(&mut config, &given(draft)) {
                    // Another schema file, which was not given.
                    if problem.detail.is_none() {
                        return Err(());
                    }
                    return Ok(Err(super::schema_message(&problem)));
                }
                super::elsewhere::move_in(&mut config);
                if needs_beside_files(text, &config).is_some() {
                    return Err(());
                }
                let compiled = config.compile(&CompileContext::new(root));
                Ok(match compiled {
                    Ok(plan) => {
                        let listed = Listed::new(&config, &plan);
                        Ok((plan, listed))
                    }
                    Err(all) => {
                        let told = all.iter().map(|d| d.message.as_str());
                        Err(told.collect::<Vec<_>>().join("\n"))
                    }
                })
            };
            let (was, mut now) = (compile(false), compile(true));
            if let (Ok(Ok((_, before))), Ok(Ok((_, after)))) = (&was, &now)
                && let Some(why) = after.stops(before, &self.renames)
            {
                now = Ok(Err(why));
            }
            let kept = match (&was, &now) {
                (Ok(Ok((was, had))), Ok(Ok((now, has)))) => Some(
                    has.only_renamed(had, &self.renames) && only_renamed(was, now, &self.renames),
                ),
                _ => None,
            };
            result.uses.push(SchemaUse {
                file,
                steps,
                unchecked: was.is_err() || now.is_err(),
                was: was.ok().and_then(Result::err),
                now: now.ok().and_then(Result::err),
                kept,
            });
        }
        result
    }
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
    fn a_schema_draft_is_tried_on_every_pipeline_that_uses_it() {
        let file = |name: &str, field: &str, more: &str| {
            format!(
                "pipeline: {{name: p}}\nnodes:\n  - type: source\n    name: a\n    config: {{name: a, type: csv, path: a.csv, schema: {name}{more}}}\n  - type: transform\n    name: t\n    input: a\n    config: {{cxl: emit x = {field}}}\n  - type: sink\n    name: out\n    input: t\n    config: {{name: out, type: csv, path: out.csv, schema: s/b.schema.yaml}}\n"
            )
        };
        let remote = ", path: ../elsewhere/a.csv";
        let sources = vec![
            file("./s/a.schema.yaml", "id", ""),
            file("s/a.schema.yaml", "other", ""),
            file("s/b.schema.yaml", "id", ""),
            file("s/a.schema.yaml", "id", remote).replace("path: a.csv, ", ""),
            EXAMPLE.into(),
        ];
        let ids = "- {name: id, type: string}\n";
        let mut check = SchemaCheck {
            target: "s/a.schema.yaml".into(),
            draft: "- {name: other, type: string}\n".into(),
            saved: ["s/a.schema.yaml", "s/b.schema.yaml"]
                .map(|path| (path.to_owned(), ids.to_owned()))
                .into(),
            sources,
            drafts: BTreeMap::new(),
            renames: Vec::new(),
        };
        let root = std::env::temp_dir();
        let found = check.run(&root);
        assert!(!found.partial && found.problem.is_none());
        let told = |found: &SchemaEffects| -> Vec<_> {
            let uses = found.uses.iter();
            uses.map(|u| (u.file, u.was.is_some(), u.now.is_some(), u.unchecked))
                .collect()
        };
        assert_eq!(
            told(&found),
            [
                (0, false, true, false),
                (1, true, false, false),
                (3, false, false, true)
            ]
        );
        assert_eq!(found.uses[0].steps, ["a"]);
        // An output can keep its fields in a file too.
        check.target = "s/b.schema.yaml".into();
        check.draft = "[".into();
        let found = check.run(&root);
        assert!(found.problem.is_some());
        assert_eq!(found.uses[1].steps, ["a", "out"].map(String::from)[1..]);
        assert_eq!(found.uses[2].steps, ["a", "out"]);
        assert!(found.uses.iter().all(|u| u.unchecked || u.now.is_some()));
        check.sources.push("nodes: [".into());
        assert!(check.run(&root).partial);
        // The other file of the first one could not be read.
        check.saved.remove("s/a.schema.yaml");
        check.draft = ids.into();
        assert_eq!(told(&check.run(&root))[0], (0, false, false, true));
    }

    #[test]
    fn a_changed_pipeline_keeps_what_it_does_apart_from_the_new_names() {
        let file = |cxl: &str, by: &str| {
            format!(
                "pipeline: {{name: p}}\nnodes:\n  - type: source\n    name: a\n    config: {{name: a, type: csv, path: a.csv, schema: a.schema.yaml}}\n  - type: transform\n    name: t\n    input: a\n    config: {{cxl: {cxl}}}\n  - type: aggregate\n    name: g\n    input: t\n    config: {{group_by: [{by}], cxl: emit n = count(*)}}\n  - type: sink\n    name: out\n    input: g\n    config: {{name: out, type: csv, path: out.csv}}\n"
            )
        };
        let list =
            |a: &str| format!("- {{name: {a}, type: string}}\n- {{name: b, type: string}}\n");
        let kept_from = |saved: &str, draft: String| {
            let check = SchemaCheck {
                target: "a.schema.yaml".into(),
                draft: list("id"),
                saved: [("a.schema.yaml".to_owned(), list("a"))].into(),
                sources: vec![file(saved, "a")],
                drafts: [(0, draft)].into(),
                renames: vec![("a".into(), "id".into())],
            };
            let mut found = check.run(&std::env::temp_dir()).uses.remove(0);
            assert_eq!(found.was, None);
            (found.now.take().is_none(), found.kept)
        };
        let kept = |draft: String| kept_from("emit x = a", draft);
        assert_eq!(kept(file("emit x = id", "id")), (true, Some(true)));
        // The value, the grouping, or a field of its own differs.
        assert_eq!(kept(file("emit x = b", "id")), (true, Some(false)));
        assert_eq!(kept(file("emit x = id", "b")), (true, Some(false)));
        assert_eq!(kept(file("emit y = id", "id")), (true, Some(false)));
        assert_eq!(kept(file("emit x = a", "id")), (false, None));
        // The engine takes the old name behind any word, and finds nothing.
        for left in [
            "emit x = r.a",
            "emit x = id\\nfilter not (r.a == \\\"1\\\")",
        ] {
            let left = format!("\"{left}\"");
            assert_eq!(kept(file(&left, "id")), (true, Some(false)), "{left}");
        }
        assert_eq!(
            kept_from("emit x = a.a", file("emit x = a.id", "id")),
            (true, Some(true))
        );
        assert_eq!(kept("nodes: [".into()), (false, None));
    }

    /// Some settings of an output may name a field that is not there.
    #[test]
    fn an_output_that_looks_for_the_old_name_is_not_the_same() {
        let from = "- {name: tags, type: string}\n- {name: m, type: int}\n";
        let to = from.replace("tags", "label");
        let input = "type: csv, path: a.csv, schema: a.schema.yaml";
        for left in [
            "split: {max_records: 2, group_key: tags}",
            "sort_order: [tags]",
            "sort_order: [{field: tags, order: desc}]",
            "mapping: [{x: tags}]",
            "exclude: [tags]",
        ] {
            let output = format!("type: csv, path: out.csv, {left}");
            let said = relisted(input, &output, from, &to, None);
            assert_ne!(said, "Some(true)", "{left}");
            let other = output.replace("tags", "m");
            assert_eq!(relisted(input, &other, from, &to, None), "Some(true)");
        }
    }

    /// What the pipeline of an input and an output comes to when both, or one
    /// of them, take their columns from a list that changes.
    fn relisted(input: &str, output: &str, from: &str, to: &str, draft: Option<&str>) -> String {
        let text = |input: &str| {
            format!(
                "pipeline: {{name: p}}\nnodes:\n  - type: source\n    name: a\n    config: {{name: a, {input}}}\n  - type: sink\n    name: out\n    input: a\n    config: {{name: out, {output}}}\n"
            )
        };
        let check = SchemaCheck {
            target: "a.schema.yaml".into(),
            draft: to.into(),
            saved: [("a.schema.yaml".to_owned(), from.to_owned())].into(),
            sources: vec![text(input)],
            drafts: draft.map(|input| (0, text(input))).into_iter().collect(),
            renames: vec![("tags".into(), "label".into())],
        };
        let found = check.run(&std::env::temp_dir());
        let found = found.uses.into_iter().next().expect(output);
        assert_eq!((found.was, found.unchecked), (None, false));
        found.now.unwrap_or_else(|| format!("{:?}", found.kept))
    }

    #[test]
    fn a_list_that_an_output_no_longer_fits_stops_it() {
        let said = |input: &str, output: &str, from: &str, to: &str| {
            relisted(input, output, from, to, None)
        };
        let own =
            "type: csv, path: a.csv, schema: [{name: tags, type: string}, {name: n, type: int}]";
        let both = "[{name: tags, type: string, width: 5}, {name: n, type: int, width: 5}]";
        let one = "[{name: label, type: string, width: 5}, {name: n, type: int, width: 5}]";
        let fixed = "type: fixed_width, path: out.txt, schema: a.schema.yaml";
        let lost = "The output out writes tags, which its list of columns does not have.";
        assert_eq!(said(own, fixed, both, one), lost);
        assert_eq!(said(own, fixed, both, both), "Some(true)");
        // It is not written, or it is written under the new name.
        let left = format!("{fixed}, exclude: [tags]");
        assert_eq!(said(own, &left, both, one), "Some(true)");
        let mapped = format!("{fixed}, include_unmapped: false, mapping: [{{label: tags}}, \"n\"]");
        assert_eq!(said(own, &mapped, one, both), lost.replace("tags", "label"));
        // A run already ended before.
        assert_eq!(said(own, fixed, one, one), "Some(true)");
        // Whatever else the list says of a column counts too.
        for (from, to) in [
            ("width: 5", "width: 4"),
            ("width: 5", "start: 0, width: 5"),
            (", width: 5", ""),
            ("string", "string, justify: right"),
        ] {
            let now = both.replacen(from, to, 1);
            assert_eq!(said(own, fixed, both, &now), "Some(false)", "{to}");
        }
        // CSV writes a column that is in no list, unless it holds several values.
        let csv = "type: csv, path: out.csv, schema: a.schema.yaml";
        assert_eq!(said(own, csv, both, one), "Some(true)");
        let several = both.replace("string", "string, multiple: true");
        assert_eq!(said(own, csv, &several, one), lost);
        let known = own
            .replace("string", "string, multiple: true")
            .replace("type: csv, path: a.csv", "type: json, path: a.json");
        assert_eq!(said(&known, csv, &several, one), "Some(false)");
    }

    #[test]
    fn a_column_that_an_input_splits_is_the_one_in_its_files() {
        let read = "type: json, path: a.json, options: {format: array}, schema: a.schema.yaml, split_to_rows: [{field: tags}]";
        let renamed = read.replace("field: tags", "field: label");
        let from = "- {name: tags, type: string}\n";
        let to = "- {name: label, type: string}\n";
        let kept = "- {name: label, type: string, source_name: tags}\n";
        let output = "type: json, path: out.json";
        let said = |to: &str, input: &str| relisted(read, output, from, to, Some(input));
        assert_eq!(said(to, &renamed), "Some(true)");
        assert_eq!(said(kept, read), "Some(true)");
        // A list that names another column, or another format, does more.
        let other = kept.replace("name: tags", "name: labels");
        assert_eq!(
            said(&other, read),
            "The input a splits tags, which no field in its list is called in the files."
        );
        let day = |more: &str| format!("- {{name: tags, type: date{more}}}\n");
        let output = "type: json, path: out.json";
        let input = "type: csv, path: a.csv, schema: a.schema.yaml";
        let said_of = |to: &str| relisted(input, output, &day(""), to, None);
        assert_eq!(said_of(&day("")), "Some(true)");
        assert_eq!(said_of(&day(", format: '%d%m%Y'")), "Some(false)");
        assert_eq!(said_of(&day(", source_name: label")), "Some(false)");
        assert_eq!(said_of(&day("").replace("tags", "label")), "Some(true)");
        let both = day(", format: '%d%m%Y'").replace("tags", "label");
        assert_eq!(said_of(&both), "Some(false)");
        assert!(said(to, read).starts_with("The input a splits tags,"));
        assert!(said(kept, &renamed).starts_with("The input a splits label,"));
    }

    #[test]
    fn a_merge_stops_when_one_of_its_inputs_alone_changes() {
        let said = |b: &str, from: &str, to: &str| {
            let text = format!(
                "pipeline: {{name: p}}\nnodes:\n  - type: source\n    name: a\n    config: {{name: a, type: csv, path: a.csv, schema: s.schema.yaml}}\n  - type: source\n    name: b\n    config: {{name: b, type: csv, path: b.csv, schema: {b}}}\n  - type: merge\n    name: both\n    inputs: [a, b]\n  - type: sink\n    name: out\n    input: both\n    config: {{name: out, type: csv, path: out.csv}}\n"
            );
            let check = SchemaCheck {
                target: "s.schema.yaml".into(),
                draft: to.into(),
                saved: [("s.schema.yaml".to_owned(), from.to_owned())].into(),
                sources: vec![text],
                drafts: BTreeMap::new(),
                renames: vec![("qty".into(), "amount".into())],
            };
            let found = check.run(&std::env::temp_dir());
            let found = found.uses.into_iter().next().unwrap();
            assert_eq!((found.was, found.unchecked), (None, false));
            found.now
        };
        let list = "[{name: id, type: int}, {name: qty, type: int}]";
        let renamed = list.replace("qty", "amount");
        let turned = "[{name: qty, type: int}, {name: id, type: int}]";
        let differ = "The merge both needs the same fields in the same order from each input, and a and b now differ.";
        assert_eq!(said(list, list, &renamed).as_deref(), Some(differ));
        assert_eq!(said(list, list, turned).as_deref(), Some(differ));
        // Both inputs take the new list, or a run already ended before.
        assert_eq!(said("s.schema.yaml", list, &renamed), None);
        assert_eq!(said(turned, list, &renamed), None);
        assert_eq!(said(list, list, &list.replace("int", "string")), None);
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
