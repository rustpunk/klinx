//! Runs a whole draft once and keeps the records leaving every stage.
//!
//! The unmodified plan has no point at which a client can read what a stage
//! produced. Rather than imitate stages one by one, this attaches a private
//! JSON output to each of them and lets the real engine execute the result.
//! An attached output is an extra reader of a stage. The engine finishes a
//! stage before it serves a second reader, so what a stage can say about the
//! run so far may be another value than in a real run. Among what expressions
//! can read, that holds for `$source.count` alone, and a draft that uses it is
//! refused. Authored outputs are discarded.
//!
//! Whether a draft fails is not read from that run. Some settings count outputs
//! or errors, and the engine takes other paths through a stage that has several
//! readers, on which other faults end a run. A second run of the draft as
//! written decides it. A third run lists every rejected record where the others
//! cannot. A fourth finds how far records came that were held back because
//! another record of their correlation group failed. The engine measures the memory of its whole process, so each run has
//! a worker of its own and starts from the same place.
use super::channels::Unread;
use super::elsewhere::{at_top, for_rules, inside, names_folder, outside, outside_json, shown};
use super::*;
use clinker_exec::{
    dlq::{DlqArtifact, DlqBucketTarget, DlqRowWriter, DlqSink},
    executor::{
        MemoryTestOverrides, PipelineExecutor, PipelineRunParams, SourceInput, WriterRegistry,
    },
    output::{
        attempt::{ArtifactKind, ArtifactRegistration, MANIFEST_MAX_ARTIFACTS},
        containment::PromotionDisposition,
        open::append_suffix_before_ext,
        sidecar::OutputSidecar,
        staging::OutputStagingRegistry,
    },
    source::multi_file::FileSlot,
};
use clinker_plan::{
    config::{
        ConfigError, DlqConfig, DlqGranularity, IfExistsPolicy, MergeMode, NodeInput, NullOrder,
        Phase, SinkConfig, SortFieldSpec, SplitOversizeGroupPolicy,
        pipeline_node::{MatchMode, OnMiss},
    },
    error::PipelineError,
    plan::{execution::PlanNode, properties::PartitioningKind},
    security::validate_path,
    yaml::Spanned,
};
use klinx_core::{
    pipeline_view::{Timed, reads_source_count, relies_on_order, shared_reads, timed},
    snapshot::Needs,
};
use serde::{Deserialize, Serialize};
use std::{
    borrow::Cow,
    collections::{BTreeMap, HashMap, HashSet},
    fs::File,
    io::{BufWriter, Cursor, Write},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
};

mod files;
mod held;
mod inside;
pub(crate) use files::{Read, Unfit};
pub(crate) use held::Key;
pub(crate) use inside::State;

/// Names no authored pipeline is expected to use. A draft that does is refused.
const TAP: &str = "klinx_tap_";
/// How the engine says that a value cannot be written as JSON.
const NOT_JSON: &str = "no valid JSON representation";
/// How it says that two fields cannot be written as JSON next to each other,
/// such as `a` and `a.b`. Only happens to fields that no stage declares.
const NOT_BESIDE: &str = "colliding JSON field path";
/// Collects the rejected records that the draft names no file for.
const UNLISTED: &str = "./klinx_tap_unlisted.csv";
pub(crate) const ROW: &str = "klinx_tap_row";
pub(crate) const ORIGIN: &str = "klinx_tap_origin";
/// The most record text one run may return, over all stages.
pub(crate) const MAX_RECORDS: u64 = 256 * MIB;
pub(crate) const MAX_INPUT: u64 = 32 * MIB;
/// The most a run may write to its private directory, where the engine puts
/// what does not fit in memory and the parts of split outputs.
const MAX_SPILL: u64 = 1024 * MIB;
const MAX_FILES: usize = 20_000;
/// The longest file name, in bytes, that the engine can still extend into the
/// names of its own temporary files.
const MAX_NAME: usize = 200;

#[derive(Serialize, Deserialize)]
pub(crate) struct Request {
    pub text: String,
    /// The files given for each source stage.
    pub inputs: BTreeMap<String, Vec<Upload>>,
    /// The text of the files that hold its schemas and shared steps, by the path
    /// that the draft names them with.
    #[serde(default)]
    pub schemas: super::Schemas,
    /// The channel to run it for.
    #[serde(default)]
    pub channel: Option<super::channels::Selection>,
}

/// A file as the person testing has it.
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Upload {
    /// Without a folder. Browsers do not tell where a file is.
    pub name: String,
    /// When it was last changed, in milliseconds since 1970.
    #[serde(default)]
    pub modified: Option<u64>,
    /// Its exact content.
    pub text: String,
    /// The file is not UTF-8, and each character of `text` stands for the byte
    /// of the same number.
    #[serde(default)]
    pub latin1: bool,
}

impl Upload {
    /// The bytes of the file, unless `text` has a character that is no byte.
    pub(crate) fn bytes(&self) -> Option<Cow<'_, [u8]>> {
        if !self.latin1 {
            return Some(Cow::Borrowed(self.text.as_bytes()));
        }
        let bytes = self.text.chars().map(|c| u8::try_from(c).ok());
        bytes.collect::<Option<Vec<u8>>>().map(Cow::Owned)
    }

    fn size(&self) -> u64 {
        let size = if self.latin1 {
            self.text.chars().count()
        } else {
            self.text.len()
        };
        size as u64
    }
}

/// What one worker runs the draft for.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Pass {
    /// Keep the records leaving every stage.
    Stages,
    /// Find out whether the draft as written fails.
    Written,
    /// List every record rejected along with others of its group or file.
    Rejected,
    /// Keep the records leaving every stage as if no source had a correlation
    /// key, so those that are held back for one can be seen as well.
    Reached,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Kind {
    Source,
    Transform,
    Aggregate,
    Route,
    Merge,
    Combine,
    Sink,
    Reshape,
    Cull,
    Envelope,
    /// Steps shared through a file of their own.
    Composition,
}

/// What a stage does with records it does not pass on, read from its settings.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Leaves {
    Filter,
    Repeat,
    NoMatch,
    Unstated,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) struct Input {
    pub stage: String,
    pub port: Option<String>,
    /// Read only to look records up, or for the header of a document, so its
    /// rows do not continue.
    pub lookup: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) struct Output {
    pub port: Option<String>,
    /// Absent when the engine does not allow another reader here.
    pub table: Option<usize>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) struct Stage {
    pub name: String,
    pub kind: Kind,
    pub inputs: Vec<Input>,
    pub outputs: Vec<Output>,
    pub group_by: Vec<String>,
    pub leaves: Leaves,
    /// A grouping that can leave records out. The engine does not say which
    /// ones, so the members of a group are not known.
    #[serde(default)]
    pub selects: bool,
    /// Records of a lookup that found a match, when unmatched ones continue.
    pub matched: Option<usize>,
    /// A lookup whose records also go on when they find no match.
    #[serde(default)]
    pub keeps: bool,
    /// The fields an output sorts by that leave out records without a value.
    #[serde(default)]
    pub sorts: Vec<String>,
    /// It goes by an order that is not the same in every run, or a stage
    /// before it does, so another run can give other records here.
    #[serde(default)]
    pub varies: bool,
    /// It goes by the time of the run or by an id that a run makes up, or a
    /// stage before it does, so a later run can give other records here.
    #[serde(default)]
    pub by_time: bool,
    /// The fields of its records whose values come from either.
    #[serde(default)]
    pub timed: Vec<String>,
    /// Those of them that this stage sets.
    #[serde(default)]
    pub stamps: Vec<String>,
    /// What a run of the draft as written did with it.
    #[serde(default)]
    pub state: State,
    /// Shared steps that make new records, such as the rows of groups, so the
    /// ones that leave are not the ones that came.
    #[serde(default)]
    pub regroups: bool,
    /// Shared steps with a split somewhere in them.
    #[serde(default)]
    pub splits: bool,
    /// The inputs of a call, in the order of `inputs`.
    #[serde(skip)]
    ports: Vec<String>,
    /// The step in a call whose records leave it.
    #[serde(skip)]
    end: Option<Input>,
    /// Passes its records on in an order that is not the same in every run.
    #[serde(skip)]
    shuffles: bool,
    /// Which records or values it gives depends on the order they arrive in.
    #[serde(skip)]
    relies: bool,
    /// Takes the first match, or all of them in one value, so the order of the
    /// records it looks up decides too.
    #[serde(skip)]
    picks: bool,
}

/// One row of the engine's error output.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) struct Stop {
    /// Absent when a split failed and the draft has several. The engine does
    /// not say which.
    pub stage: Option<String>,
    /// For one in a call, which `stage` then names: the calls inside that one
    /// and the step itself. Empty when it is not known which step it was.
    #[serde(default)]
    pub inside: Vec<String>,
    pub origin: String,
    pub row: u64,
    pub reason: String,
    pub field: String,
    pub value: String,
    pub detail: String,
    /// This record failed itself. Others are rejected along with one that did.
    pub own: bool,
    /// Where a real run would list it, as an index into the report's files.
    pub file: usize,
    /// The record as rejected: indexes into the report's columns, and text.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub record: Vec<(usize, String)>,
}

impl Stage {
    /// The records that leave it are not the ones that came.
    pub(crate) fn makes_new(&self) -> bool {
        self.kind == Kind::Aggregate || self.regroups
    }

    /// Its records are not known.
    fn forget(&mut self) {
        self.matched = None;
        for output in &mut self.outputs {
            output.table = None;
        }
    }

    /// Shared steps with several outputs. Clinker gives every reader the records
    /// of the first (clinker issue 1315), so a run does not do what it says.
    pub(crate) fn mixed(&self) -> bool {
        self.kind == Kind::Composition && self.outputs.len() > 1
    }
}

