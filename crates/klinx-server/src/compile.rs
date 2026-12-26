//! Authoring-only compilation. The pinned engine consults process CWD during
//! path validation, independently of CompileContext. Never run it inside the
//! HTTP process, where CWD and the environment belong to the service.
pub(crate) mod bindings;
mod input_ranges;
#[cfg(feature = "debugger")]
pub(crate) mod preview;
mod rule_expressions;
pub(crate) mod stages;
#[cfg(feature = "debugger")]
pub(crate) mod trial;
mod variable_projection;

mod channel_projection;
pub(crate) mod channels;
mod elsewhere;
mod shared;
use sha2::{Digest, Sha256};
use std::fs::{self, File};
use std::io::{self, Read, Seek, Write};
use std::os::unix::fs::DirBuilderExt;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode, Stdio};
use std::time::{Duration, Instant};

use clinker_channel::OverlayResolution;
use clinker_plan::config::{CompileContext, PipelineConfig, PipelineNode};
use klinx_api::{
    AuthoringView, CompileOutcome, CompileRequest, CompileResponse, CompileSchema, ContentHash,
    Diagnostic, Severity, WorkspaceError,
};
use klinx_core::pipeline_view::{
    PipelineView, derive_resolved_pipeline_view,
    layout_model::{CanvasLayoutEngine, apply_canvas_layout},
};
use rustix::fs::{MemfdFlags, memfd_create};
use rustix::process::{Resource, Rlimit, getrlimit, setrlimit};

/// No external composition resolution, external schemas, environment interpolation or channels.
pub(crate) const INPUTS: &str = "isolated-v1";
const MIB: u64 = 1024 * 1024;
const MAX_OUTPUT: u64 = 8 * MIB;
/// Records plus the header describing them.
#[cfg(feature = "debugger")]
const TRIAL_OUTPUT: u64 = trial::MAX_RECORDS + 64 * MIB;
type Response = Result<CompileResponse<AuthoringView<PipelineView>>, WorkspaceError>;
type WorkerResponse = Result<CompileResponse<WorkerView>, WorkspaceError>;

// Keep graph coordinates typed during IPC. Serde flatten buffers numbers
// through deserialize_any, which can turn an f32 into a map when Clinker
// enables serde_json's arbitrary_precision feature for decimal values.
#[derive(serde::Serialize, serde::Deserialize)]
struct WorkerView {
    rule_expressions: Option<klinx_api::RuleExpressions>,
    authored_composition: bool,
    authored_pipeline: bool,
    graph: PipelineView,
    channel_provenance: Option<klinx_api::ChannelProvenance>,
    variable_lineage: Option<klinx_api::VariableLineage>,
}

fn decode_worker(bytes: &[u8]) -> io::Result<Response> {
    let result: WorkerResponse = serde_json::from_slice(bytes)?;
    Ok(result.map(|response| {
        response.map_view(|view| AuthoringView {
            rule_expressions: view.rule_expressions,
            authored_composition: view.authored_composition,
            authored_pipeline: view.authored_pipeline,
            graph: view.graph,
            channel_provenance: view.channel_provenance,
            variable_lineage: view.variable_lineage,
        })
    }))
}

pub(crate) fn engine_revision() -> Result<String, WorkspaceError> {
    static REVISION: std::sync::OnceLock<Option<String>> = std::sync::OnceLock::new();
    REVISION
        .get_or_init(|| {
            let manifest: toml::Value = toml::from_str(include_str!("../../../Cargo.toml")).ok()?;
            Some(
                manifest
                    .get("workspace")?
                    .get("dependencies")?
                    .get("clinker-plan")?
                    .get("rev")?
                    .as_str()?
                    .to_owned(),
            )
        })
        .clone()
        .ok_or(WorkspaceError::Unavailable)
}

fn validate(
    request: &CompileRequest,
    channel: Option<&channels::Selection>,
) -> Result<(), WorkspaceError> {
    let id = &request.identity;
    if id.draft_revision.trim().is_empty()
        || id.target.trim().is_empty()
        || request.text.len() > MAX_DRAFT
    {
        return Err(WorkspaceError::InvalidRequest);
    }
    if id.channel.as_deref() != channel.map(|channel| channel.id.as_str()) {
        return Err(WorkspaceError::InvalidRequest);
    }
    let expected = channel.map_or(INPUTS.into(), channels::Selection::revision);
    if id.inputs_revision != expected {
        return Err(WorkspaceError::StaleInputs);
    }
    Ok(())
}

/// The longest pipeline that is compiled.
pub(crate) const MAX_DRAFT: usize = MIB as usize;

struct Scratch(PathBuf);

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// Compile a request after the caller authorizes its document. Blocking.
pub(crate) fn compile(request: CompileRequest) -> Response {
    project(request, Schemas::new(), Projection::Default, None)
}

#[derive(Clone, Copy, PartialEq, serde::Serialize, serde::Deserialize)]
pub(crate) enum Projection {
    Default,
    Raw,
}

impl Projection {
    fn check(
        self,
        request: &CompileRequest,
        channel: Option<&channels::Selection>,
    ) -> Result<(), WorkspaceError> {
        if self == Self::Raw && request.identity.channel.is_some() {
            return Err(WorkspaceError::InvalidRequest);
        }
        validate(request, channel)
    }
}

/// The text of the files that a pipeline takes fields and shared steps from, by
/// the path it names them with. One that only shared steps name has its path
/// from the folder of the pipeline.
pub(crate) type Schemas = std::collections::BTreeMap<String, String>;

/// The most that one pipeline can name: 16 schemas and 8 files of shared steps.
pub(crate) const MAX_SCHEMAS: usize = 24;

/// Whether these can be sent to a worker along with a pipeline.
pub(crate) fn schemas_fit(schemas: &Schemas) -> bool {
    schemas.len() <= MAX_SCHEMAS
        && schemas.keys().all(|path| path.len() <= 4096)
        && schemas.values().map(String::len).sum::<usize>() <= 512 * 1024
}

pub(crate) fn project(
    request: CompileRequest,
    schemas: Schemas,
    projection: Projection,
    channel: Option<channels::Selection>,
) -> Response {
    if !schemas_fit(&schemas) {
        return Err(WorkspaceError::InvalidRequest);
    }
    let key = rule_expressions::document_key(&request.identity.document)?;
    project_with_key(request, schemas, projection, key, channel)
}

