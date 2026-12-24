//! Runs a whole draft once and keeps the records leaving every stage.
//!
//! The unmodified plan has no point at which a client can read what a stage
//! produced. Rather than imitate stages one by one, this attaches a private
//! JSON output to each of them and lets the real engine execute the result.
//! An attached output is an extra reader of a stage. It cannot change what the
//! stage or its other readers receive. Authored outputs are discarded.
//!
//! A few settings judge the run as a whole, by counting outputs or errors.
//! Extra outputs would change that judgement, so it is left out here and taken
//! from a second run of the draft as written.
use super::*;
use clinker_exec::{
    dlq::{DlqArtifact, DlqBucketTarget, DlqRowWriter, DlqSink},
    executor::{MemoryTestOverrides, PipelineExecutor, PipelineRunParams, WriterRegistry},
};
use clinker_plan::{
    config::{
        DlqGranularity, ErrorStrategy, NodeInput,
        pipeline_node::{MatchMode, OnMiss},
    },
    error::PipelineError,
};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    io::{BufWriter, Cursor, Write},
    sync::{Arc, Mutex},
};

/// Names no authored pipeline is expected to use. A draft that does is refused.
const TAP: &str = "klinx_tap_";
pub(crate) const ROW: &str = "klinx_tap_row";
pub(crate) const ORIGIN: &str = "klinx_tap_origin";
/// The most record text one run may return, over all stages.
pub(crate) const MAX_RECORDS: u64 = 256 * MIB;
pub(crate) const MAX_INPUT: u64 = 32 * MIB;
/// The most a run may write to its private directory when memory is short.
const MAX_SPILL: u64 = 1024 * MIB;

#[derive(Serialize, Deserialize)]
pub(crate) struct Request {
    pub text: String,
    /// Exact file contents, by source stage.
    pub inputs: BTreeMap<String, String>,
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
    /// Read only to look records up, so its rows do not continue.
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
    /// Records of a lookup that found a match, when unmatched ones continue.
    pub matched: Option<usize>,
}

/// One record the engine rejected, as reported in its error output.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) struct Stop {
    pub stage: String,
    pub origin: String,
    pub row: u64,
    pub reason: String,
    pub field: String,
    pub value: String,
    /// What was read, for a record that never got past its source.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub record: BTreeMap<String, String>,
}