impl Stop {
    /// The same as the steps of a call see it, if it was in there.
    fn inside(&self, calls: &[String]) -> Option<Self> {
        let Some(stage) = &self.stage else {
            return Some(self.clone());
        };
        let place = [std::slice::from_ref(stage), &self.inside].concat();
        // Somewhere in there, or in a call around it.
        if place.len() <= calls.len() {
            return (self.inside.is_empty() && calls.starts_with(&place)).then(|| Self {
                stage: None,
                ..self.clone()
            });
        }
        let (stage, inside) = place.strip_prefix(calls)?.split_first()?;
        Some(Self {
            stage: Some(stage.clone()),
            inside: inside.to_vec(),
            ..self.clone()
        })
    }
}

/// What the steps of one call did, as a run of their own. Its sources are the
/// inputs of the call.
#[derive(Debug, Serialize, Deserialize)]
pub(crate) struct Within {
    /// The names of the calls around them, outermost first.
    pub calls: Vec<String>,
    pub report: Report,
}

#[derive(Debug, Serialize, Deserialize)]
pub(crate) struct Report {
    pub stages: Vec<Stage>,
    /// The files every source read.
    #[serde(default)]
    pub inputs: Vec<Read>,
    /// Byte length of each table, in the order they follow this header.
    pub tables: Vec<u64>,
    /// The fields that each table is known to have. Any other comes from a
    /// source that does not list it in its schema.
    #[serde(default)]
    pub known: Vec<Vec<String>>,
    pub stops: Vec<Stop>,
    /// The fields of rejected records.
    pub columns: Vec<String>,
    /// The files that list rejected records. The one without a name stands
    /// for those the draft names no file for, which a real run lists nowhere.
    pub files: Vec<Option<String>>,
    /// How many records the engine wrote to the draft's own outputs. A check on
    /// what the stages add up to.
    pub written: Option<u64>,
    /// A record failed in a pipeline that then rejects every record of its
    /// group or file, and how far those came could not be found out. The engine
    /// withholds them from all outputs, including the attached ones, so nothing
    /// true can be said about single stages. Only the rejected records are
    /// reported.
    pub together: bool,
    /// Another run of the draft can reject other records or end differently,
    /// because something goes by an order that is not fixed.
    #[serde(default)]
    pub varies: bool,
    /// The same, because something goes by a value that is new in every run.
    #[serde(default)]
    pub by_time: bool,
    pub failure: Option<String>,
    /// The calls of shared steps. Their tables follow those of the pipeline.
    #[serde(default)]
    pub within: Vec<Within>,
    /// The sources with a correlation key.
    #[serde(default)]
    pub keys: Vec<Key>,
    /// The rows of each table that a run withholds because another record of
    /// their correlation group failed. Empty if there are none in any table.
    #[serde(default)]
    pub held: Vec<Vec<u32>>,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Refusal {
    Invalid(String),
    /// The fields of this stage are in a file that was not given or that is not
    /// a schema.
    Schema(klinx_core::snapshot::SchemaProblem),
    /// The channel does not fit the draft, or its files have a problem.
    Channel(String),
    /// The pipeline needs more than its own text and the files of the test.
    /// The stage that does is absent when a setting of the pipeline does.
    External {
        stage: Option<String>,
        needs: Needs,
    },
    /// Its shared steps cannot be used.
    Shared(klinx_core::snapshot::SharedProblem),
    MissingInput(String),
    /// This stage reads how many records a source has. The attached outputs can
    /// give that a value where a real run has none.
    SourceCount(String),
    /// This source or output has another name in its `config`. The engine finds
    /// its files by the one name and its records by the other, so a real run can
    /// publish an empty file, or the records of another output.
    Names(String),
    /// The files given for a source cannot stand for what it reads.
    Files {
        stage: String,
        why: Unfit,
    },
    /// Keeping the records of every stage took more than a test run may use.
    Limit,
    /// The engine met a fault of its own, which a real run may not.
    Engine,
    /// A stage gives a value that the attached outputs cannot write.
    Unwritable,
    /// The draft failed in one run and not in another, because it goes by an
    /// order that is not fixed or by a value that is new in every run.
    Varies,
}

/// What one worker found, and whether that leaves something to ask another.
#[derive(Serialize, Deserialize)]
struct Answer {
    report: Report,
    /// One failed record can reject others of its group or file.
    grouped: bool,
    /// Of its file, also where no source has a correlation key.
    by_file: bool,
}

/// Run a draft as often as it takes to describe it. `launch` runs `evaluate`
/// in a process of its own and returns what that wrote.
///
/// The records of every table follow the report as newline-delimited JSON.
pub(crate) fn conduct(
    mut launch: impl FnMut(Pass) -> io::Result<Vec<u8>>,
) -> io::Result<Result<(Report, Vec<u8>), Refusal>> {
    let mut ask = |pass| -> io::Result<Result<(Answer, Vec<u8>), Refusal>> {
        // A worker that did not finish ran out of time or memory.
        let Ok(mut bytes) = launch(pass) else {
            return Ok(Err(Refusal::Limit));
        };
        let end = bytes.iter().position(|b| *b == b'\n');
        let records = end.map_or_else(Vec::new, |end| bytes.split_off(end + 1));
        let answer: Result<Answer, Refusal> = serde_json::from_slice(&bytes)?;
        Ok(answer.map(|answer| (answer, records)))
    };
    let (first, mut records) = match ask(Pass::Stages)? {
        Ok(found) => found,
        Err(refusal) => return Ok(Err(refusal)),
    };
    let mut report = first.report;
    let failed = report.failure.take();
    // Only a run of the draft as written tells whether it fails.
    let written = match ask(Pass::Written)? {
        Ok((written, _)) => written.report,
        Err(refusal) => return Ok(Err(refusal)),
    };
    // Nor does another tell which steps it comes to.
    settle(&mut report.stages, &written.stages);
    for (within, found) in report.within.iter_mut().zip(&written.within) {
        settle(&mut within.report.stages, &found.report.stages);
        within.report.failure.clone_from(&written.failure);
    }
    report.failure = written.failure;
    report.written = written.written.or(report.written);
    if first.grouped {
        let listed = match ask(Pass::Rejected)? {
            Ok((listed, _)) => listed.report,
            Err(refusal) => return Ok(Err(refusal)),
        };
        // An unfinished list says nothing about the records missing from it.
        if listed.failure.is_some() && report.failure.is_none() {
            return Ok(Err(if report.varies || report.by_time {
                Refusal::Varies
            } else {
                Refusal::Engine
            }));
        }
        // Records failed in the first run, which then left out whole groups,
        // and none failed in this one.
        if (report.varies || report.by_time) && listed.stops.is_empty() && !report.stops.is_empty()
        {
            return Ok(Err(Refusal::Varies));
        }
        report.stops = listed.stops;
        report.columns = listed.columns;
        report.files = listed.files;
        if !report.stops.is_empty() {
            let reached = match (&report.failure, &failed, first.by_file) {
                (None, None, false) => ask(Pass::Reached)?.ok(),
                _ => None,
            };
            let found = reached.and_then(|(reached, found)| {
                let calls = (written.stages.as_slice(), written.within.as_slice());
                follow(&report, &records, calls, reached.report, &found)
            });
            if let Some((reached, found)) = found {
                report.stages = reached.stages;
                report.tables = reached.tables;
                report.known = reached.known;
                report.within = reached.within;
                report.held = reached.held;
                records = found;
            } else {
                report.together = true;
                report.stages.clear();
                report.tables.clear();
                report.within.clear();
                records.clear();
            }
        }
    }
    // Only the run with attached outputs failed. What they hold is incomplete
    // and must not be counted.
    if let Some(why) = failed
        && report.failure.is_none()
        && !report.together
    {
        return Ok(Err(if why.contains(NOT_JSON) || why.contains(NOT_BESIDE) {
            Refusal::Unwritable
        } else if report.varies || report.by_time {
            Refusal::Varies
        } else {
            Refusal::Engine
        }));
    }
    Ok(Ok((report, records)))
}

/// The records of a run without the correlation keys, with those marked that the
/// draft holds back. Nothing if the two runs differ in any other way.
fn follow(
    report: &Report,
    records: &[u8],
    (written, within): (&[Stage], &[Within]),
    mut reached: Report,
    found: &[u8],
) -> Option<(Report, Vec<u8>)> {
    // Being too large is a reason of the whole group, which no single record of
    // it has.
    let crowded = |stop: &Stop| stop.reason == "group_size_exceeded";
    let outputs = |stages: &[Stage]| -> Vec<Vec<Option<usize>>> {
        let tables = |s: &Stage| s.outputs.iter().map(|o| o.table).collect();
        stages.iter().map(tables).collect()
    };
    if reached.failure.is_some()
        || report.stops.iter().any(crowded)
        || !held::alike(&report.stops, &reached.stops)
        || report.known != reached.known
        || outputs(&report.stages) != outputs(&reached.stages)
    {
        return None;
    }
    // The tables of the calls follow those of the pipeline.
    fn cut<'a>(lengths: &[u64], mut bytes: &'a [u8]) -> Option<(Vec<&'a [u8]>, &'a [u8])> {
        let mut tables = vec![];
        for length in lengths {
            let (table, rest) = bytes.split_at_checked(*length as usize)?;
            tables.push(table);
            bytes = rest;
        }
        Some((tables, bytes))
    }
    let (kept, _) = cut(&report.tables, records)?;
    let (all, calls) = cut(&reached.tables, found)?;
    let compared = held::compare(&reached.stages, &all, &kept)?;
    reached.tables = compared.tables.iter().map(|t| t.len() as u64).collect();
    reached.held = compared.held;
    settle(&mut reached.stages, written);
    for (within, found) in reached.within.iter_mut().zip(within) {
        settle(&mut within.report.stages, &found.report.stages);
    }
    let mut records = compared.tables.concat();
    records.extend_from_slice(calls);
    Some((reached, records))
}

/// Take the states of the draft as written. A step that was done there and not
/// here has only a part of its records here, and nothing says how large a part.
fn settle(stages: &mut [Stage], found: &[Stage]) {
    for (stage, found) in stages.iter_mut().zip(found) {
        if found.state == State::Finished && stage.state != State::Finished {
            stage.forget();
        }
        stage.state = found.state;
    }
}