/// A single CLI export compares one path across independently identified revisions.
pub(crate) fn export(request: CompileRequest, scope: &klinx_api::DocumentId) -> Response {
    if request.identity.document.path != scope.path {
        return Err(WorkspaceError::InvalidRequest);
    }
    project_with_key(
        request,
        Schemas::new(),
        Projection::Default,
        rule_expressions::document_key(scope)?,
        None,
    )
}

fn project_with_key(
    request: CompileRequest,
    schemas: Schemas,
    projection: Projection,
    key: [u8; 32],
    channel: Option<channels::Selection>,
) -> Response {
    projection.check(&request, channel.as_ref())?;
    let job = Job::Compile(Box::new(request), projection, Some(key), schemas, channel);
    let bytes = launch(&job).map_err(|_| WorkspaceError::Unavailable)?;
    decode_worker(&bytes).map_err(|_| WorkspaceError::Unavailable)?
}

#[derive(serde::Serialize, serde::Deserialize)]
enum Job {
    #[cfg(feature = "debugger")]
    Preview(
        Box<preview::Request>,
        Option<Box<preview::fixture::Fixture>>,
    ),
    #[cfg(feature = "debugger")]
    Sources(
        String,
        Vec<preview::fixture::Binding>,
        preview::fixture::Variables,
        bool,
    ),
    #[cfg(feature = "debugger")]
    Retain(Box<preview::Request>, Box<preview::fixture::Fixture>),
    Bind(Box<bindings::Request>),
    HistoricalBind(Box<bindings::Request>, [u8; 32]),
    Imports {
        text: String,
        contract: bool,
    },
    // The static sample uses the original two-element job. No shared
    // comparison scope exists across its independent worker invocations.
    Compile(
        Box<CompileRequest>,
        Projection,
        #[serde(default)] Option<[u8; 32]>,
        #[serde(default)] Schemas,
        #[serde(default)] Option<channels::Selection>,
    ),
    Templates(Vec<String>),
    SchemaUses {
        targets: Vec<String>,
        sources: Vec<String>,
    },
    SchemaCheck(Box<stages::SchemaCheck>),
    Channels(Vec<(bool, String)>),
    ChannelChecks(Box<channels::Checks>),
    Stages {
        query: String,
        sources: Vec<String>,
    },
}

#[derive(serde::Serialize, serde::Deserialize)]
pub(crate) struct Description {
    pub(crate) name: String,
    pub(crate) description: String,
}

pub(crate) fn descriptions(sources: Vec<String>) -> io::Result<Vec<Option<Description>>> {
    let bytes = launch(&Job::Templates(sources))?;
    Ok(serde_json::from_slice(&bytes)?)
}

// Workspace YAML stays inside the same bounded, environment-free process as drafts.
fn describe(raw: &str) -> Option<Description> {
    #[derive(serde::Deserialize)]
    struct Metadata {
        _template: Description,
    }
    let label = |s: &str, max| {
        !s.trim().is_empty() && !s.chars().any(char::is_control) && s.encode_utf16().count() <= max
    };
    if raw.contains(['\0', '\u{feff}'])
        || raw.contains("${")
        || raw
            .lines()
            .filter(|line| line.starts_with("_template:"))
            .count()
            != 1
    {
        return None;
    }
    let metadata = clinker_plan::yaml::from_str::<Metadata>(raw)
        .ok()?
        ._template;
    if !label(&metadata.name, 100) || !label(&metadata.description, 300) {
        return None;
    }
    let body = klinx_core::templates::strip_template_block(raw);
    let config = klinx_core::sync::parse_yaml(&body).ok()?;
    klinx_core::snapshot::independent(&body, &config).then_some(metadata)
}

fn launch(request: &Job) -> io::Result<Vec<u8>> {
    launch_until(request, Instant::now() + Duration::from_secs(8))
}

fn launch_until(request: &Job, deadline: Instant) -> io::Result<Vec<u8>> {
    launch_as("--klinx-compile-stdin", request, deadline, MAX_OUTPUT)
}

/// A test run reads whole inputs and returns the records of every stage, so
/// it has its own worker entry with larger limits than a compile. All the
/// workers one test needs share its deadline.
#[cfg(feature = "debugger")]
pub(crate) fn run_trial(
    request: &trial::Request,
) -> io::Result<Result<(trial::Report, Vec<u8>), trial::Refusal>> {
    let deadline = Instant::now() + Duration::from_secs(60);
    trial::conduct(|pass| {
        launch_as(
            "--klinx-trial-stdin",
            &(pass, request),
            deadline,
            TRIAL_OUTPUT,
        )
    })
}

fn launch_as(
    entry: &str,
    request: &impl serde::Serialize,
    deadline: Instant,
    limit: u64,
) -> io::Result<Vec<u8>> {
    if Instant::now() >= deadline {
        return Err(io::Error::other("compiler unavailable"));
    }
    let path = std::env::temp_dir().join(format!("klinx-{}", uuid::Uuid::new_v4()));
    fs::DirBuilder::new().mode(0o700).create(&path)?;
    let scratch = Scratch(path);
    // Anonymous files avoid blocking on a full pipe while enforcing a deadline.
    let mut input = File::from(memfd_create("draft", MemfdFlags::CLOEXEC)?);
    serde_json::to_writer(&mut input, request)?;
    input.rewind()?;
    let mut output = File::from(memfd_create("graph", MemfdFlags::CLOEXEC)?);
    // Keep workers on this server image across atomic binary replacements.
    // Reopening the resolved path can fail or run a different engine revision.
    let mut child = Command::new("/proc/self/exe")
        .arg(entry)
        .env_clear()
        .current_dir(&scratch.0)
        .stdin(input)
        .stdout(output.try_clone()?)
        .stderr(Stdio::null())
        .spawn()?;
    loop {
        match child.try_wait() {
            Ok(Some(status)) if status.success() => break,
            Ok(Some(_)) => return Err(io::Error::other("compiler terminated")),
            Ok(None) if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(5)),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(io::Error::other("compiler unavailable"));
            }
        }
    }
    output.rewind()?;
    let mut bytes = Vec::new();
    output.take(limit).read_to_end(&mut bytes)?;
    Ok(bytes)
}

/// Entry point for a single-use worker launched before the async runtime.
pub(crate) fn worker() -> ExitCode {
    if run_worker().is_ok() {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    }
}