#[derive(Debug, Serialize, Deserialize)]
pub(crate) struct Report {
    pub stages: Vec<Stage>,
    /// Byte length of each table, in the order they follow this header.
    pub tables: Vec<u64>,
    pub stops: Vec<Stop>,
    /// The draft names a file for the records it rejects.
    pub errors_file: bool,
    pub failure: Option<String>,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Refusal {
    Invalid(String),
    /// The pipeline reads shared steps, remote data or other files.
    External,
    MissingInput(String),
    /// A record failed in a pipeline that then rejects every record of its
    /// group or file. The engine withholds them from all outputs, including
    /// the attached ones, so nothing true can be said about earlier stages.
    Together {
        first: Box<Stop>,
        rejected: usize,
    },
}

/// Run in the single-use worker. The header is one JSON line and the tables
/// follow it as newline-delimited JSON.
pub(crate) fn evaluate(request: &Request, root: &Path, mut out: impl Write) -> io::Result<()> {
    match run(request, root) {
        Ok((report, tables)) => {
            serde_json::to_writer(&mut out, &Ok::<_, Refusal>(report))?;
            out.write_all(b"\n")?;
            for table in tables {
                out.write_all(&table)?;
            }
        }
        Err(refusal) => serde_json::to_writer(&mut out, &Err::<Report, _>(refusal))?,
    }
    Ok(())
}

type Outcome = Result<(Report, Vec<Vec<u8>>), Refusal>;

fn run(request: &Request, root: &Path) -> Outcome {
    if request.text.contains('\0') || request.text.contains("${") {
        return Err(Refusal::Invalid(
            "Environment interpolation and NUL bytes are unsupported.".into(),
        ));
    }
    let config = clinker_plan::config::parse_config_without_env(&request.text)
        .map_err(|e| Refusal::Invalid(e.to_string()))?;
    if !klinx_core::snapshot::independent(&request.text, &config) {
        return Err(Refusal::External);
    }
    if request.text.contains(TAP) {
        return Err(Refusal::Invalid(format!(
            "Names starting with {TAP} are reserved for test runs."
        )));
    }
    let context = CompileContext::new(root);
    config
        .compile(&context)
        .map_err(|all| Refusal::Invalid(messages(&all)))?;
    let mut stages: Vec<Stage> = config.nodes.iter().map(|n| stage(&n.value)).collect();
    // Try every attachment together. One the planner rejects must not cost
    // the others, so only then is each checked on its own.
    let mut taps = attachments(&stages);
    if attach(&request.text, &config, &taps)
        .and_then(|c| c.compile(&context).ok())
        .is_none()
    {
        taps.retain(|tap| {
            attach(&request.text, &config, std::slice::from_ref(tap))
                .is_some_and(|c| c.compile(&context).is_ok())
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
    let tapped = attach(&request.text, &config, &taps)
        .ok_or_else(|| Refusal::Invalid("The test outputs could not be attached.".into()))?;
    let plan = tapped
        .compile(&context)
        .map_err(|all| Refusal::Invalid(messages(&all)))?;

    let data = Data {
        nodes: &config,
        inputs: &request.inputs,
        root,
    };
    let tables: Vec<Shared> = taps.iter().map(|_| Shared::default()).collect();
    let (mut failure, found) = data.run(&plan, &tapped, &tables)?;
    let mut stops = stops(&found, &stages);
    let handling = &config.error_handling;
    let together = config.nodes.iter().any(|n| match &n.value {
        PipelineNode::Source { config, .. } => {
            config.correlation_key.is_some()
                || config.source.dlq_granularity == DlqGranularity::Document
        }
        _ => false,
    });
    let limited = handling.type_error_threshold.is_some()
        || handling.dlq.as_ref().is_some_and(|d| {
            d.max_rate.is_some() || d.per_source.values().any(|s| s.max_rate.is_some())
        });
    let sources: HashSet<_> = stages
        .iter()
        .filter(|s| s.kind == Kind::Source)
        .map(|s| s.name.as_str())
        .collect();
    let unlisted =
        handling.dlq.is_none() && stops.iter().any(|s| sources.contains(s.stage.as_str()));
    if together || limited || unlisted || failure.as_ref().is_some_and(|f| f.contains(TAP)) {
        let plan = config
            .compile(&context)
            .map_err(|all| Refusal::Invalid(messages(&all)))?;
        let (real, found) = data.run(&plan, &config, &[])?;
        failure = real;
        if together {
            stops = self::stops(&found, &stages);
            if let Some(first) = stops
                .iter()
                .find(|s| s.reason != "correlated" && s.reason != "document_rejected")
                .or(stops.first())
            {
                return Err(Refusal::Together {
                    first: Box::new(first.clone()),
                    rejected: stops.len(),
                });
            }
        }
    }
    let tables: Vec<Vec<u8>> = tables.iter().map(take).collect();
    Ok((
        Report {
            stops,
            stages,
            tables: tables.iter().map(|t| t.len() as u64).collect(),
            errors_file: handling.dlq.as_ref().is_some_and(|d| {
                d.path.is_some() || d.per_source.values().any(|s| s.path.is_some())
            }),
            failure,
        },
        tables,
    ))
}

struct Data<'a> {
    nodes: &'a PipelineConfig,
    inputs: &'a BTreeMap<String, String>,
    root: &'a Path,
}

impl Data<'_> {
    /// Run a plan. Returns why it failed, if it did, and its rejected records.
    fn run(
        &self,
        plan: &clinker_plan::plan::CompiledPlan,
        config: &PipelineConfig,
        tables: &[Shared],
    ) -> Result<(Option<String>, Vec<u8>), Refusal> {
        let mut readers: clinker_exec::executor::SourceReaders = HashMap::new();
        for node in &self.nodes.nodes {
            if let PipelineNode::Source { header, config } = &node.value {
                let text = self
                    .inputs
                    .get(&header.name)
                    .ok_or_else(|| Refusal::MissingInput(header.name.clone()))?;
                readers.insert(
                    config.source.name.clone(),
                    clinker_exec::executor::single_file_reader(
                        PathBuf::from(&header.name),
                        Box::new(Cursor::new(text.clone().into_bytes())),
                    ),
                );
            }
        }
        let budget = Arc::new(Mutex::new(MAX_RECORDS));
        let mut single: HashMap<String, Box<dyn Write + Send>> = HashMap::new();
        for output in config.sink_configs() {
            single.insert(
                output.name.clone(),
                match output
                    .name
                    .strip_prefix(TAP)
                    .and_then(|n| n.strip_suffix("_out"))
                    .and_then(|n| n.parse::<usize>().ok())
                    .and_then(|index| tables.get(index))
                {
                    Some(rows) => Box::new(BufWriter::new(Table {
                        rows: rows.clone(),
                        left: budget.clone(),
                    })),
                    None => Box::new(io::sink()),
                },
            );
        }
        let rejected = Shared::default();
        let result = PipelineExecutor::run_plan_with_readers_writers(
            plan,
            readers,
            WriterRegistry {
                single,
                dlq_sink: Some(Arc::new(Rejected(rejected.clone()))),
                ..Default::default()
            },
            &PipelineRunParams {
                execution_id: "test-run".into(),
                batch_id: "test-run".into(),
                memory_test: MemoryTestOverrides::process(),
                // The service removes this directory even if it has to stop
                // the worker, which could not then clean up after itself.
                spill_root_dir: Some(self.root.to_owned()),
                spill_disk_cap_bytes: Some(MAX_SPILL),
                ..Default::default()
            },
        );
        Ok((result.err().map(|e| e.to_string()), take(&rejected)))
    }
}

fn messages(all: &[clinker_core_types::Diagnostic]) -> String {
    all.iter()
        .filter(|d| matches!(d.severity, clinker_core_types::Severity::Error))
        .map(|d| format!("{} {}", d.code, d.message))
        .collect::<Vec<_>>()
        .join("\n")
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
    let mut result = Stage {
        name: node.name().to_owned(),
        kind: Kind::Transform,
        inputs: vec![],
        outputs: vec![Output {
            port: None,
            table: None,
        }],
        group_by: vec![],
        leaves: Leaves::Unstated,
        matched: None,
    };
    let named = |port: &String| Output {
        port: Some(port.clone()),
        table: None,
    };
    match node {
        PipelineNode::Source { .. } => result.kind = Kind::Source,
        PipelineNode::Transform { header, config } => {
            result.inputs = vec![read(&header.input.value, false)];
            let has = |word| {
                config
                    .cxl
                    .source
                    .lines()
                    .any(|line| line.split_whitespace().next() == Some(word))
            };
            result.leaves = match (has("filter"), has("distinct")) {
                (true, false) => Leaves::Filter,
                (false, true) => Leaves::Repeat,
                _ => Leaves::Unstated,
            };
        }
        PipelineNode::Aggregate { header, config } => {
            result.kind = Kind::Aggregate;
            result.inputs = vec![read(&header.input.value, false)];
            // A time window can put one record in several groups.
            if config.time_window.is_none() {
                result.group_by = config.group_by.clone();
            }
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
        PipelineNode::Merge { header, .. } => {
            result.kind = Kind::Merge;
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
            result.leaves = Leaves::NoMatch;
        }
        PipelineNode::Sink { header, .. } => {
            result.kind = Kind::Sink;
            result.inputs = vec![read(&header.input.value, false)];
            result.outputs.clear();
        }
        PipelineNode::Reshape { header, .. } => {
            result.kind = Kind::Reshape;
            result.inputs = vec![read(&header.input.value, false)];
        }
        PipelineNode::Cull { header, config } => {
            result.kind = Kind::Cull;
            result.inputs = vec![read(&header.input.value, false)];
            result.outputs.push(named(&config.removed_to));
        }
        PipelineNode::Envelope { header, .. } => {
            result.kind = Kind::Envelope;
            result.inputs = vec![read(&header.body.value, false)];
        }
        // Refused earlier: a call needs the files it refers to.
        PipelineNode::Composition { .. } => {}
    }
    result
}

struct Tap {
    stage: usize,
    output: usize,
    /// Reads a copy of a lookup that keeps only matched records.
    matched: bool,
    from: String,
}

fn attachments(stages: &[Stage]) -> Vec<Tap> {
    let mut taps = vec![];
    for (index, stage) in stages.iter().enumerate() {
        for (output, port) in stage.outputs.iter().enumerate() {
            taps.push(Tap {
                stage: index,
                output,
                matched: false,
                from: match &port.port {
                    Some(port) => format!("{}.{port}", stage.name),
                    None => stage.name.clone(),
                },
            });
        }
        if stage.kind == Kind::Combine {
            taps.push(Tap {
                stage: index,
                output: 0,
                matched: true,
                from: format!("{TAP}copy_{index}"),
            });
        }
    }
    taps
}

fn attach(text: &str, original: &PipelineConfig, taps: &[Tap]) -> Option<PipelineConfig> {
    // Names come from the parsed draft. Serialize them as JSON strings, which
    // YAML also accepts, so no name can add syntax of its own.
    let mut extra = String::from(
        "pipeline: { name: t }\nerror_handling: { strategy: continue, dlq: { path: ./rejected.csv } }\nnodes:\n",
    );
    for (index, tap) in taps.iter().enumerate() {
        let from = serde_json::to_string(&tap.from).ok()?;
        extra.push_str(&format!(
            "  - type: transform\n    name: {TAP}{index}\n    input: {from}\n    config:\n      cxl: |\n        emit {ROW} = $source.row\n        emit {ORIGIN} = $source.name\n  - type: sink\n    name: {TAP}{index}_out\n    input: {TAP}{index}\n    config:\n      name: {TAP}{index}_out\n      type: json\n      path: ./{TAP}{index}.ndjson\n      include_unmapped: true\n      preserve_nulls: true\n      options: {{ format: ndjson }}\n"
        ));
    }
    let extra: PipelineConfig = clinker_plan::yaml::from_str(&extra).ok()?;
    let mut config: PipelineConfig = clinker_plan::yaml::from_str(text).ok()?;
    for tap in taps.iter().filter(|t| t.matched) {
        let mut copy = original.nodes[tap.stage].clone();
        if let PipelineNode::Combine { header, config } = &mut copy.value {
            header.name.clone_from(&tap.from);
            config.on_miss = OnMiss::Skip;
            config.match_mode = MatchMode::First;
            config.max_output_rows = None;
        }
        config.nodes.push(copy);
    }
    config.nodes.extend(extra.nodes);
    // Reasons are only reported to an error output. Supply one if the author
    // chose to continue past bad records without naming a file for them.
    if config.error_handling.strategy == ErrorStrategy::Continue
        && config.error_handling.dlq.is_none()
    {
        config.error_handling.dlq = extra.error_handling.dlq;
    }
    // Each of these counts outputs or errors, of which this has more.
    let handling = &mut config.error_handling;
    handling.type_error_threshold = None;
    handling.max_group_buffer = Some(u64::from(u32::MAX));
    if let Some(dlq) = &mut handling.dlq {
        dlq.max_rate = None;
        for source in dlq.per_source.values_mut() {
            source.max_rate = None;
        }
    }
    Some(config)
}

type Shared = Arc<Mutex<Vec<u8>>>;

fn take(shared: &Shared) -> Vec<u8> {
    std::mem::take(&mut *shared.lock().unwrap_or_else(|e| e.into_inner()))
}

struct Table {
    rows: Shared,
    left: Arc<Mutex<u64>>,
}

impl Write for Table {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        let mut left = self.left.lock().unwrap_or_else(|e| e.into_inner());
        // Counts come from these rows. Fail instead of keeping some of them.
        *left = left.checked_sub(bytes.len() as u64).ok_or_else(|| {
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

struct Rejected(Shared);
struct RejectedWriter(Shared, HashSet<PathBuf>);

impl DlqSink for Rejected {
    fn open_walk_writer(&self) -> Result<Box<dyn DlqRowWriter>, PipelineError> {
        Ok(Box::new(RejectedWriter(self.0.clone(), HashSet::new())))
    }
    fn finish(&self) -> Result<Vec<DlqArtifact>, PipelineError> {
        Ok(vec![])
    }
}

impl DlqRowWriter for RejectedWriter {
    fn write_row(&mut self, target: &DlqBucketTarget<'_>, row: &[u8]) -> Result<(), PipelineError> {
        let mut bytes = self.0.lock().unwrap_or_else(|e| e.into_inner());
        if bytes.len() as u64 > MAX_RECORDS / 4 {
            return Err(PipelineError::Io(io::Error::other(
                "This test rejects more records than a test run can hold.",
            )));
        }
        // Buckets differ in columns. Repeat a header whenever it changes, and
        // tell headers from rows by their first column name when reading.
        if self.1.insert(target.path.to_owned()) || self.1.len() > 1 {
            bytes.extend_from_slice(target.header);
        }
        bytes.extend_from_slice(row);
        Ok(())
    }
    fn close(self: Box<Self>) -> Result<(), PipelineError> {
        Ok(())
    }
}

fn stops(bytes: &[u8], stages: &[Stage]) -> Vec<Stop> {
    let text = String::from_utf8_lossy(bytes);
    let mut header: Vec<String> = vec![];
    let mut result = vec![];
    for cells in records(&text) {
        if cells.first().is_some_and(|c| c == "_cxl_dlq_id") {
            header = cells;
            continue;
        }
        let get = |name: &str| {
            header
                .iter()
                .position(|h| h == name)
                .and_then(|i| cells.get(i))
                .cloned()
                .unwrap_or_default()
        };
        let origin = get("_cxl_dlq_source_name");
        let stage = get("_cxl_dlq_stage");
        let at_source = stage == "source";
        let stage = match stage.split_once(':') {
            // Some labels add the rule after the stage name.
            Some((_, name)) => match name.split_once(':') {
                Some((short, _)) if !stages.iter().any(|s| s.name == name) => short.to_owned(),
                _ => name.to_owned(),
            },
            None if at_source => origin.clone(),
            None => stage,
        };
        let stop = Stop {
            stage,
            origin,
            row: get("_cxl_dlq_source_row").parse().unwrap_or(0),
            reason: get("_cxl_dlq_error_category"),
            field: get("_cxl_dlq_triggering_field"),
            value: get("_cxl_dlq_triggering_value"),
            record: header
                .iter()
                .zip(&cells)
                .filter(|(name, _)| at_source && !name.starts_with("_cxl_dlq_"))
                .map(|(name, cell)| (name.clone(), cell.clone()))
                .collect(),
        };
        if stop.stage == "route_eval" {
            // The engine does not name the route. A record that reaches one
            // always leaves it unless it failed there, so offering this to
            // every route explains only the one where it happened.
            result.extend(
                stages
                    .iter()
                    .filter(|s| s.kind == Kind::Route)
                    .map(|route| Stop {
                        stage: route.name.clone(),
                        ..stop.clone()
                    }),
            );
        } else {
            result.push(stop);
        }
    }
    result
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