/// Run in the single-use worker. The header is one JSON line and the tables
/// follow it as newline-delimited JSON.
pub(crate) fn evaluate(pass: Pass, request: &Request, root: &Path, out: File) -> io::Result<()> {
    evaluate_within(MAX_RECORDS, pass, request, root, out)
}

/// As `evaluate`, keeping at most this many bytes of records.
pub(crate) fn evaluate_within(
    most: u64,
    pass: Pass,
    request: &Request,
    root: &Path,
    out: File,
) -> io::Result<()> {
    let watched = root.to_owned();
    std::thread::spawn(move || watch(&watched));
    // Messages can name files in the private directory. Show them as a real
    // run would, relative to the pipeline.
    let place = format!("{}/", root.display());
    let relative = |text: String| outside(&text.replace(&place, "./"));
    // Release builds abort on a panic, so it cannot be caught. Nothing has been
    // written yet, because the engine runs before the answer starts.
    let fault = out.try_clone()?;
    std::panic::set_hook(Box::new(move |_| {
        let told = serde_json::to_writer(&fault, &Err::<Answer, _>(Refusal::Engine));
        std::process::exit(i32::from(told.is_err()));
    }));
    let outcome = run(most, pass, request, root)
        .map(|(mut answer, tables)| {
            answer.report.failure = answer.report.failure.map(relative);
            (answer, tables)
        })
        .map_err(|refusal| match refusal {
            Refusal::Invalid(why) => Refusal::Invalid(relative(why)),
            other => other,
        });
    let _ = std::panic::take_hook();
    let mut out = BufWriter::new(out);
    match outcome {
        Ok((answer, tables)) => {
            let inputs = answer.report.inputs.iter();
            let places: Vec<_> = inputs.flat_map(|i| i.files.clone()).collect();
            let answer = serde_json::to_string(&Ok::<_, Refusal>(answer))?;
            let answer = outside_json(&answer).into_bytes();
            out.write_all(&shown(answer, &places))?;
            out.write_all(b"\n")?;
            for table in tables {
                out.write_all(&table)?;
            }
        }
        Err(refusal) => {
            let refusal = serde_json::to_string(&Err::<Answer, _>(refusal))?;
            out.write_all(outside_json(&refusal).as_bytes())?;
        }
    }
    out.flush()
}