#[cfg(feature = "debugger")]
pub(crate) fn trial_worker() -> ExitCode {
    let run = || {
        limit(60, 3072 * MIB, TRIAL_OUTPUT)?;
        // JSON escaping can lengthen the inputs, which the service bounds.
        let mut bytes = Vec::new();
        io::stdin()
            .lock()
            .take(4 * trial::MAX_INPUT)
            .read_to_end(&mut bytes)?;
        let (pass, request): (trial::Pass, trial::Request) = serde_json::from_slice(&bytes)?;
        drop(bytes);
        trial::evaluate(
            pass,
            &request,
            &std::env::current_dir()?,
            File::from(std::os::fd::AsFd::as_fd(&io::stdout()).try_clone_to_owned()?),
        )
    };
    if run().is_ok() {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    }
}

fn limit(cpu_seconds: u64, memory: u64, output: u64) -> io::Result<()> {
    // If memory runs out, the kernel ends a worker and not the server, which
    // holds the results of everybody. A worker can also run without this.
    let _ = std::fs::write("/proc/self/oom_score_adj", "1000");
    for (resource, bound) in [
        (Resource::Core, 0),
        (Resource::Cpu, cpu_seconds),
        (Resource::As, memory),
        (Resource::Fsize, output),
    ] {
        let previous = getrlimit(resource);
        let cap = Some(previous.current.unwrap_or(bound).min(bound));
        setrlimit(
            resource,
            Rlimit {
                current: cap,
                maximum: cap,
            },
        )?;
    }
    Ok(())
}

fn run_worker() -> io::Result<()> {
    limit(5, 512 * MIB, MAX_OUTPUT)?;
    let mut bytes = Vec::new();
    io::stdin().lock().take(8 * MIB).read_to_end(&mut bytes)?;
    match serde_json::from_slice(&bytes)? {
        #[cfg(feature = "debugger")]
        Job::Preview(request, csv) => {
            serde_json::to_writer(
                io::stdout().lock(),
                &preview::evaluate(*request, csv.as_deref()),
            )?;
        }
        #[cfg(feature = "debugger")]
        Job::Sources(text, bindings, vars, composed) => {
            serde_json::to_writer(
                io::stdout().lock(),
                &preview::fixture::source_adapters(&text, bindings, &vars, composed),
            )?;
        }
        #[cfg(feature = "debugger")]
        Job::Retain(request, csv) => preview::retained::serve(*request, *csv)?,
        Job::Imports { text, contract } => {
            let paths = klinx_core::snapshot::direct_composition_paths(&text, contract);
            serde_json::to_writer(io::stdout().lock(), &paths)?;
        }
        Job::HistoricalBind(request, key) => {
            let result = bindings::evaluate_scoped(*request, &std::env::current_dir()?, Some(&key));
            serde_json::to_writer(io::stdout().lock(), &result)?;
        }
        Job::Bind(request) => {
            let result = bindings::evaluate(*request, &std::env::current_dir()?);
            serde_json::to_writer(io::stdout().lock(), &result)?;
        }
        Job::Compile(request, projection, key, schemas, channel) => {
            let result = evaluate_with(
                *request,
                &schemas,
                &std::env::current_dir()?,
                projection,
                key.as_ref(),
                channel.as_ref(),
            );
            let result = elsewhere::outside_json(&serde_json::to_string(&result)?);
            io::stdout().lock().write_all(result.as_bytes())?;
        }
        Job::Stages { query, sources } => {
            serde_json::to_writer(io::stdout().lock(), &stages::scan(&query, &sources))?;
        }
        Job::SchemaUses { targets, sources } => {
            serde_json::to_writer(
                io::stdout().lock(),
                &stages::schema_uses(&targets, &sources),
            )?;
        }
        Job::SchemaCheck(check) => {
            let result = check.run(&std::env::current_dir()?);
            let result = elsewhere::outside_json(&serde_json::to_string(&result)?);
            io::stdout().lock().write_all(result.as_bytes())?;
        }
        Job::Channels(files) => {
            let result: Vec<_> = (files.iter())
                .map(|(manifest, text)| channels::sheet(*manifest, text))
                .collect();
            serde_json::to_writer(io::stdout().lock(), &result)?;
        }
        Job::ChannelChecks(checks) => {
            let result = checks.run(&std::env::current_dir()?);
            let result = elsewhere::outside_json(&serde_json::to_string(&result)?);
            io::stdout().lock().write_all(result.as_bytes())?;
        }
        Job::Templates(sources) => {
            let result: Vec<_> = sources.iter().map(|s| describe(s)).collect();
            serde_json::to_writer(io::stdout().lock(), &result)?;
        }
    }
    Ok(())
}

fn schema_message(problem: &klinx_core::snapshot::SchemaProblem) -> String {
    let klinx_core::snapshot::SchemaProblem {
        stage,
        path,
        detail,
    } = problem;
    match detail {
        Some(detail) => format!("The schema file {path} of {stage} has a problem. {detail}"),
        None => format!("Klinx could not open the schema file {path} of {stage}."),
    }
}

fn error(message: impl Into<String>) -> Diagnostic {
    Diagnostic {
        message: message.into(),
        severity: Severity::Error,
        range: None,
    }
}

/// Why a pipeline cannot be checked with only its own text.
fn cannot_check(stage: Option<&str>, needs: klinx_core::snapshot::Needs) -> String {
    use klinx_core::snapshot::Needs;
    let who = stage.unwrap_or("This pipeline");
    match needs {
        Needs::SharedSteps => {
            format!("{who} runs shared steps from another file, which cannot be checked here.")
        }
        Needs::OtherData => {
            format!("{who} reads from somewhere other than files, which cannot be checked here.")
        }
        Needs::Path => format!(
            "{who} uses a path that cannot be checked here. Write it from the pipeline's folder or from the top of a drive, without .. in it."
        ),
        Needs::Schema => {
            format!("{who} describes its fields in a form that cannot be checked here.")
        }
        Needs::Rules => {
            format!("{who} takes rules from another file, which cannot be checked here.")
        }
        Needs::Environment => {
            format!("{who} takes values from the machine it runs on, which cannot be checked here.")
        }
    }
}

// The pinned compiler can report a YAML node line without a file-backed
// byte span. Corroborate it with the parsed node offset in the exact draft.
// Never interpret file-local or expression-local offsets as YAML bytes.
fn node_lines(
    text: &str,
    config: &PipelineConfig,
) -> std::collections::HashMap<u32, std::ops::Range<u32>> {
    let Some(starts) = klinx_core::sync::yaml_node_starts(text, config) else {
        return std::collections::HashMap::new();
    };
    let mut offset = 0;
    let mut lines = std::collections::HashMap::new();
    for (index, raw) in text.split_inclusive('\n').enumerate() {
        let line = raw.trim_end_matches(['\r', '\n']);
        let end = offset + line.len();
        let content = line.trim_start_matches(' ');
        if content.starts_with("- ") && starts.binary_search(&offset).is_ok() {
            lines.insert(index as u32 + 1, (end - content.len()) as u32..end as u32);
        }
        offset += raw.len();
    }
    lines
}

#[cfg(test)]
fn evaluate(
    request: CompileRequest,
    root: &Path,
    projection: Projection,
    key: Option<&[u8; 32]>,
) -> WorkerResponse {
    evaluate_with(request, &Schemas::new(), root, projection, key, None)
}

/// Why a draft cannot be compiled.
enum Stop {
    /// A run would fail as well.
    Wrong(Vec<String>),
    /// It needs what is not here, so a run could still succeed.
    Unable(String),
}

/// Reads a draft as a run does, for the channel that is given.
fn prepare(
    text: &str,
    schemas: &Schemas,
    root: &Path,
    channel: Option<&channels::Selection>,
) -> Result<(PipelineConfig, Option<OverlayResolution>), Stop> {
    let (mut config, resolution) =
        channels::open_draft(text, schemas, root, channel).map_err(|problem| match problem {
            channels::Unread::Draft(message) => {
                Stop::Wrong(klinx_core::parse_diagnostics::refine(text, vec![message]))
            }
            // The client could not get the file. A run may still find it.
            channels::Unread::Schema(problem) if problem.detail.is_none() => {
                Stop::Unable(schema_message(&problem))
            }
            channels::Unread::Schema(problem) => Stop::Wrong(vec![schema_message(&problem)]),
            channels::Unread::Channel(flaw) if flaw.sure => Stop::Wrong(vec![flaw.message]),
            channels::Unread::Channel(flaw) => Stop::Unable(flaw.message),
        })?;
    // The engine looks for the files a pipeline names. It must not find those of
    // this machine.
    elsewhere::move_in(&mut config);
    if let Some((stage, needs)) = klinx_core::snapshot::needs_beside_shared(text, &config) {
        return Err(Stop::Unable(cannot_check(stage, needs)));
    }
    match shared::put(text, &config, schemas, root) {
        Ok(_) => Ok((config, resolution)),
        Err(problem @ klinx_core::snapshot::SharedProblem::Unreadable { .. }) => {
            Err(Stop::Wrong(vec![shared::message(&problem)]))
        }
        Err(problem) => Err(Stop::Unable(shared::message(&problem))),
    }
}

/// Fill in the names that an output path is made of, as the command line does
/// before it compiles, or say why it cannot. Two outputs of one name are only
/// found then.
fn name_outputs(config: &mut PipelineConfig, channel: Option<&str>) -> Result<(), String> {
    use clinker_plan::config::path_template::{
        TemplateContext, resolve_output_path_templates_in_place,
    };
    let context = TemplateContext {
        channel,
        pipeline_hash: config.source_hash,
        timestamp: Some("2000-01-01T00-00-00Z"),
        execution_id: Some("test-run"),
        batch_id: Some("test-run"),
        ..Default::default()
    };
    resolve_output_path_templates_in_place(config, &context).map_err(|e| e.to_string())
}

/// Why the command line would not start a pipeline that compiles, which it only
/// checks once the names of its outputs are filled in.
fn outputs(config: &mut PipelineConfig, channel: Option<&str>) -> Result<(), String> {
    if config.sink_configs().next().is_none() {
        return Err("The pipeline has no output. A real run needs at least one.".into());
    }
    name_outputs(config, channel)?;
    match (config.sink_configs()).find(|output| elsewhere::names_folder(&output.path)) {
        Some(output) => Err(format!(
            "The path of output {:?} names a folder and not a file.",
            output.name
        )),
        None => Ok(()),
    }
}

/// What only shows once the outputs of a pipeline that compiles have their full
/// names. The names are for this alone, because a run makes others.
fn unwritable(config: &PipelineConfig, root: &Path, channel: Option<&str>) -> Vec<String> {
    let mut named = config.clone();
    if let Err(problem) = outputs(&mut named, channel) {
        return vec![problem];
    }
    let paths = |config: &PipelineConfig| -> Vec<_> {
        config.sink_configs().map(|o| o.path.clone()).collect()
    };
    if paths(&named) == paths(config) {
        return vec![];
    }
    let compiled = named.compile_with_diagnostics(&CompileContext::new(root));
    let found = compiled.map_or_else(|found| found, |(_, found)| found);
    (found.into_iter())
        .filter(|one| one.severity == clinker_core_types::Severity::Error)
        .map(|one| format!("{} {}", one.code, one.message))
        .collect()
}