/// Stop this worker once its directory holds too much. The engine limits only
/// its own temporary files. A worker that stops early is read as one that
/// needed more than a test may use.
fn watch(root: &Path) {
    fn used(folder: &Path, files: &mut usize) -> u64 {
        use std::os::unix::fs::MetadataExt;
        let entries = std::fs::read_dir(folder).into_iter().flatten().flatten();
        entries
            .map(|entry| {
                *files += 1;
                match entry.metadata() {
                    Ok(about) if about.is_dir() => used(&entry.path(), files),
                    Ok(about) => about.blocks() * 512,
                    // It is gone again.
                    Err(_) => 0,
                }
            })
            .sum()
    }
    loop {
        let mut files = 0;
        if used(root, &mut files) > MAX_SPILL || files > MAX_FILES {
            std::process::exit(1);
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
}

type Outcome = Result<(Answer, Vec<Vec<u8>>), Refusal>;

fn run(most: u64, pass: Pass, request: &Request, root: &Path) -> Outcome {
    // The command line fills these in before it reads the text, also in comments.
    if request.text.contains("${") {
        return Err(Refusal::External {
            stage: None,
            needs: Needs::Environment,
        });
    }
    let channel = request.channel.as_ref();
    let (mut config, resolution) =
        super::channels::open_draft(&request.text, &request.schemas, root, channel).map_err(
            |problem| match problem {
                Unread::Draft(message) => Refusal::Invalid(message),
                Unread::Schema(problem) => Refusal::Schema(problem),
                Unread::Channel(flaw) => Refusal::Channel(flaw.message),
            },
        )?;
    super::elsewhere::move_in(&mut config);
    if let Some((stage, needs)) = klinx_core::snapshot::needs_beside_shared(&request.text, &config)
    {
        return Err(Refusal::External {
            stage: stage.map(str::to_owned),
            needs,
        });
    }
    if request.text.contains(TAP) {
        return Err(Refusal::Invalid(format!(
            "Names starting with {TAP} are reserved for test runs."
        )));
    }
    let shared = super::shared::put(&request.text, &config, &request.schemas, root)
        .map_err(Refusal::Shared)?;
    if let Some((path, _)) = shared.files.iter().find(|(_, f)| f.text.contains(TAP)) {
        return Err(Refusal::Invalid(format!(
            "{path} uses a name starting with {TAP}, which is reserved for test runs."
        )));
    }
    let context = CompileContext::new(root);
    let channel = request.channel.as_ref().map(|channel| channel.id.as_str());
    ready(&mut config, channel).map_err(Refusal::Invalid)?;
    let compile = |config: &PipelineConfig| {
        config
            .compile(&context)
            .map_err(|all| Refusal::Invalid(messages(&all)))
    };
    // Checked with the paths it names, which the stand-ins then replace.
    let mut plan = compile(&config)?;
    let vars = (resolution.as_ref())
        .map(|resolution| super::channels::settle(resolution, &mut plan, &config))
        .transpose()
        .map_err(Refusal::Channel)?
        .unwrap_or_default();
    let inside = shared.files.values().flat_map(|file| &file.nodes);
    if let Some(node) = (config.nodes.iter().chain(inside)).find(|n| reads_source_count(n)) {
        return Err(Refusal::SourceCount(node.value.name().to_owned()));
    }
    if let Some(stage) = config.nodes.iter().find_map(|n| misnamed(&n.value)) {
        return Err(Refusal::Names(stage.to_owned()));
    }
    let (texts, inputs) = use_own_files(&mut config, &request.inputs, root)?;
    let (mut stages, mut bodies) = inside::stages(&config, &shared);
    let aging = files::aging(&request.text);
    for stage in &mut stages {
        stage.by_time = stage.kind == Kind::Source && aging.contains(&stage.name);
    }
    let mut flat = inside::Flat::new(&config, &stages, &bodies);
    trace(&flat.nodes, &mut flat.stages);
    let varies = varies(&config, &flat.stages);
    let places = Places::new(&flat.stages);
    flat.tell(&mut stages, &mut bodies);
    let by_time = stages.iter().any(|s| s.by_time);
    let written = compile(&config)?;
    let data = Data {
        most,
        per_file: per_file(&written),
        texts,
        vars,
        root,
    };
    let mut tables: Vec<Shared> = vec![];
    let mut known = vec![];
    let (wrote, found, mut heard) = match pass {
        Pass::Written => data.run(&written, &config, &[], &bodies)?,
        Pass::Rejected => {
            // Listing every rejected record changes no decision about them.
            // The limits are left out, because one would end the list early.
            let mut listed = config.clone();
            list_all(&mut listed);
            lift_limits(&mut listed);
            data.run(&compile(&listed)?, &listed, &[], &[])?
        }
        Pass::Stages | Pass::Reached => {
            let config = match pass {
                Pass::Reached => held::without_keys(&config),
                _ => config.clone(),
            };
            // Try every attachment together. One the planner rejects must not
            // cost the others, so only then is each checked on its own.
            let mut taps = attachments(&stages);
            for tap in &mut taps {
                tap.decimals = decimals(&written, &stages[tap.stage].name);
                tap.fields = fields(&written, &stages[tap.stage].name);
            }
            if attach(&config, &stages, &taps)
                .and_then(|c| c.compile(&context).ok())
                .is_none()
            {
                let fits = |taps: &[Tap]| {
                    attach(&config, &stages, taps).is_some_and(|c| c.compile(&context).is_ok())
                };
                taps.retain_mut(|tap| {
                    fits(std::slice::from_ref(tap)) || {
                        tap.decimals.clear();
                        fits(std::slice::from_ref(tap))
                    }
                });
            }
            for (index, tap) in taps.iter().enumerate() {
                let stage = &mut stages[tap.stage];
                if tap.matched {
                    stage.matched = Some(index);
                } else {
                    stage.outputs[tap.output].table = Some(index);
                }
            }
            let tapped = attach(&config, &stages, &taps).ok_or_else(|| {
                Refusal::Invalid("The test outputs could not be attached.".into())
            })?;
            tables = taps.iter().map(|_| Shared::default()).collect();
            known = taps.into_iter().map(|t| t.fields).collect();
            data.run(&compile(&tapped)?, &tapped, &tables, &bodies)?
        }
    };
    let errors = Errors::read(&found, &places);
    heard.settle(&mut stages, &[]);
    if wrote.is_err() {
        heard.doubt(&mut stages);
    }
    let by_file = config.nodes.iter().any(|n| match &n.value {
        PipelineNode::Source { config, .. } => {
            config.source.dlq_granularity == DlqGranularity::Document
        }
        _ => false,
    });
    let keys = held::keys(&config);
    let grouped = by_file || !keys.is_empty();
    let places: Vec<_> = inputs.iter().flat_map(|i| i.files.clone()).collect();
    let tables = tables.iter().map(|t| shown(take(t), &places));
    let mut tables: Vec<Vec<u8>> = tables.collect();
    let lines = |t: &Vec<u8>| t.iter().filter(|b| **b == b'\n').count() as u64;
    let attached: u64 = tables.iter().map(lines).sum();
    let written = wrote.as_ref().ok().and_then(|n| n.checked_sub(attached));
    let failure = wrote.err();
    let mut report = Report {
        stops: errors.stops,
        columns: errors.columns,
        files: errors.files,
        stages,
        inputs,
        tables: tables.iter().map(|t| t.len() as u64).collect(),
        known,
        written,
        together: false,
        varies,
        by_time,
        failure,
        within: vec![],
        keys,
        held: vec![],
    };
    for body in bodies {
        let (mut within, given) = heard.report(body, &report);
        for table in given {
            let table = shown(table, &places);
            within.report.tables.push(table.len() as u64);
            tables.push(table);
        }
        report.within.push(within);
    }
    let answer = Answer {
        report,
        grouped,
        by_file,
    };
    Ok((answer, tables))
}

/// The run ended for want of memory or disk space. That says more about the
/// worker, which also holds the files and the results, than about the draft.
fn exhausted(error: &PipelineError) -> bool {
    match error {
        PipelineError::MemoryBudgetExceeded { .. }
        | PipelineError::UnsatisfiableMemoryBudget { .. }
        | PipelineError::SpillCapExceeded { .. }
        | PipelineError::Spill(_) => true,
        PipelineError::Io(e) => matches!(
            e.kind(),
            io::ErrorKind::StorageFull | io::ErrorKind::OutOfMemory
        ),
        PipelineError::Multiple(all) => all.iter().any(exhausted),
        PipelineError::CompositionBodyError { inner, .. } => exhausted(inner),
        _ => false,
    }
}

/// Report every rejected record, with its reason and fields, wherever the
/// draft leaves some of that out. None of it affects what is rejected.
fn list_all(config: &mut PipelineConfig) {
    // A run that stops at the first failure still lists some records, such as
    // those too late for their time window.
    let dlq = config.error_handling.dlq.get_or_insert(DlqConfig {
        path: None,
        include_reason: None,
        include_source_row: None,
        max_rate: None,
        min_records: None,
        per_source: BTreeMap::new(),
    });
    dlq.path.get_or_insert_with(|| UNLISTED.into());
    dlq.include_reason = Some(true);
    dlq.include_source_row = Some(true);
}

struct Data<'a> {
    most: u64,
    /// Outputs with a file for each source file, and the source that has them.
    per_file: HashMap<String, Option<String>>,
    texts: Texts<'a>,
    /// What a channel sets.
    vars: clinker_channel::ChannelOverlayResult,
    root: &'a Path,
}

impl Data<'_> {
    /// Run a plan. Returns why it failed or else how many records it wrote,
    /// and its rejected records.
    fn run(
        &self,
        plan: &clinker_plan::plan::CompiledPlan,
        config: &PipelineConfig,
        tables: &[Shared],
        bodies: &[inside::Body<'_>],
    ) -> Result<(Result<u64, String>, Found, inside::Heard), Refusal> {
        let mut readers: clinker_exec::executor::SourceReaders = HashMap::new();
        for (source, texts) in &self.texts {
            let slot = |(path, bytes): &(String, Cow<'_, [u8]>)| {
                let text = Cursor::new(bytes.to_vec());
                // Rules can read the name of the file, as `$source.file`.
                FileSlot::new(PathBuf::from(path), Box::new(text))
            };
            let slots = texts.iter().map(slot).collect();
            readers.insert(source.clone(), SourceInput::Files(slots));
        }
        let budget = Arc::new(Mutex::new(self.most));
        let full = Arc::<AtomicBool>::default();
        let files = Files::default();
        let writers = match self.open(config, &files) {
            Ok(writers) => writers,
            Err(e) if exhausted(&e) => return Err(Refusal::Limit),
            Err(e) => return Ok((Err(e.to_string()), vec![], Default::default())),
        };
        let mut single = writers.single;
        for (index, rows) in tables.iter().enumerate() {
            let table = Table {
                rows: rows.clone(),
                left: budget.clone(),
                full: full.clone(),
            };
            single.insert(format!("{TAP}{index}_out"), Box::new(BufWriter::new(table)));
        }
        let rejected = Arc::<Mutex<Found>>::default();
        let watch = inside::Watch::new(bodies, !tables.is_empty(), budget, full.clone());
        let result = PipelineExecutor::run_plan_with_readers_writers(
            plan,
            readers,
            WriterRegistry {
                single,
                dlq_sink: Some(Arc::new(Rejected {
                    found: rejected.clone(),
                    full: full.clone(),
                    files: files.clone(),
                })),
                ..writers
            },
            &PipelineRunParams {
                execution_id: "test-run".into(),
                batch_id: "test-run".into(),
                static_vars: self.vars.static_vars.clone(),
                pipeline_vars: self.vars.pipeline_vars.clone(),
                source_vars: self.vars.source_vars.clone(),
                record_vars: self.vars.record_vars.clone(),
                step_observer: Some(watch.clone()),
                memory_test: MemoryTestOverrides::process(),
                // The service removes this directory even if it has to stop
                // the worker, which could not then clean up after itself.
                spill_root_dir: Some(self.root.to_owned()),
                spill_disk_cap_bytes: Some(MAX_SPILL),
                ..Default::default()
            },
        )
        .and_then(|report| files.finish(config).map(|()| report));
        if full.load(Ordering::Relaxed) || result.as_ref().is_err_and(exhausted) {
            return Err(Refusal::Limit);
        }
        let found = std::mem::take(&mut *rejected.lock().unwrap_or_else(|e| e.into_inner()));
        let wrote = result
            .map(|report| report.counters.records_written)
            .map_err(|e| e.to_string());
        Ok((wrote, found, watch.heard()))
    }

    /// Take the names of the outputs, as the command line does before a run.
    /// Their content is discarded.
    fn open(
        &self,
        config: &PipelineConfig,
        files: &Files,
    ) -> Result<WriterRegistry, PipelineError> {
        let mut result = WriterRegistry {
            output_staging: files.register.clone(),
            // The parts of split outputs are not needed after the run.
            auto_commit_staged: false,
            ..Default::default()
        };
        for (source, _) in self.texts.values().flatten() {
            // They exist where the pipeline runs, so an output can meet them.
            let source = inside(source);
            let source = Path::new(&*source);
            Files::inside(source)?;
            let _ = std::fs::create_dir_all(source.parent().unwrap_or(Path::new("")));
            let _ = File::create_new(source);
        }
        for path in errors_files(config) {
            Files::folder(Path::new(path))?;
            if names_folder(path) {
                let _ = std::fs::create_dir_all(path);
            }
        }
        let mut taken = vec![];
        for output in config.sink_configs() {
            if output.name.starts_with(TAP) {
                continue;
            }
            let mut paths = vec![];
            if let Some(source) = self.per_file.get(&output.name) {
                let named = source.as_ref().and_then(|name| self.texts.get(name));
                let (mut writers, mut places) = (HashMap::new(), HashMap::new());
                for (named, _) in named.into_iter().flatten() {
                    let stem = Path::new(named).file_stem().and_then(|s| s.to_str());
                    let path = output.render_runtime_path(stem.unwrap_or("source"), named)?;
                    // One that leads above is refused below, as in a real run.
                    let path = if at_top(&path) {
                        inside(&path).into_owned()
                    } else {
                        path
                    };
                    if paths.contains(&path) {
                        return Err(PipelineError::Config(ConfigError::Validation(format!(
                            "Output {:?} has the same path, {path}, for two source files.",
                            output.name
                        ))));
                    }
                    let key: Arc<str> = named.as_str().into();
                    let sink: Box<dyn Write + Send> = Box::new(io::sink());
                    writers.insert(key.clone(), sink);
                    places.insert(key, path.clone());
                    paths.push(path);
                }
                result.fan_out.insert(output.name.clone(), writers);
                result.fan_out_paths.insert(output.name.clone(), places);
            } else {
                let sink = Box::new(io::sink());
                result.single.insert(output.name.clone(), sink);
                paths.push(output.render_runtime_path("<merged>", "<merged>")?);
            }
            for path in paths {
                Files::folder(Path::new(&path))?;
                // The engine names each part of a split output when it starts
                // one.
                if output.split.is_none() {
                    taken.push((output, path));
                }
            }
        }
        for (output, path) in taken {
            let (policy, width) = (output.if_exists, output.unique_suffix_width);
            files.take(&output.name, Path::new(&path), policy, width)?;
        }
        Ok(result)
    }
}

/// The outputs that write a file for each source file, with the source those
/// files belong to. The command line finds that source by the same walk.
fn per_file(plan: &clinker_plan::plan::CompiledPlan) -> HashMap<String, Option<String>> {
    let dag = plan.dag();
    let source = |start| {
        let (mut at, mut from) = (start, None);
        loop {
            let mut near = dag
                .graph
                .neighbors_undirected(at)
                .filter(|next| Some(*next) != from);
            let next = match &dag.graph[at] {
                PlanNode::Source { name, .. } => return Some(name.clone()),
                PlanNode::Merge { .. } => return None,
                PlanNode::Combine { .. } => near.find(|next| {
                    dag.node_properties.get(next).is_some_and(|about| {
                        matches!(
                            about.partitioning.kind,
                            PartitioningKind::FilePartitioned { .. }
                        )
                    })
                }),
                _ => near.next(),
            }?;
            (at, from) = (next, Some(at));
        }
    };
    dag.graph
        .node_indices()
        .filter_map(|index| match &dag.graph[index] {
            PlanNode::Sink {
                name,
                resolved: Some(about),
                ..
            } if about.fan_out_per_source_file => Some((name.clone(), source(index))),
            _ => None,
        })
        .collect()
}

/// The names of the files a run writes. Two of them can turn out the same only
/// while it runs, so each is taken from the engine's own register, inside the
/// private directory. Nothing is moved to its final name.
#[derive(Clone, Default)]
struct Files {
    register: OutputStagingRegistry,
    taken: Arc<Mutex<Vec<PathBuf>>>,
}

impl Files {
    /// Refuse a path that leaves the private directory. A name can do so only
    /// once its tokens are filled in, so check it before anything is made.
    fn inside(path: &Path) -> Result<(), PipelineError> {
        validate_path(path, &std::env::current_dir()?, false)
            .map(drop)
            .map_err(|e| PipelineError::Config(ConfigError::Validation(e.message)))
    }

    /// Make the folder a file goes in, and the one that the command line keeps
    /// beside the files of a run. The engine reports what cannot be made.
    fn folder(path: &Path) -> Result<(), PipelineError> {
        Self::inside(path)?;
        let _ = std::fs::create_dir_all(Self::beside(path));
        Ok(())
    }

    fn beside(path: &Path) -> PathBuf {
        let folder = path.parent().unwrap_or(Path::new(""));
        folder.join(".clinker-attempts")
    }

    fn take(
        &self,
        name: &str,
        path: &Path,
        if_exists: IfExistsPolicy,
        width: u8,
    ) -> Result<(), PipelineError> {
        let (path, _) = self.register.stage_output(name, if_exists, false, |n| {
            Ok(match n {
                None => path.to_owned(),
                Some(n) => append_suffix_before_ext(
                    path,
                    &format!("-{n:0>width$}", width = usize::from(width)),
                ),
            })
        })?;
        Self::check(name, &path)?;
        self.taken
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(path);
        Ok(())
    }

    /// The command line keeps a list of its files, with limits of its own.
    fn check(name: &str, path: &Path) -> Result<(), PipelineError> {
        let invalid = |why| PipelineError::Config(ConfigError::Validation(why));
        let leaf = path.file_name().unwrap_or_default().to_string_lossy();
        let place = validate_path(path, &std::env::current_dir()?, path.is_absolute())
            .map_err(|e| invalid(e.message))?;
        let kind = ArtifactKind::Primary;
        ArtifactRegistration::new(kind, name, leaf, place, PromotionDisposition::Replace)
            .map(drop)
            .map_err(|e| invalid(e.to_string()))
    }

    /// Whether the command line can list this many files of one run.
    fn listed(count: usize) -> Result<(), PipelineError> {
        if count <= MANIFEST_MAX_ARTIFACTS {
            return Ok(());
        }
        Err(PipelineError::Config(ConfigError::Validation(format!(
            "The run writes {count} files, and one run can write {MANIFEST_MAX_ARTIFACTS} at most."
        ))))
    }

    /// Check what the command line does once the engine is done.
    fn finish(&self, config: &PipelineConfig) -> Result<(), PipelineError> {
        let invalid = |why| PipelineError::Config(ConfigError::Validation(why));
        let mut parts = vec![];
        for output in config.sink_configs() {
            let written = self.register.pending_paths(&output.name);
            if output.write_meta {
                for path in &written {
                    let about = format!("metadata sidecar for output {:?}", output.name);
                    let path = OutputSidecar::sidecar_path(path);
                    self.take(&about, &path, IfExistsPolicy::Overwrite, 0)?;
                }
            }
            if output.split.is_some() {
                for path in &written {
                    Self::check(&output.name, path)?;
                    // A naming rule can add a folder to the path of its output.
                    if !Self::beside(path).is_dir() {
                        return Err(invalid(format!(
                            "{} is in a folder that no output names.",
                            path.display()
                        )));
                    }
                }
                parts.extend(written);
            }
        }
        parts.extend_from_slice(&self.taken.lock().unwrap_or_else(|e| e.into_inner()));
        Self::listed(parts.len())?;
        match parts.iter().find(|path| path.is_dir()) {
            Some(path) => Err(invalid(format!(
                "{} is a folder, so no file can have that name.",
                path.display()
            ))),
            None => Ok(()),
        }
    }
}

fn messages(all: &[clinker_core_types::Diagnostic]) -> String {
    all.iter()
        .filter(|d| matches!(d.severity, clinker_core_types::Severity::Error))
        .map(|d| format!("{} {}", d.code, d.message))
        .collect::<Vec<_>>()
        .join("\n")
}

/// Name the output that each input reads, as the engine does. A stage that
/// reads a split by its bare name gets the branch it shares its name with, and
/// the same holds for the records a Cull removes. A name that is no output
/// stands for the main one, which a Route does not have.
fn settle_ports(stages: &mut [Stage]) {
    let outputs: HashMap<String, Vec<String>> = stages
        .iter()
        .map(|s| {
            let ports = s.outputs.iter().filter_map(|o| o.port.clone());
            (s.name.clone(), ports.collect())
        })
        .collect();
    for stage in stages {
        for input in &mut stage.inputs {
            let named = input.port.take().unwrap_or_else(|| stage.name.clone());
            let known = outputs.get(&input.stage);
            input.port = Some(named).filter(|n| known.is_some_and(|k| k.contains(n)));
        }
    }
}

/// A step that takes the records of nothing yet and has one output.
fn plain(name: &str) -> Stage {
    Stage {
        name: name.to_owned(),
        kind: Kind::Transform,
        inputs: vec![],
        outputs: vec![Output {
            port: None,
            table: None,
        }],
        group_by: vec![],
        leaves: Leaves::Unstated,
        selects: false,
        matched: None,
        keeps: false,
        sorts: vec![],
        varies: false,
        by_time: false,
        timed: vec![],
        stamps: vec![],
        state: State::Never,
        regroups: false,
        splits: false,
        ports: vec![],
        end: None,
        shuffles: false,
        relies: false,
        picks: false,
    }
}

fn stage(node: &PipelineNode) -> Stage {
    let read = |input: &NodeInput, lookup| match input {
        NodeInput::Single(name) => Input {
            stage: name.clone(),
            port: None,
            lookup,
        },
        NodeInput::Port { node, port } => Input {
            stage: node.clone(),
            port: Some(port.clone()),
            lookup,
        },
    };
    let mut result = plain(node.name());
    let named = |port: &String| Output {
        port: Some(port.clone()),
        table: None,
    };
    match node {
        PipelineNode::Source { .. } => result.kind = Kind::Source,
        PipelineNode::Transform { header, config } => {
            result.inputs = vec![read(&header.input.value, false)];
            let rule = rule(&config.cxl.source);
            result.selects = rule.is_some();
            result.leaves = rule.unwrap_or(Leaves::Unstated);
            result.relies = relies_on_order(&config.cxl.source);
        }
        PipelineNode::Aggregate { header, config } => {
            result.kind = Kind::Aggregate;
            result.inputs = vec![read(&header.input.value, false)];
            // A time window can put one record in several groups.
            if config.time_window.is_none() {
                result.group_by = config.group_by.clone();
            }
            // Windows that follow each other with gaps leave out what falls
            // between them.
            result.selects = config.time_window.is_some() || rule(&config.cxl.source).is_some();
            // Groups are kept in a hash table. Without any there is one total.
            result.shuffles = !config.group_by.is_empty() || config.time_window.is_some();
            // Whether a record is too late for its window depends on the others.
            result.relies = config.time_window.is_some() || relies_on_order(&config.cxl.source);
        }
        PipelineNode::Route { header, config } => {
            result.kind = Kind::Route;
            result.inputs = vec![read(&header.input.value, false)];
            result.outputs = config
                .conditions
                .keys()
                .chain(std::iter::once(&config.default))
                .map(named)
                .collect();
        }
        PipelineNode::Merge { header, config } => {
            result.kind = Kind::Merge;
            // Without a seed, whichever source is read first goes first.
            result.shuffles =
                config.mode == MergeMode::Interleave && config.interleave_seed.is_none();
            result.inputs = header
                .inputs
                .iter()
                .map(|i| read(&i.value, false))
                .collect();
        }
        PipelineNode::Combine { header, config } => {
            result.kind = Kind::Combine;
            let driver = config
                .drive
                .as_ref()
                .or_else(|| header.input.keys().next())
                .cloned();
            result.inputs = header
                .input
                .iter()
                .map(|(name, i)| read(&i.value, Some(name) != driver.as_ref()))
                .collect();
            let rule = rule(&config.cxl.source);
            result.selects = rule.is_some();
            result.keeps = config.on_miss == OnMiss::NullFields;
            // `on_miss` applies to the last look-up of several. A record that
            // finds nothing in an earlier one is left out whatever it says.
            let several = header.input.len() > 2;
            result.leaves = match (rule, config.on_miss) {
                (None, OnMiss::Skip) => Leaves::NoMatch,
                (None, _) if several => Leaves::NoMatch,
                (None, _) => Leaves::Unstated,
                (Some(_), OnMiss::Skip) => Leaves::Unstated,
                (Some(rule), _) => rule,
            };
            result.relies = relies_on_order(&config.cxl.source);
            result.picks = config.match_mode != MatchMode::All;
        }
        PipelineNode::Sink { header, config } => {
            result.kind = Kind::Sink;
            result.sorts = drops(&config.sink);
            result.inputs = vec![read(&header.input.value, false)];
            result.outputs.clear();
        }
        PipelineNode::Reshape { header, config } => {
            result.kind = Kind::Reshape;
            result.relies = config.rules.iter().any(|rule| {
                let set = rule.mutate.iter().flat_map(|m| m.set.values());
                let made = rule.synthesize.iter().flat_map(|s| s.overrides.values());
                std::iter::once(&rule.when)
                    .chain(set)
                    .chain(made)
                    .any(|cxl| relies_on_order(&cxl.source))
            });
            result.inputs = vec![read(&header.input.value, false)];
        }
        PipelineNode::Cull { header, config } => {
            result.kind = Kind::Cull;
            result.inputs = vec![read(&header.input.value, false)];
            result.outputs.push(named(&config.removed_to));
            result.relies = config
                .rules
                .iter()
                .any(|rule| relies_on_order(&rule.drop_group_when.source));
        }
        PipelineNode::Envelope { header, .. } => {
            result.kind = Kind::Envelope;
            let body = read(&header.body.value, false);
            let framing = header.header.iter().chain(&header.trailer);
            result.inputs = std::iter::once(body)
                .chain(framing.map(|i| read(&i.value, true)))
                .collect();
        }
        // What it does is up to its file. See `inside::stages`.
        PipelineNode::Composition { .. } => {}
    }
    result
}

/// What can differ between two runs in the variables that a step sets before
/// the others start (`phase: init`). Any step can read those, wherever it is.
#[derive(Default)]
struct Early {
    /// Set by the order of records, or by a step that varies itself.
    varies: HashSet<String>,
    /// Set from what is new in every run, or by records that it decides.
    timed: HashSet<String>,
}

/// Mark the stages whose records or values can differ between two runs over
/// the same data, by the order the engine gives them or by what is new in every run.
fn trace(nodes: &[Option<&Spanned<PipelineNode>>], stages: &mut [Stage]) {
    let mut early = Early::default();
    // A step that sets such a variable can read another one.
    loop {
        let found = trace_with(nodes, stages, &early);
        if found.varies.is_subset(&early.varies) && found.timed.is_subset(&early.timed) {
            return;
        }
        early.varies.extend(found.varies);
        early.timed.extend(found.timed);
    }
}

/// As `trace`, with what is known of the variables set early. Returns what
/// the steps that set them then make of them.
fn trace_with(
    nodes: &[Option<&Spanned<PipelineNode>>],
    stages: &mut [Stage],
    early: &Early,
) -> Early {
    struct Leaving {
        loose: bool,
        varies: bool,
        by_time: bool,
        timed: HashSet<String>,
    }
    let mut found = Early::default();
    let mut known: HashMap<String, Leaving> = HashMap::new();
    // Stages may be declared in any order. Each is read after its inputs.
    for _ in 0..stages.len() {
        for (stage, node) in stages.iter_mut().zip(nodes) {
            if known.contains_key(&stage.name)
                || stage.inputs.iter().any(|i| !known.contains_key(&i.stage))
            {
                continue;
            }
            let before = |i: &Input| &known[&i.stage];
            // A looked-up record counts as well: it decides what matches.
            let any = |of: fn(&Leaving) -> bool| stage.inputs.iter().any(|i| of(before(i)));
            // A document has one header at most, in whatever order they arrive.
            let framed = |i: &Input| stage.kind == Kind::Envelope && i.lookup;
            let loose = stage.inputs.iter().any(|i| !framed(i) && before(i).loose);
            let picks = stage.picks && stage.inputs.iter().any(|i| i.lookup && before(i).loose);
            let variables = node.map(shared_reads).unwrap_or_default();
            stage.varies = any(|l| l.varies)
                || (loose && stage.relies)
                || picks
                || !variables.is_disjoint(&early.varies);
            // Of a header record, only what it says of its document goes on.
            let arriving = stage.inputs.iter().flat_map(|i| {
                let fields = before(i).timed.iter();
                fields.filter(move |f| !framed(i) || f.starts_with("$doc."))
            });
            let arriving: HashSet<String> = arriving.cloned().collect();
            // Known to this stage alone: a later one that reads it says so.
            let read = variables.intersection(&early.timed).cloned();
            let given: HashSet<String> = read.chain(arriving.iter().cloned()).collect();
            // A step names others of its own file only.
            let around = stage.name.rfind('.').map_or("", |i| &stage.name[..=i]);
            let of = |name: &str| known.get(&format!("{around}{name}")).map(|l| &l.timed);
            let own = node.map_or_else(Timed::default, |node| by_time(&node.value, &given, of));
            // A source is marked before, if it goes by the age of its files.
            stage.by_time |= any(|l| l.by_time) || own.decides;
            if let Some(PipelineNode::Transform { config, .. }) = node.map(|node| &node.value)
                && config.phase == Phase::Init
            {
                let set = |all: &HashSet<String>, or: bool| {
                    let names = own.sets.iter().chain(&own.clears);
                    names
                        .filter(|n| n.starts_with("$pipeline.") || n.starts_with("$source."))
                        .filter(|n| or || all.contains(*n))
                        .cloned()
                        .collect::<Vec<_>>()
                };
                found.varies.extend(set(&HashSet::new(), stage.varies));
                found.timed.extend(set(&own.sets, stage.by_time));
            }
            let kept = arriving.into_iter().filter(|f| !own.clears.contains(f));
            let timed: HashSet<String> = kept.chain(own.sets.iter().cloned()).collect();
            let fields = |all: &HashSet<String>| {
                let mut all: Vec<_> = all
                    .iter()
                    .filter(|f| !f.starts_with('$'))
                    .cloned()
                    .collect();
                all.sort();
                all
            };
            stage.timed = fields(&timed);
            stage.stamps = fields(&own.sets);
            let leaving = Leaving {
                loose: loose || stage.shuffles,
                varies: stage.varies,
                by_time: stage.by_time,
                timed,
            };
            known.insert(stage.name.clone(), leaving);
        }
    }
    found
}

/// What a stage makes of the time and the ids of the run, when these fields of
/// the records that reach it hold one. `of` gives the ones that leave a stage.
fn by_time<'a>(
    node: &PipelineNode,
    arriving: &HashSet<String>,
    of: impl Fn(&str) -> Option<&'a HashSet<String>>,
) -> Timed {
    let mut all = Timed::default();
    let holds = |fields: &[String]| fields.iter().any(|f| arriving.contains(f));
    match node {
        PipelineNode::Transform { config, .. } => all = timed(&config.cxl.source, arriving),
        PipelineNode::Aggregate { config, .. } => {
            all = timed(&config.cxl.source, arriving);
            all.decides |= holds(&config.group_by);
            // A window goes by a time field that its source names.
            all.decides |= config.time_window.is_some() && !arriving.is_empty();
        }
        PipelineNode::Route { config, .. } => {
            let mut conditions = config.conditions.values();
            all.decides = conditions.any(|c| decides(&c.source, arriving));
        }
        PipelineNode::Combine { header, config } => {
            let mut known = arriving.clone();
            for (name, input) in &header.input {
                let (NodeInput::Single(from) | NodeInput::Port { node: from, .. }) = &input.value;
                if of(from).is_some_and(|fields| !fields.is_empty()) {
                    known.insert(format!("{name}.*"));
                }
            }
            all = timed(&config.cxl.source, &known);
            if config.match_mode == MatchMode::Collect {
                // Whole records become a list, in a field named after their input.
                let lists = header.input.keys();
                let late = lists.filter(|name| known.contains(&format!("{name}.*")));
                all.sets.extend(late.cloned());
            }
            all.decides |= decides(&config.where_expr.source, &known);
        }
        PipelineNode::Reshape { config, .. } => {
            all.decides = holds(&config.partition_by);
            for rule in &config.rules {
                all.decides |= decides(&rule.when.source, arriving);
                all.decides |= (rule.synthesize.iter().flat_map(|s| s.overrides.values()))
                    .chain(rule.mutate.iter().flat_map(|m| m.set.values()))
                    .any(|c| value(&c.source, arriving).decides);
                let set = rule.mutate.iter().flat_map(|m| &m.set);
                let made = rule.synthesize.iter().flat_map(|s| &s.overrides);
                let late = set
                    .chain(made)
                    .filter(|(_, c)| !value(&c.source, arriving).sets.is_empty());
                all.sets.extend(late.map(|(field, _)| field.clone()));
            }
        }
        PipelineNode::Cull { config, .. } => {
            all.decides = holds(&config.partition_by)
                || (config.rules.iter()).any(|r| decides(&r.drop_group_when.source, arriving));
        }
        PipelineNode::Envelope { config, .. } => {
            for (section, fields) in config.header.iter().chain(&config.footer) {
                let mut values = fields.values();
                all.decides |= values.any(|c| value(&c.source, arriving).decides);
                let late =
                    (fields.iter()).filter(|(_, c)| !value(&c.source, arriving).sets.is_empty());
                all.sets
                    .extend(late.map(|(field, _)| format!("$doc.{section}.{field}")));
            }
        }
        PipelineNode::Source { .. }
        | PipelineNode::Merge { .. }
        | PipelineNode::Composition { .. } => {}
        PipelineNode::Sink { config, .. } => {
            // A record without a value to sort by can be left out, and a group
            // that is too large can end the run.
            let split = config.sink.split.as_ref();
            let grouped = split.filter(|s| s.oversize_group == SplitOversizeGroupPolicy::Error);
            let key = grouped.and_then(|s| s.group_key.as_ref());
            all.decides = holds(&drops(&config.sink)) || key.is_some_and(|k| arriving.contains(k));
        }
    }
    all
}