fn evaluate_with(
    request: CompileRequest,
    schemas: &Schemas,
    root: &Path,
    projection: Projection,
    key: Option<&[u8; 32]>,
    channel: Option<&channels::Selection>,
) -> WorkerResponse {
    projection.check(&request, channel)?;
    let mut response = CompileResponse {
        schema_version: CompileSchema::V1,
        identity: request.identity,
        draft_hash: ContentHash(format!(
            "sha256:{:x}",
            Sha256::digest(request.text.as_bytes())
        )),
        engine_revision: engine_revision()?,
        outcome: CompileOutcome::Rejected,
        diagnostics: vec![],
    };
    // parse_config interpolates the raw source, including comments.
    if request.text.contains('\0') || request.text.contains("${") {
        response.diagnostics.push(error(
            "Environment interpolation and NUL bytes are unsupported.",
        ));
        return Ok(response);
    }
    if klinx_core::sync::is_composition_yaml(&request.text) {
        use clinker_core_types::span::FileId;
        use clinker_plan::config::composition::CompositionFile;
        use klinx_core::pipeline_view::derive_composition_view;

        if response.identity.target != "$document" || response.identity.channel.is_some() {
            return Err(WorkspaceError::InvalidRequest);
        }
        if projection == Projection::Raw {
            response
                .diagnostics
                .push(error("Raw projection requires a pipeline."));
            return Ok(response);
        }
        // A standalone contract has no bindings from a calling pipeline.
        // Parse only this draft and never follow a nested use: reference.
        let file = FileId::new(std::num::NonZeroU32::MIN);
        match CompositionFile::parse(&request.text, file, PathBuf::new()) {
            Ok(composition) => {
                use klinx_core::pipeline_view::{Precision, StageKind};
                // Without a bound body the shared authored model would assume
                // schema passthrough and could invent exact links across a call.
                if composition
                    .nodes
                    .iter()
                    .any(|node| matches!(node.value, PipelineNode::Composition { .. }))
                {
                    response.diagnostics.push(error("Nested compositions require external bindings. Open the referenced composition separately."));
                    return Ok(response);
                }
                let mut view = derive_composition_view(&composition);
                // An output alias exposes a record stream. The desktop model's
                // representative column is a drawing aid, not a field mapping.
                for stage in &mut view.stages {
                    if stage.kind == StageKind::OutputPort {
                        stage.fields.clear();
                    }
                }
                view.field_edges
                    .retain(|edge| view.stages[edge.to_node].kind != StageKind::OutputPort);
                // Unknown edges describe degradation, not a traceable dependency.
                // Keep row reasons for the Inspector and route only usable edges.
                let count = view.field_edges.len();
                view.field_edges
                    .retain(|edge| edge.precision != Precision::Unknown);
                if view.field_edges.len() != count
                    || view.stages.iter().any(|stage| {
                        stage
                            .fields
                            .iter()
                            .any(|field| field.lineage_precision == Precision::Unknown)
                    })
                {
                    response.diagnostics.push(Diagnostic {
                        message: "Some composition fields have unknown lineage. Unverified links are hidden.".into(),
                        severity: Severity::Warning,
                        range: None,
                    });
                }
                response.outcome = CompileOutcome::Partial(WorkerView {
                    rule_expressions: None,
                    authored_composition: true,
                    authored_pipeline: false,
                    graph: apply_canvas_layout(view, CanvasLayoutEngine::PortAwareSugiyama).view,
                    channel_provenance: None,
                    variable_lineage: None,
                });
            }
            Err(problem) => response.diagnostics.push(error(problem.to_string())),
        }
        return Ok(response);
    }
    let (config, resolution) = match prepare(&request.text, schemas, root, channel) {
        Ok(ready) => ready,
        Err(stop) => {
            let messages = match stop {
                Stop::Wrong(messages) => messages,
                Stop::Unable(message) => vec![message],
            };
            response.diagnostics.extend(messages.into_iter().map(error));
            return Ok(response);
        }
    };
    if response.identity.target != "$document" && response.identity.target != config.pipeline.name {
        return Err(WorkspaceError::InvalidRequest);
    }
    if projection == Projection::Raw {
        let view = klinx_core::pipeline_view::derive_pipeline_view(&config);
        response.outcome = CompileOutcome::Partial(WorkerView {
            rule_expressions: None,
            authored_composition: false,
            authored_pipeline: true,
            graph: apply_canvas_layout(view, CanvasLayoutEngine::PortAwareSugiyama).view,
            channel_provenance: None,
            variable_lineage: None,
        });
        return Ok(response);
    }

    let (plan, diagnostics) = match config.compile_with_diagnostics(&CompileContext::new(root)) {
        Ok((plan, diagnostics)) => (Some(plan), diagnostics),
        Err(diagnostics) => (None, diagnostics),
    };
    let inputs = std::cell::OnceCell::new();
    let lines = (!diagnostics.is_empty()).then(|| node_lines(&request.text, &config));
    response
        .diagnostics
        .extend(diagnostics.into_iter().map(|d| Diagnostic {
            severity: match d.severity {
                clinker_core_types::Severity::Error => Severity::Error,
                clinker_core_types::Severity::Warning => Severity::Warning,
                clinker_core_types::Severity::Note => Severity::Info,
            },
            message: format!("{} {}", d.code, d.message),
            range: d.primary.span.synthetic_line_number().and_then(|line| {
                if d.code == "E004" {
                    inputs
                        .get_or_init(|| input_ranges::InputRanges::collect(&request.text, &config))
                        .get(line, d.payload.as_ref())
                } else {
                    lines.as_ref()?.get(&line).cloned()
                }
            }),
        }));
    if let Some(mut plan) = plan
        && !response
            .diagnostics
            .iter()
            .any(|d| d.severity == Severity::Error)
    {
        let settled = (resolution.as_ref())
            .map(|resolution| (resolution, channels::settle(resolution, &mut plan, &config)));
        let provenance = match settled {
            Some((_, Err(problem))) => {
                response.diagnostics.push(error(problem));
                return Ok(response);
            }
            Some((resolution, Ok(settled))) => {
                let unknown = channel.map_or(vec![], |channel| channel.unknown(&config));
                channel_projection::project(&plan, &settled, resolution, unknown)
            }
            None => None,
        };
        let mut view = derive_resolved_pipeline_view(&plan);
        #[cfg(feature = "debugger")]
        {
            view.debug_boundaries = klinx_core::pipeline_view::debug_boundaries::project(&plan);
        }
        // Match native ordering before assigning parallel path arrays.
        view.field_edges.sort_by(|a, b| {
            (
                a.to_node,
                &a.to_field,
                a.from_node,
                &a.from_field,
                a.kind as u8,
            )
                .cmp(&(
                    b.to_node,
                    &b.to_field,
                    b.from_node,
                    &b.from_field,
                    b.kind as u8,
                ))
        });
        response.outcome = CompileOutcome::Resolved(WorkerView {
            rule_expressions: key.and_then(|key| rule_expressions::project(&plan, key)),
            authored_composition: false,
            authored_pipeline: false,
            graph: apply_canvas_layout(view, CanvasLayoutEngine::PortAwareSugiyama).view,
            channel_provenance: provenance,
            variable_lineage: variable_projection::project(&plan),
        });
        // The graph is as useful all the same, such as while a pipeline is built.
        let id = channel.map(|channel| channel.id.as_str());
        (response.diagnostics).extend(unwritable(&config, root, id).into_iter().map(error));
    }
    Ok(response)
}

#[cfg(test)]
mod tests {
    use super::*;
    use klinx_api::{CompileIdentity, DocumentId, WorkspaceId, WorkspacePath};

    const BASE: &str = include_str!("../../../examples/pipelines/order_fulfillment.yaml");

    fn request(source: &str) -> CompileRequest {
        CompileRequest {
            identity: CompileIdentity {
                document: DocumentId {
                    workspace: WorkspaceId("checkout-a".into()),
                    path: WorkspacePath::try_from("pipelines/order_fulfillment.yaml").unwrap(),
                },
                draft_revision: "edit-2".into(),
                inputs_revision: INPUTS.into(),
                target: "$document".into(),
                channel: None,
            },
            text: source.into(),
        }
    }

    fn run(input: CompileRequest) -> Response {
        run_projection(input, Projection::Default)
    }