/// What a single value makes of them, as a field of its own.
fn value(cxl: &str, known: &HashSet<String>) -> Timed {
    timed(&format!("emit value = {cxl}"), known)
}

/// The fields an output sorts by that leave out records without a value.
fn drops(sink: &SinkConfig) -> Vec<String> {
    let sorts = sink.sort_order.iter().flatten();
    sorts
        .filter_map(|sort| match sort {
            SortFieldSpec::Full(sort) if sort.null_order == Some(NullOrder::Drop) => {
                Some(sort.field.clone())
            }
            _ => None,
        })
        .collect()
}

/// Whether the result of a single condition goes by them.
fn decides(cxl: &str, known: &HashSet<String>) -> bool {
    timed(&format!("filter {cxl}"), known).decides
}

/// Whether two runs over the same data can reject other records, or one fail
/// and the other finish.
fn varies(config: &PipelineConfig, stages: &[Stage]) -> bool {
    let loose = |from: &str| {
        let mut reached = vec![from];
        let mut at = 0;
        while let Some(name) = reached.get(at).copied() {
            at += 1;
            let Some(stage) = stages.iter().find(|s| s.name == name) else {
                continue;
            };
            if stage.shuffles {
                return true;
            }
            for input in &stage.inputs {
                if !reached.contains(&input.stage.as_str()) {
                    reached.push(&input.stage);
                }
            }
        }
        false
    };
    let handling = &config.error_handling;
    let limited = handling.type_error_threshold.is_some()
        || handling.dlq.as_ref().is_some_and(|dlq| {
            dlq.max_rate.is_some() || dlq.per_source.values().any(|s| s.max_rate.is_some())
        });
    stages.iter().any(|s| s.varies)
        // The engine compares the errors so far with the records read so far,
        // and a merge that reads its sources at once decides how many that is.
        || (limited && stages.iter().any(|s| s.kind == Kind::Merge && s.shuffles))
        // Only records of a group that follow each other count as one.
        || config.sink_configs().any(|sink| {
            let split = sink.split.as_ref();
            split.is_some_and(|s| {
                s.group_key.is_some() && s.oversize_group == SplitOversizeGroupPolicy::Error
            }) && loose(&sink.name)
        })
}

struct Tap {
    stage: usize,
    output: usize,
    /// Reads a copy of a lookup that keeps only matched records.
    matched: bool,
    from: String,
    /// Fields that can hold infinity.
    decimals: Vec<String>,
    /// Every field the stage is known to give.
    fields: Vec<String>,
}

/// The fields of a stage that can hold infinity or a result that is not a
/// number, such as a total divided by zero. JSON has no such numbers. Only
/// names that an expression can use as they are.
fn decimals(plan: &clinker_plan::plan::CompiledPlan, stage: &str) -> Vec<String> {
    let plain = |name: &str| {
        name.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_')
            && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
    };
    plan.output_row(stage)
        .into_iter()
        .flat_map(|row| row.fields())
        .filter(|(name, kind)| {
            let kind = klinx_core::pipeline_view::compact_type(kind);
            ["float", "numeric", "any"].contains(&kind.trim_end_matches('?')) && plain(&name.name)
        })
        .map(|(name, _)| name.name.to_string())
        .collect()
}

/// The fields that the plan knows a stage to give, without the engine's own.
fn fields(plan: &clinker_plan::plan::CompiledPlan, stage: &str) -> Vec<String> {
    (plan.output_row(stage).into_iter())
        .flat_map(|row| row.fields())
        .map(|(name, _)| name.name.to_string())
        .filter(|name| !name.starts_with('$'))
        .collect()
}