    fn run_projection(input: CompileRequest, projection: Projection) -> Response {
        let root = std::env::temp_dir().join(format!("klinx-test-{}", uuid::Uuid::new_v4()));
        fs::DirBuilder::new().mode(0o700).create(&root).unwrap();
        let scratch = Scratch(root);
        let result = evaluate(input, &scratch.0, projection, Some(&[7; 32]));
        assert_eq!(fs::read_dir(&scratch.0).unwrap().count(), 0);
        let result = elsewhere::outside_json(&serde_json::to_string(&result).unwrap());
        decode_worker(result.as_bytes()).unwrap()
    }

    #[test]
    fn shared_steps_compile_with_the_files_sent_along() {
        let text = include_str!("../../../examples/pipelines/customer_clean.yaml");
        let steps = include_str!("../../../examples/pipelines/compositions/clean_names.comp.yaml");
        let compiled = |file: Option<&str>| {
            let root = std::env::temp_dir().join(format!("klinx-test-{}", uuid::Uuid::new_v4()));
            fs::DirBuilder::new().mode(0o700).create(&root).unwrap();
            let scratch = Scratch(root);
            let path = "compositions/clean_names.comp.yaml".to_owned();
            let files = file.map(|text| (path, text.to_owned())).into_iter();
            let (input, files) = (request(text), files.collect());
            let result = evaluate_with(input, &files, &scratch.0, Projection::Default, None, None);
            let result = result.unwrap();
            let messages: Vec<_> = (result.diagnostics.into_iter())
                .map(|found| found.message)
                .collect();
            let resolved = matches!(result.outcome, CompileOutcome::Resolved(_));
            (resolved, messages.join("\n"))
        };
        assert_eq!(compiled(Some(steps)), (true, String::new()));
        let (resolved, message) = compiled(None);
        assert!(!resolved);
        assert_eq!(
            message,
            "Klinx could not open the shared steps in compositions/clean_names.comp.yaml."
        );
        let (resolved, message) = compiled(Some("_compose: 4\n"));
        assert!(!resolved);
        assert!(
            message.starts_with(
                "The file compositions/clean_names.comp.yaml does not hold shared steps"
            ),
            "{message}"
        );
    }

    #[test]
    fn inputs_found_by_a_pattern_or_on_a_drive_are_compiled() {
        let text = |reads: &str| {
            format!(
                "pipeline: {{ name: p }}\nnodes:\n  - type: source\n    name: a\n    config: {{ name: a, type: csv, {reads}, schema: [{{ name: id, type: string }}] }}\n  - type: sink\n    name: out\n    input: a\n    config: {{ name: out, type: csv, path: /mnt/out/x.csv }}\n"
            )
        };
        for reads in [
            "glob: ./in/a_*.csv",
            "glob: /mnt/share/in/a_*.csv",
            "glob: ../in/a_*.csv",
            "regex: 'a_\\d+\\.csv$'",
            "path: /mnt/share/in/a.csv",
        ] {
            let result = run(request(&text(reads))).unwrap();
            assert!(
                matches!(result.outcome, CompileOutcome::Resolved(_)),
                "{reads}: {:?}",
                result.diagnostics
            );
            assert!(
                !serde_json::to_string(&result.outcome)
                    .unwrap()
                    .contains("klinx_tap")
            );
        }
        for up in [
            "../in/a.csv",
            r"..\in\a.csv",
            r"..\in/a.csv",
            r"in\..\a.csv",
        ] {
            let refused = |text: &str, who: &str| {
                let result = run(request(text)).unwrap();
                let message = &result.diagnostics[0].message;
                assert!(
                    message.starts_with(&format!("{who} uses a path")),
                    "{message}"
                );
            };
            refused(&text(&format!("path: '{up}'")), "a");
            let written = text("path: a.csv").replace("/mnt/out/x.csv", &format!("'{up}'"));
            refused(&written, "out");
            let errors = format!(
                "error_handling: {{ strategy: continue, dlq: {{ path: '{up}' }} }}\nnodes:"
            );
            refused(
                &text("path: a.csv").replace("nodes:", &errors),
                "This pipeline",
            );
        }
    }

    #[test]
    fn static_sample_worker_accepts_the_two_element_compile_job() {
        let input = serde_json::json!({"Compile": [request(BASE), "Default"]});
        assert!(matches!(
            serde_json::from_value::<Job>(input).unwrap(),
            Job::Compile(_, Projection::Default, None, _, None)
        ));
    }

    #[test]
    fn debug_boundary_wire_is_gated_and_preserves_named_outputs() {
        let reply = serde_json::to_value(run(request(BASE)).unwrap()).unwrap();
        let view = &reply["outcome"]["view"];
        assert!(view["stages"].is_array());
        #[cfg(not(feature = "debugger"))]
        assert!(view.get("debug_boundaries").is_none());
        #[cfg(feature = "debugger")]
        {
            let boundaries = view["debug_boundaries"].as_array().unwrap();
            let stage = |name: &str| boundaries.iter().find(|b| b["stage"] == name).unwrap();
            let route = stage("route_priority");
            assert_eq!(route["calls"], serde_json::json!([]));
            assert_eq!(
                route["outputs"],
                serde_json::json!(["priority_report", "fulfilled_orders"])
            );
            assert_eq!(route["replay"]["kind"], "exact_record");
            assert_eq!(stage("product_lookup")["replay"]["requirement"], "all_arms");
            assert_eq!(stage("fulfilled_orders")["outputs"], serde_json::json!([]));
            assert_eq!(
                stage("fulfilled_orders")["replay"]["requirement"],
                "isolated_output"
            );
        }
    }

    #[test]
    fn raw_is_partial_even_when_plan_validation_fails() {
        let unfinished = BASE.replace("input: orders", "input: nowhere");
        for source in [BASE, &unfinished] {
            let input = request(source);
            let normal = run(input.clone()).unwrap();
            assert_eq!(
                matches!(normal.outcome, CompileOutcome::Resolved(_)),
                source == BASE
            );
            let raw = run_projection(input.clone(), Projection::Raw).unwrap();
            assert!(raw.is_current(&input.identity, &normal.draft_hash, &normal.engine_revision));
            assert!(raw.diagnostics.is_empty());
            let wire = serde_json::to_value(raw.outcome).unwrap();
            assert_eq!(wire["state"], "partial");
            let view = &wire["view"];
            assert_eq!(view["authored_pipeline"], true);
            assert_eq!(view["stages"].as_array().unwrap().len(), 7);
            for absent in [
                "authored_composition",
                "pipeline_variables",
                "variable_lineage",
                "channel_provenance",
            ] {
                assert!(view.get(absent).is_none(), "{absent}");
            }
        }
    }

    #[test]
    fn raw_requires_an_isolated_base_pipeline() {
        for text in [
            "pipeline: [",
            include_str!("../../../examples/pipelines/compositions/clean_names.comp.yaml"),
            include_str!("../../../examples/pipelines/customer_clean.yaml"),
            &BASE.replace("./data/orders.csv", "../other.csv"),
            &format!("{BASE}\n# ${{HOME}}"),
        ] {
            let raw = run_projection(request(text), Projection::Raw).unwrap();
            assert_eq!(raw.outcome, CompileOutcome::Rejected);
            assert!(!raw.diagnostics.is_empty());
        }
        let mut input = request(BASE);
        input.identity.channel = Some("express".into());
        assert_eq!(
            project(input, Schemas::new(), Projection::Raw, None),
            Err(WorkspaceError::InvalidRequest)
        );
        let mut input = request(BASE);
        input.identity.inputs_revision = "stale".into();
        assert_eq!(
            project(input, Schemas::new(), Projection::Raw, None),
            Err(WorkspaceError::StaleInputs)
        );
        let mut input = request(BASE);
        input.identity.target = "other".into();
        assert_eq!(
            run_projection(input, Projection::Raw),
            Err(WorkspaceError::InvalidRequest)
        );
    }

    #[test]
    fn standalone_composition_reports_only_authored_evidence() {
        let source = include_str!("../../../examples/pipelines/compositions/clean_names.comp.yaml");
        let input = request(source);
        let result = run(input.clone()).unwrap();
        assert_eq!(result.identity, input.identity);
        let CompileOutcome::Partial(view) = result.outcome else {
            panic!("expected an authored composition");
        };
        assert!(view.authored_composition);
        assert!(view.variable_lineage.is_none());
        assert!(view.graph.stages[2].fields.is_empty());
        assert!(view.graph.field_edges.iter().all(|edge| edge.to_node != 2));
        assert!(
            view.graph
                .connections
                .iter()
                .any(|edge| edge.from == 1 && edge.to == 2)
        );
        assert_eq!(
            view.graph
                .stages
                .iter()
                .map(|s| s.id.as_str())
                .collect::<Vec<_>>(),
            ["port:in:names", "normalize_names", "port:out:cleaned"]
        );
        assert!(view.graph.field_edges.iter().any(|edge| edge.from_node == 0
            && edge.to_node == 1
            && edge.from_field == "first_name"
            && edge.to_field == "full_name"));
        for invalid in ["_compose: [", "_compose: ${HOME}"] {
            let response = run(request(invalid)).unwrap();
            assert!(matches!(response.outcome, CompileOutcome::Rejected));
            assert!(!response.diagnostics.is_empty());
        }
        let nested = format!(
            "{}nodes:\n  - type: composition\n    name: normalize_names\n    input: names\n    use: ./other.comp.yaml\n    inputs:\n      names: names\n",
            source.split_once("nodes:").unwrap().0
        );
        let result = run(request(&nested)).unwrap();
        assert!(matches!(result.outcome, CompileOutcome::Rejected));
        assert!(
            result.diagnostics[0]
                .message
                .contains("Nested compositions")
        );
        let mut named = input;
        named.identity.target = "clean_names".into();
        assert_eq!(run(named), Err(WorkspaceError::InvalidRequest));
    }

    #[test]
    fn composition_omits_unknown_edges_but_keeps_row_reasons() {
        use klinx_core::pipeline_view::Precision;
        let source = include_str!("../../../examples/pipelines/compositions/fiscal_date.comp.yaml");
        let result = run(request(source)).unwrap();
        assert!(
            result
                .diagnostics
                .iter()
                .any(|d| d.severity == Severity::Warning)
        );
        let CompileOutcome::Partial(view) = result.outcome else {
            panic!("expected composition");
        };
        assert!(
            view.graph
                .field_edges
                .iter()
                .all(|edge| edge.precision != Precision::Unknown)
        );
        assert!(
            view.graph
                .stages
                .iter()
                .flat_map(|s| &s.fields)
                .any(|field| field.lineage_precision == Precision::Unknown
                    && !field.precision_reason.is_empty())
        );
    }

    #[test]
    fn workspace_template_metadata_requires_a_supported_pipeline() {
        let raw = klinx_core::templates::BUNDLED_TEMPLATES[0].1;
        assert_eq!(describe(raw).unwrap().name, "CSV Transform");
        for invalid in [
            raw.replace("CSV Transform", "  "),
            raw.replace("CSV Transform", &"🎵".repeat(51)),
            raw.replace("CSV Transform", "${NAME}"),
            raw.replace("CSV Transform", "two\\nlines"),
            raw.replace("_template:", "other:"),
            format!("_template: {{}}\n{raw}"),
            raw.split("pipeline:").next().unwrap().to_string(),
        ] {
            assert!(describe(&invalid).is_none(), "{invalid}");
        }
    }

    #[test]
    fn bundled_starters_resolve_in_the_authoring_compiler() {
        use klinx_core::templates::{BUNDLED_TEMPLATES, strip_template_block};
        for (id, raw) in BUNDLED_TEMPLATES {
            let body = strip_template_block(raw);
            let result = run(request(&body)).unwrap();
            assert!(
                matches!(result.outcome, CompileOutcome::Resolved(_)),
                "{id}: {:?}",
                result.diagnostics
            );
        }
    }

    #[test]
    fn missing_input_never_selects_a_neighbor_after_expansion() {
        let merge = include_str!("../../../examples/pipelines/multi_source_session.yaml");
        for inputs in ["[ghost$$, ghost$]", "[ghost$$$$, ghost$$]"] {
            let text = merge.replace("[src_web, src_mobile]", inputs);
            let response = run(request(&text)).unwrap();
            let mut errors = response
                .diagnostics
                .iter()
                .filter(|d| d.message.starts_with("E004"))
                .peekable();
            assert!(errors.peek().is_some());
            assert!(errors.all(|d| d.range.is_none()));
        }
    }