/// List fields for an output so that it writes each name as it is. The JSON
/// output would make a group `a` with a field `b` of a field `a.b`, and could
/// not write it next to a field `a`.
fn whole(fields: &[String]) -> Option<String> {
    let mut list = String::new();
    for name in fields {
        let written = name.replace('\\', r"\\").replace('.', r"\.");
        let name = serde_json::to_string(name).ok()?;
        let written = serde_json::to_string(&written).ok()?;
        list.push_str(&if name == written {
            format!("        - {name}\n")
        } else {
            format!("        - {{ {written}: {name} }}\n")
        });
    }
    Some(list)
}

fn attachments(stages: &[Stage]) -> Vec<Tap> {
    let mut taps = vec![];
    for (index, stage) in stages.iter().enumerate() {
        for (output, port) in stage.outputs.iter().enumerate() {
            // See `inside::call`.
            if stage.kind == Kind::Composition && port.port.is_some() {
                continue;
            }
            taps.push(Tap {
                stage: index,
                output,
                matched: false,
                from: match &port.port {
                    Some(port) => format!("{}.{port}", stage.name),
                    None => stage.name.clone(),
                },
                decimals: vec![],
                fields: vec![],
            });
        }
        // The engine looks several inputs up one after the other, so a record can
        // find some of them. Then there is no one answer to whether it matched.
        if stage.kind == Kind::Combine && stage.inputs.iter().filter(|i| i.lookup).count() == 1 {
            taps.push(Tap {
                stage: index,
                output: 0,
                matched: true,
                from: format!("{TAP}copy_{index}"),
                decimals: vec![],
                fields: vec![],
            });
        }
    }
    taps
}

/// The name of a source or output whose `config` gives another one.
fn misnamed(node: &PipelineNode) -> Option<&str> {
    let within = match node {
        PipelineNode::Source { config, .. } => &config.source.name,
        PipelineNode::Sink { config, .. } => &config.sink.name,
        _ => return None,
    };
    (within != node.name()).then(|| node.name())
}

/// What the command line does and checks before it runs a pipeline, and the
/// engine leaves to its caller. The attached outputs would hide some of it.
fn ready(config: &mut PipelineConfig, channel: Option<&str>) -> Result<(), String> {
    super::outputs(config, channel)?;
    for output in config.sink_configs() {
        let name = Path::new(&output.path).file_name().map_or(0, |n| n.len());
        let parts = output.split.as_ref().map_or(0, |s| s.naming.len());
        if name + parts > MAX_NAME {
            return Err(format!(
                "The file name of output {:?} is longer than a test run can use.",
                output.name
            ));
        }
    }
    let long = |path: &String| {
        Path::new(path)
            .file_name()
            .is_some_and(|n| n.len() > MAX_NAME)
    };
    if errors_files(config).any(long) {
        return Err("The name of an errors file is longer than a test run can use.".into());
    }
    Ok(())
}

fn errors_files(config: &PipelineConfig) -> impl Iterator<Item = &String> {
    config.error_handling.dlq.iter().flat_map(|d| {
        let each = d.per_source.values().filter_map(|s| s.path.as_ref());
        d.path.iter().chain(each)
    })
}

fn attach(original: &PipelineConfig, stages: &[Stage], taps: &[Tap]) -> Option<PipelineConfig> {
    // Names come from the parsed draft. Serialize them as JSON strings, which
    // YAML also accepts, so no name can add syntax of its own.
    let mut extra = String::from("pipeline: { name: t }\nnodes:\n");
    for (index, tap) in taps.iter().enumerate() {
        let from = serde_json::to_string(&tap.from).ok()?;
        // Written as text, which is what a CSV output of the engine writes.
        let guards: String = tap
            .decimals
            .iter()
            .map(|f| {
                let is = |text| format!("{f}.to_string() == \"{text}\"");
                let odd = ["inf", "-inf", "NaN"].map(is).join(" or ");
                format!("        emit {f} = if {odd} then {f}.to_string() else {f}\n")
            })
            .collect();
        // Of a copy, only which records are in it matters.
        let (all, listed) = if tap.matched {
            (false, whole(&[ROW.into(), ORIGIN.into()])?)
        } else if tap.fields.iter().any(|f| f.contains(['.', '\\'])) {
            (true, whole(&tap.fields)?)
        } else {
            (true, String::new())
        };
        let mapping = if listed.is_empty() {
            ""
        } else {
            "      mapping:\n"
        };
        extra.push_str(&format!(
            "  - type: transform\n    name: {TAP}{index}\n    input: {from}\n    config:\n      cxl: |\n{guards}        emit {ROW} = $source.row\n        emit {ORIGIN} = $source.name\n  - type: sink\n    name: {TAP}{index}_out\n    input: {TAP}{index}\n    config:\n      name: {TAP}{index}_out\n      type: json\n      path: ./{TAP}{index}.ndjson\n      include_unmapped: {all}\n      preserve_nulls: true\n      options: {{ format: ndjson }}\n{mapping}{listed}"
        ));
    }
    let extra: PipelineConfig = clinker_plan::yaml::from_str(&extra).ok()?;
    let mut config = original.clone();
    for tap in taps.iter().filter(|t| t.matched) {
        let mut copy = original.nodes[tap.stage].clone();
        if let PipelineNode::Combine { header, config } = &mut copy.value {
            header.name.clone_from(&tap.from);
            // What a bare name reads can depend on the name of the reader.
            for (input, read) in header.input.values_mut().zip(&stages[tap.stage].inputs) {
                input.value = match read.port.clone() {
                    Some(port) => NodeInput::Port {
                        node: read.stage.clone(),
                        port,
                    },
                    None => NodeInput::Single(read.stage.clone()),
                };
            }
            config.on_miss = OnMiss::Skip;
            // One found record is enough to tell. Trying all of them matters
            // where the draft does, because the first can fail.
            if config.match_mode == MatchMode::Collect {
                config.match_mode = MatchMode::First;
            }
            config.max_output_rows = None;
        }
        config.nodes.push(copy);
    }
    config.nodes.extend(extra.nodes);
    list_all(&mut config);
    // This counts outputs or errors too, of which the attached run has more.
    config.error_handling.max_group_buffer = Some(u64::from(u32::MAX));
    lift_limits(&mut config);
    keep_whole(&mut config);
    Some(config)
}

/// The files each source reads in this test, by its name.
type Texts<'a> = HashMap<String, Vec<(String, Cow<'a, [u8]>)>>;

/// Find the files every source reads, and point it at stand-ins for them.
///
/// The engine plans by the size of its files, which decides what it reads
/// first and so when a limit on errors is reached. A stand-in has the length of
/// a file without its content, and its name does not depend on the authored
/// one. Whether a source names one file, a list or a pattern stays as it is,
/// because each is planned in its own way.
fn use_own_files<'a>(
    config: &mut PipelineConfig,
    inputs: &'a BTreeMap<String, Vec<Upload>>,
    root: &Path,
) -> Result<(Texts<'a>, Vec<Read>), Refusal> {
    let (mut texts, mut reads) = (Texts::new(), vec![]);
    for (index, node) in config.nodes.iter_mut().enumerate() {
        let PipelineNode::Source { header, config } = &mut node.value else {
            continue;
        };
        let source = &mut config.source;
        let missing = || Refusal::MissingInput(header.name.clone());
        let uploads = inputs.get(&header.name).ok_or_else(missing)?;
        let folder = root.join(format!("{TAP}files_{index}"));
        let (chosen, read) = files::choose(source, &header.name, uploads, &folder)?;
        let mut stand_ins = vec![];
        for (place, (_, upload)) in chosen.iter().enumerate() {
            let name = format!("./{TAP}size_{index}_{place}");
            File::create(root.join(&name))
                .and_then(|file| file.set_len(uploads[*upload].size()))
                .map_err(|e| Refusal::Invalid(format!("The test could not be prepared: {e}")))?;
            stand_ins.push(name);
        }
        if let Some(paths) = &mut source.paths {
            *paths = stand_ins;
        } else if source.path.is_some() {
            source.path = stand_ins.pop();
        } else {
            source.regex = None;
            source.glob = Some(format!("./{TAP}size_{index}_*"));
        }
        // They have done their work.
        source.exclude = None;
        source.modified_after = None;
        source.modified_before = None;
        source.min_size = None;
        source.max_size = None;
        source.files = None;
        // The server refuses a file whose text cannot stand for bytes.
        let bytes = |(path, upload): (String, usize)| {
            (
                for_rules(&path),
                uploads[upload].bytes().unwrap_or_default(),
            )
        };
        texts.insert(source.name.clone(), chosen.into_iter().map(bytes).collect());
        reads.push(read);
    }
    Ok((texts, reads))
}