    #[test]
    fn missing_input_requires_an_unambiguous_literal() {
        let merge = include_str!("../../../examples/pipelines/multi_source_session.yaml");
        for (text, expected) in [
            (
                BASE.replace("orders: normalize_fields", "orders: ghost"),
                Some("ghost"),
            ),
            (
                BASE.replace("input: orders", r#"input: "missing\u005forders""#),
                None,
            ),
            (
                merge.replace("[src_web, src_mobile]", "[ghost, ghost]"),
                None,
            ),
            (
                merge.replace("[src_web, src_mobile]", "[ghost, src_mobile]"),
                Some("ghost"),
            ),
        ] {
            let response = run(request(&text)).unwrap();
            let error = response
                .diagnostics
                .iter()
                .find(|d| d.message.starts_with("E004"))
                .unwrap();
            assert_eq!(
                error
                    .range
                    .as_ref()
                    .map(|r| &text[r.start as usize..r.end as usize]),
                expected
            );
        }
    }

    #[test]
    fn missing_input_selects_the_original_scalar() {
        for token in [
            "missing_orders",
            "missing_orders.port",
            "'missing_orders'",
            "\"missing_orders\"",
        ] {
            let text = format!(
                "# café $$$$\n{}",
                BASE.replace("input: orders", &format!("input: {token} # missing_orders"))
            )
            .replace('\n', "\r\n");
            let response = run(request(&text)).unwrap();
            let error = response
                .diagnostics
                .iter()
                .find(|d| d.message.starts_with("E004"))
                .unwrap();
            let range = error.range.clone().expect("reference location");
            assert_eq!(&text[range.start as usize..range.end as usize], token);
        }
    }

    #[test]
    fn warning_points_at_original_node_line() {
        let source = "# café 🧪
pipeline:
  name: names
nodes:
  - type: source
    name: records
    config:
      name: records
      type: csv
      path: records.csv
      schema:
        - { name: id, type: string }
  - type: sink
    name: Records
    input: records
    config:
      name: Records
      type: csv
      path: output.csv
";
        for text in [
            source.to_owned(),
            source.replace('\n', "\r\n"),
            source.replace("café", "café $$$$$$$$$$$$$$$$"),
        ] {
            let response = run(request(&text)).unwrap();
            let warning = response
                .diagnostics
                .iter()
                .find(|d| d.message.starts_with("W002"))
                .unwrap();
            assert!(matches!(response.outcome, CompileOutcome::Resolved(_)));
            let range = warning.range.clone().expect("compiler node location");
            assert_eq!(
                &text[range.start as usize..range.end as usize],
                "- type: sink"
            );

            let invalid = text.replace("input: records", "input: Records");
            let response = run(request(&invalid)).unwrap();
            assert!(matches!(response.outcome, CompileOutcome::Rejected));
            let error = response
                .diagnostics
                .iter()
                .find(|d| d.message.starts_with("E002"))
                .unwrap();
            assert_eq!(error.range, Some(range));
        }
    }

    #[test]
    fn compile_uses_unsaved_text_and_full_identity() {
        let draft = BASE
            .replace("is_high_value", "changed_flag")
            .replace("name: order_fulfillment", "name: renamed_pipeline")
            .replace('\n', "\r\n");
        let input = request(&draft);
        let response = run(input.clone()).unwrap();
        assert_eq!(response.schema_version, CompileSchema::V1);
        assert!(response.is_current(
            &input.identity,
            &ContentHash(format!("sha256:{:x}", Sha256::digest(draft.as_bytes()))),
            &engine_revision().unwrap()
        ));
        let CompileOutcome::Resolved(graph) = response.outcome else {
            panic!("unexpected diagnostics: {:?}", response.diagnostics)
        };
        let evidence = graph.variable_lineage.expect("compiled variable evidence");
        assert!(evidence.has_valid_references());
        assert!(
            evidence
                .reads
                .iter()
                .any(|read| read.key == "high_value_threshold"
                    && read.field.as_deref() == Some("changed_flag"))
        );
        assert!(
            evidence
                .impacts
                .iter()
                .any(|impact| impact.field.as_deref() == Some("changed_flag"))
        );
        let graph = graph.graph;
        assert_eq!(graph.stages.len(), 7);
        assert_eq!(
            graph.stages.iter().map(|s| s.fields.len()).sum::<usize>(),
            91
        );
        assert!(
            graph
                .field_edges
                .iter()
                .any(|edge| edge.to_field == "changed_flag")
        );
        assert!(
            !graph
                .field_edges
                .iter()
                .any(|edge| edge.to_field == "is_high_value")
        );
    }

    #[test]
    fn do_not_echo_unsupported_or_stale_identity() {
        let mut input = request(BASE);
        input.identity.channel = Some("express".into());
        assert_eq!(compile(input), Err(WorkspaceError::InvalidRequest));
        let mut input = request(BASE);
        input.identity.inputs_revision = "different".into();
        assert_eq!(compile(input), Err(WorkspaceError::StaleInputs));
        let mut input = request(BASE);
        input.identity.draft_revision.clear();
        assert_eq!(compile(input), Err(WorkspaceError::InvalidRequest));
        let mut input = request(BASE);
        input.identity.target = "other_pipeline".into();
        assert_eq!(run(input), Err(WorkspaceError::InvalidRequest));
        assert_eq!(
            compile(request(&"x".repeat(MIB as usize + 1))),
            Err(WorkspaceError::InvalidRequest)
        );
    }

    #[test]
    fn unsupported_dependencies_and_invalid_edits_have_no_graph() {
        for source in [
            String::from("pipeline: ["),
            BASE.replace("input: orders", "input: nowhere"),
            include_str!("../../../examples/pipelines/customer_clean.yaml").to_owned(),
            BASE.replace("./data/orders.csv", "../other/orders.csv"),
            BASE.replace("./output/errors.csv", "../other/errors.csv"),
            BASE.replace(
                "./output/priority_report.json",
                "./output/priority_report.json\n      schema: output.schema.yaml",
            ),
            BASE.replace(
                "name: order_fulfillment",
                "name: order_fulfillment\n  rules_path: rules.yaml",
            ),
            BASE.replace(
                "path: ./data/orders.csv",
                "path: ./data/orders.csv\n      format_schema: orders.schema.yaml",
            ),
        ] {
            let response = run(request(&source)).unwrap();
            assert_eq!(response.outcome, CompileOutcome::Rejected);
            assert!(!response.diagnostics.is_empty());
        }
    }

    #[test]
    fn interpolation_is_refused_before_parsing_even_in_comments() {
        for suffix in ["\0", "# ${HOME}", "# ${NOT_SET:-default}"] {
            let response = run(request(&format!("{BASE}\n{suffix}"))).unwrap();
            assert_eq!(response.outcome, CompileOutcome::Rejected);
            assert_eq!(
                response.diagnostics,
                vec![error(
                    "Environment interpolation and NUL bytes are unsupported."
                )]
            );
        }
    }
}