/// Remove the limits on how many records may fail before a run does.
fn lift_limits(config: &mut PipelineConfig) {
    let handling = &mut config.error_handling;
    handling.type_error_threshold = None;
    if let Some(dlq) = &mut handling.dlq {
        dlq.max_rate = None;
        for source in dlq.per_source.values_mut() {
            source.max_rate = None;
        }
    }
}

/// Let split outputs write a single part. Each part is a file of its own, flushed
/// to the disk, which can take most of the time of a test. The run of the draft
/// as written makes and checks them.
fn keep_whole(config: &mut PipelineConfig) {
    for node in &mut config.nodes {
        if let PipelineNode::Sink { config, .. } = &mut node.value
            && let Some(split) = &mut config.sink.split
        {
            split.max_records = Some(u64::MAX);
            split.max_bytes = None;
        }
    }
}

/// The rule by which an expression leaves records out, when it has only one.
fn rule(cxl: &str) -> Option<Leaves> {
    use klinx_core::pipeline_view::{Selection, selections};
    let Some(found) = selections(cxl) else {
        return Some(Leaves::Unstated);
    };
    let is = |kind| found.iter().all(|s| *s == kind);
    match found.first()? {
        Selection::Filter if is(Selection::Filter) => Some(Leaves::Filter),
        Selection::Distinct if is(Selection::Distinct) => Some(Leaves::Repeat),
        _ => Some(Leaves::Unstated),
    }
}

type Shared = Arc<Mutex<Vec<u8>>>;

fn take(shared: &Shared) -> Vec<u8> {
    std::mem::take(&mut *shared.lock().unwrap_or_else(|e| e.into_inner()))
}

struct Table {
    rows: Shared,
    left: Arc<Mutex<u64>>,
    /// Set when a record did not fit.
    full: Arc<AtomicBool>,
}

impl Write for Table {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        let mut left = self.left.lock().unwrap_or_else(|e| e.into_inner());
        // Counts come from these rows. Fail instead of keeping some of them.
        *left = left.checked_sub(bytes.len() as u64).ok_or_else(|| {
            self.full.store(true, Ordering::Relaxed);
            io::Error::other("This test produces more records than a test run can hold.")
        })?;
        self.rows
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .extend_from_slice(bytes);
        Ok(bytes.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// The text of each error file, by its path.
type Found = Vec<(PathBuf, Vec<u8>)>;
#[derive(Clone)]
struct Rejected {
    found: Arc<Mutex<Found>>,
    /// Set when a record did not fit.
    full: Arc<AtomicBool>,
    files: Files,
}

impl DlqSink for Rejected {
    fn open_walk_writer(&self) -> Result<Box<dyn DlqRowWriter>, PipelineError> {
        Ok(Box::new(self.clone()))
    }
    fn finish(&self) -> Result<Vec<DlqArtifact>, PipelineError> {
        Ok(vec![])
    }
}

impl DlqRowWriter for Rejected {
    fn write_row(&mut self, target: &DlqBucketTarget<'_>, row: &[u8]) -> Result<(), PipelineError> {
        let mut files = self.found.lock().unwrap_or_else(|e| e.into_inner());
        if files.iter().map(|(_, b)| b.len() as u64).sum::<u64>() > MAX_RECORDS / 4 {
            self.full.store(true, Ordering::Relaxed);
            return Err(PipelineError::Io(io::Error::other(
                "This test rejects more records than a test run can hold.",
            )));
        }
        let at = files.iter().position(|(path, _)| path == target.path);
        let at = match at {
            Some(at) => at,
            // The file is made for its first record, so it is checked then.
            None => {
                if target.path != Path::new(UNLISTED) {
                    if names_folder(&target.path.to_string_lossy()) {
                        return Err(PipelineError::Config(ConfigError::Validation(format!(
                            "The errors file {:?} names a folder and not a file.",
                            target.path
                        ))));
                    }
                    let policy = IfExistsPolicy::Overwrite;
                    self.files
                        .take("dead-letter output", target.path, policy, 0)?;
                }
                files.push((target.path.to_owned(), target.header.to_vec()));
                files.len() - 1
            }
        };
        files[at].1.extend_from_slice(row);
        Ok(())
    }
    fn close(self: Box<Self>) -> Result<(), PipelineError> {
        Ok(())
    }
}

/// The steps that an error row can mean, by the names of the calls around them
/// joined with dots, which no name of a step has in it.
struct Places(Vec<(String, Kind)>);

impl Places {
    fn new(stages: &[Stage]) -> Self {
        Self(stages.iter().map(|s| (s.name.clone(), s.kind)).collect())
    }

    /// The step of the pipeline that a label is about, and for one inside
    /// shared steps the way to it from there.
    fn find(&self, label: &str, origin: &str) -> Option<(String, Vec<String>)> {
        let known = |name: &str| self.0.iter().any(|(known, _)| known == name);
        let path = |name: &str| {
            let mut parts = name.split('.').map(str::to_owned);
            Some((parts.next()?, parts.collect()))
        };
        let (kind, name) = match label.split_once(':') {
            Some(parts) => parts,
            None if label == "source" => return Some((origin.to_owned(), vec![])),
            None if label == "route_eval" => return self.one(|_, kind| kind == Kind::Route),
            None if label.is_empty() => return None,
            None => ("", label),
        };
        // Some labels add the rule after the name of the step.
        let short = name.split_once(':').map_or(name, |(short, _)| short);
        let name = if known(name) { name } else { short };
        // The engine names the calls around these.
        if ["transform", "combine"].contains(&kind) {
            return path(name);
        }
        let inside = |all: &str| all.rsplit('.').next() == Some(name);
        let named = |all: &str, kind| {
            inside(all) && ![Kind::Transform, Kind::Combine, Kind::Composition].contains(&kind)
        };
        if self.0.iter().any(|(all, kind)| named(all, *kind)) {
            return self.one(named);
        }
        path(name)
    }

    /// The only step that fits, or the one call that all those that do are in.
    fn one(&self, fits: impl Fn(&str, Kind) -> bool) -> Option<(String, Vec<String>)> {
        let found: Vec<_> = (self.0.iter())
            .filter(|(name, kind)| fits(name, *kind))
            .map(|(name, _)| name.split('.').collect::<Vec<_>>())
            .collect();
        let first = found.first()?;
        let top = first.first()?;
        let inside = match found.len() {
            1 => first[1..].iter().map(|part| (*part).to_owned()).collect(),
            _ if first.len() > 1 && found.iter().all(|f| f.first() == Some(top)) => vec![],
            _ => return None,
        };
        Some(((*top).to_owned(), inside))
    }
}

#[derive(Default)]
struct Errors {
    stops: Vec<Stop>,
    columns: Vec<String>,
    files: Vec<Option<String>>,
}

impl Errors {
    fn read(found: &Found, steps: &Places) -> Self {
        let mut result = Self::default();
        for (path, bytes) in found {
            let file = result.files.len();
            result
                .files
                .push((path != Path::new(UNLISTED)).then(|| path.to_string_lossy().into_owned()));
            let text = String::from_utf8_lossy(bytes);
            let mut rows = records(&text).into_iter();
            let header = rows.next().unwrap_or_default();
            // The one engine column that holds data: text its source could
            // not give any shape to.
            let own =
                |name: &str| !name.starts_with("_cxl_dlq_") || name == "_cxl_dlq_source_record";
            let places: Vec<Option<usize>> = header
                .iter()
                .map(|name| {
                    own(name).then(|| {
                        let known = result.columns.iter().position(|c| c == name);
                        known.unwrap_or_else(|| {
                            result.columns.push(name.clone());
                            result.columns.len() - 1
                        })
                    })
                })
                .collect();
            for cells in rows {
                let get = |name: &str| {
                    header
                        .iter()
                        .position(|h| h == name)
                        .and_then(|i| cells.get(i))
                        .cloned()
                        .unwrap_or_default()
                };
                let origin = get("_cxl_dlq_source_name");
                let label = get("_cxl_dlq_stage");
                let (stage, inside) = match steps.find(&label, &origin) {
                    Some((stage, inside)) => (Some(stage), inside),
                    None => (None, vec![]),
                };
                // A hidden double of a lookup fails wherever the lookup does.
                if stage.as_ref().is_some_and(|s| s.starts_with(TAP)) {
                    continue;
                }
                result.stops.push(Stop {
                    stage,
                    inside,
                    origin,
                    row: get("_cxl_dlq_source_row").parse().unwrap_or(0),
                    reason: get("_cxl_dlq_error_category"),
                    field: get("_cxl_dlq_triggering_field"),
                    value: get("_cxl_dlq_triggering_value"),
                    detail: get("_cxl_dlq_error_detail"),
                    own: get("_cxl_dlq_trigger") == "true",
                    file,
                    record: places
                        .iter()
                        .zip(&cells)
                        .filter(|(_, cell)| !cell.is_empty())
                        .filter_map(|(place, cell)| Some(((*place)?, cell.clone())))
                        .collect(),
                });
            }
        }
        result
    }
}

/// Split RFC 4180 text. The engine writes it, so quotes are always balanced.
fn records(text: &str) -> Vec<Vec<String>> {
    let (mut rows, mut row, mut cell, mut quoted) = (vec![], vec![], String::new(), false);
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '"' if quoted && chars.peek() == Some(&'"') => {
                chars.next();
                cell.push('"');
            }
            '"' => quoted = !quoted,
            ',' if !quoted => row.push(std::mem::take(&mut cell)),
            '\r' if !quoted => {}
            '\n' if !quoted => {
                row.push(std::mem::take(&mut cell));
                rows.push(std::mem::take(&mut row));
            }
            c => cell.push(c),
        }
    }
    rows
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Writing that many takes longer than a test should.
    #[test]
    fn a_run_cannot_write_more_files_than_the_command_line_lists() {
        assert!(Files::listed(4096).is_ok());
        let why = Files::listed(4097).unwrap_err().to_string();
        assert!(why.contains("4097 files"), "{why}");
    }
}
