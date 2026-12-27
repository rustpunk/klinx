//! The steps inside the shared steps of a draft.
//!
//! An output can be attached to a step of the pipeline itself, but not to one
//! inside a call. The engine tells of those while it runs. Each call becomes a
//! pipeline of its own here, whose sources are the inputs of the call, so that
//! the same questions can be asked of it.
use super::*;
use clinker_exec::executor::{Step, StepEmit, StepObserver, StepState};
use clinker_exec::preview::{Record, Value};
use clinker_plan::yaml::Spanned;
use klinx_core::snapshot::{SharedFile, SharedSteps};

/// The names of the calls around a step, outermost first, and then its own.
type Place = Vec<String>;

/// What became of a step.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum State {
    /// The run never came to it.
    #[default]
    Never,
    Finished,
    Failed,
    /// Another step ended the run while this one was at work.
    Stopped,
}

/// The steps of one call.
pub(super) struct Body<'a> {
    pub calls: Vec<String>,
    /// First the inputs of the call as sources, then its steps.
    pub stages: Vec<Stage>,
    nodes: Vec<Option<&'a Spanned<PipelineNode>>>,
}

/// Describe a call as a step. `inner` are the steps it runs.
fn call(node: &PipelineNode, file: &SharedFile, inner: &[Stage]) -> Stage {
    let mut result = stage(node);
    result.kind = Kind::Composition;
    let mut ends = file.outputs.iter();
    result.end = ends.next().map(|(_, from)| read(from));
    // Clinker hands the records of the first output to whoever reads any of
    // them. A table of another one would hold the wrong records.
    result.outputs.extend(ends.map(|(port, _)| Output {
        port: Some(port.clone()),
        table: None,
    }));
    // The steps whose records reach the output, other than by a look-up.
    let mut reached: Vec<&str> = result.end.iter().map(|end| end.stage.as_str()).collect();
    let mut at = 0;
    while let Some(name) = reached.get(at).copied() {
        at += 1;
        let Some(found) = inner.iter().find(|s| s.name == name) else {
            continue;
        };
        result.regroups |= found.kind == Kind::Aggregate || found.regroups;
        for input in found.inputs.iter().filter(|i| !i.lookup) {
            if !reached.contains(&input.stage.as_str()) {
                reached.push(&input.stage);
            }
        }
    }
    let lookup = |port: &String| !reached.contains(&port.as_str());
    if let PipelineNode::Composition { inputs, .. } = node {
        for port in &file.inputs {
            let Some(from) = inputs.get(port) else {
                continue;
            };
            result.ports.push(port.clone());
            result.inputs.push(Input {
                lookup: lookup(port),
                ..read(from)
            });
        }
    }
    result.splits = inner.iter().any(|s| s.kind == Kind::Route || s.splits);
    result
}

/// A reference as a call writes it.
fn read(from: &str) -> Input {
    let (stage, port) = match from.split_once('.') {
        Some((stage, port)) => (stage, Some(port.to_owned())),
        None => (from, None),
    };
    Input {
        stage: stage.to_owned(),
        port,
        lookup: false,
    }
}

/// Describe the steps of a pipeline and those of every call in it.
pub(super) fn stages<'a>(
    config: &PipelineConfig,
    shared: &'a SharedSteps,
) -> (Vec<Stage>, Vec<Body<'a>>) {
    let mut bodies: Vec<Body> = vec![];
    let describe = |node: &PipelineNode, around: &[String], known: &[Body]| {
        let own = [around, &[node.name().to_owned()]].concat();
        let file = shared.calls.iter().find(|(calls, _)| *calls == own);
        let file = file.and_then(|(_, path)| shared.files.get(path));
        let inner = known.iter().find(|body| body.calls == own);
        match (file, inner) {
            (Some(file), Some(inner)) => call(node, file, &inner.stages),
            _ => stage(node),
        }
    };
    // A call comes before those inside it, which it is described by.
    for (calls, path) in shared.calls.iter().rev() {
        let Some(file) = shared.files.get(path) else {
            continue;
        };
        let ports = file.inputs.iter().map(|port| Stage {
            kind: Kind::Source,
            ..plain(port)
        });
        let own = (file.nodes.iter()).map(|node| describe(&node.value, calls, &bodies));
        let mut stages: Vec<Stage> = ports.chain(own).collect();
        settle_ports(&mut stages);
        let nodes = (file.inputs.iter().map(|_| None))
            .chain(file.nodes.iter().map(Some))
            .collect();
        bodies.push(Body {
            calls: calls.clone(),
            stages,
            nodes,
        });
    }
    bodies.reverse();
    let mut stages: Vec<Stage> = (config.nodes.iter())
        .map(|node| describe(&node.value, &[], &bodies))
        .collect();
    settle_ports(&mut stages);
    (stages, bodies)
}

/// Every step of a draft as if none were shared: a call passes on what its last
/// step does, and an input of a call what the step before the call does.
pub(super) struct Flat<'a> {
    pub stages: Vec<Stage>,
    pub nodes: Vec<Option<&'a Spanned<PipelineNode>>>,
}

fn full(around: &[String], name: &str) -> String {
    let mut all = around.join(".");
    if !all.is_empty() {
        all.push('.');
    }
    all + name
}

impl<'a> Flat<'a> {
    pub(super) fn new(config: &'a PipelineConfig, stages: &[Stage], bodies: &[Body<'a>]) -> Self {
        let mut flat = Self {
            stages: vec![],
            nodes: vec![],
        };
        let within = |around: &[String], input: &Input| Input {
            stage: full(around, &input.stage),
            ..input.clone()
        };
        let top = stages.iter().zip(config.nodes.iter().map(Some));
        let all = top
            .map(|(stage, node)| (&[][..], stage, node))
            .chain(bodies.iter().flat_map(|body| {
                (body.stages.iter().zip(body.nodes.iter().copied()))
                    .map(|(stage, node)| (&body.calls[..], stage, node))
            }));
        for (around, stage, node) in all {
            let inputs = if stage.kind == Kind::Composition {
                let own = [around, std::slice::from_ref(&stage.name)].concat();
                stage.end.iter().map(|end| within(&own, end)).collect()
            } else if let (None, Some((name, outer))) = (node, around.split_last()) {
                let steps = match outer {
                    [] => stages,
                    _ => bodies
                        .iter()
                        .find(|body| body.calls == outer)
                        .map_or(&[][..], |body| &body.stages),
                };
                let call = steps.iter().find(|step| step.name == *name);
                let given = call.and_then(|call| {
                    let at = call.ports.iter().position(|port| *port == stage.name)?;
                    call.inputs.get(at)
                });
                given
                    .map(|input| within(outer, input))
                    .into_iter()
                    .collect()
            } else {
                stage.inputs.iter().map(|i| within(around, i)).collect()
            };
            flat.stages.push(Stage {
                name: full(around, &stage.name),
                inputs,
                ..stage.clone()
            });
            flat.nodes.push(node);
        }
        flat
    }

    /// Put what was found out back into the steps it was found out of.
    pub(super) fn tell(self, stages: &mut [Stage], bodies: &mut [Body]) {
        let own = bodies.iter_mut().flat_map(|body| &mut body.stages);
        for (stage, found) in stages.iter_mut().chain(own).zip(self.stages) {
            stage.varies = found.varies;
            stage.by_time = found.by_time;
            stage.timed = found.timed;
            stage.stamps = found.stamps;
        }
        // What the steps of a call set, the call sets.
        for index in (0..bodies.len()).rev() {
            let set: Vec<String> = (bodies[index].stages.iter())
                .flat_map(|s| s.stamps.clone())
                .collect();
            let calls = bodies[index].calls.clone();
            let Some((name, outer)) = calls.split_last() else {
                continue;
            };
            let steps = match outer {
                [] => &mut *stages,
                _ => match bodies.iter_mut().find(|body| body.calls == outer) {
                    Some(body) => &mut body.stages[..],
                    None => continue,
                },
            };
            if let Some(call) = steps.iter_mut().find(|step| step.name == *name) {
                let timed = call.timed.iter();
                call.stamps = timed.filter(|f| set.contains(f)).cloned().collect();
            }
        }
    }
}

/// Hears what a run says of its steps.
pub(super) struct Watch {
    /// The steps whose records to keep.
    wanted: HashSet<Place>,
    left: Arc<Mutex<u64>>,
    /// Set when a record did not fit.
    full: Arc<AtomicBool>,
    heard: Mutex<Heard>,
}

#[derive(Default)]
pub(super) struct Heard {
    states: HashMap<Place, State>,
    /// By step and output.
    tables: HashMap<(Place, Option<String>), Given>,
}

/// The records of one output, and the names of their fields.
#[derive(Default)]
struct Given {
    rows: Vec<u8>,
    fields: HashSet<String>,
}

impl Watch {
    pub(super) fn new(
        bodies: &[Body],
        keep: bool,
        left: Arc<Mutex<u64>>,
        full: Arc<AtomicBool>,
    ) -> Arc<Self> {
        let steps = bodies.iter().filter(|_| keep).flat_map(|body| {
            let place = |s: &Stage| [&body.calls[..], std::slice::from_ref(&s.name)].concat();
            body.stages.iter().map(place)
        });
        Arc::new(Self {
            wanted: steps.collect(),
            left,
            full,
            heard: Mutex::default(),
        })
    }

    pub(super) fn heard(&self) -> Heard {
        std::mem::take(&mut *self.heard.lock().unwrap_or_else(|e| e.into_inner()))
    }
}

fn place(step: &Step<'_>) -> Place {
    [step.calls, &[step.name.to_owned()]].concat()
}

impl StepObserver for Watch {
    fn state(&self, step: Step<'_>, state: StepState) {
        let state = match state {
            // It ends every step that it starts, unless the run itself breaks.
            StepState::Started | StepState::Stopped => State::Stopped,
            StepState::Finished => State::Finished,
            StepState::Failed => State::Failed,
        };
        let mut heard = self.heard.lock().unwrap_or_else(|e| e.into_inner());
        heard.states.insert(place(&step), state);
    }

    fn emitted(&self, emit: StepEmit<'_>) {
        let place = place(&emit.step);
        if !self.wanted.contains(&place) || self.full.load(Ordering::Relaxed) {
            return;
        }
        let mut heard = self.heard.lock().unwrap_or_else(|e| e.into_inner());
        let given = heard
            .tables
            .entry((place, emit.port.map(str::to_owned)))
            .or_default();
        let mut left = self.left.lock().unwrap_or_else(|e| e.into_inner());
        if emit.again {
            *left += given.rows.len() as u64;
            *given = Given::default();
        }
        for (record, id) in emit.rows {
            for (name, _) in record.iter_user_fields() {
                if !given.fields.contains(name) {
                    given.fields.insert(name.to_owned());
                }
            }
            let before = given.rows.len();
            let row = Row {
                record,
                number: id.ordinal(),
            };
            let written = serde_json::to_writer(&mut given.rows, &row);
            given.rows.push(b'\n');
            match left.checked_sub((given.rows.len() - before) as u64) {
                Some(less) if written.is_ok() => *left = less,
                // Counts come from these rows. Fail instead of keeping some.
                _ => {
                    self.full.store(true, Ordering::Relaxed);
                    return;
                }
            }
        }
    }
}

/// A record in the form that the attached outputs give it.
struct Row<'a> {
    record: &'a Record,
    number: u64,
}

impl Serialize for Row<'_> {
    fn serialize<S: serde::Serializer>(&self, to: S) -> Result<S::Ok, S::Error> {
        let fields = self.record.iter_user_fields();
        let mut map: Vec<(&str, Json)> = (fields.filter(|(name, _)| !name.starts_with('$')))
            .map(|(name, value)| (name, Json::Value(value)))
            .collect();
        let source = match self.record.get("$source.name") {
            Some(Value::String(name)) => name.as_str(),
            _ => "<merged>",
        };
        map.push((ROW, Json::Number(self.number)));
        map.push((ORIGIN, Json::Text(source)));
        to.collect_map(map)
    }
}

enum Json<'a> {
    Value(&'a Value),
    Number(u64),
    Text(&'a str),
}

impl Serialize for Json<'_> {
    fn serialize<S: serde::Serializer>(&self, to: S) -> Result<S::Ok, S::Error> {
        let value = match self {
            Self::Value(value) => value,
            Self::Number(number) => return to.serialize_u64(*number),
            Self::Text(text) => return to.serialize_str(text),
        };
        match value {
            Value::Null => to.serialize_unit(),
            Value::Bool(value) => to.serialize_bool(*value),
            Value::Integer(value) => to.serialize_i64(*value),
            Value::Float(value) if value.is_finite() => to.serialize_f64(*value),
            // JSON has no such numbers, so they are text as in a CSV output.
            Value::Float(value) => to.collect_str(value),
            Value::Decimal(value) => to.collect_str(value),
            Value::String(value) => to.serialize_str(value.as_str()),
            Value::Date(value) => to.collect_str(value),
            Value::DateTime(value) => to.collect_str(value),
            Value::Array(all) => to.collect_seq(all.into_iter().map(Json::Value)),
            // A backslash marks a name that a format could take for its own.
            Value::Map(all) => to.collect_map(all.iter().map(|(name, value)| {
                let name: &str = name.as_ref();
                (name.strip_prefix('\\').unwrap_or(name), Json::Value(value))
            })),
        }
    }
}

impl Heard {
    /// Say what became of each step. One that was never heard of never started.
    pub(super) fn settle(&self, stages: &mut [Stage], around: &[String]) {
        for stage in stages {
            let place = [around, std::slice::from_ref(&stage.name)].concat();
            stage.state = self.states.get(&place).copied().unwrap_or(State::Never);
        }
    }

    /// The outputs attached to a step run after it. Where the run ended before
    /// they did, what they hold says nothing about a step that was done.
    pub(super) fn doubt(&self, stages: &mut [Stage]) {
        let done = |tap: usize| {
            let place = vec![format!("{TAP}{tap}_out")];
            self.states.get(&place) == Some(&State::Finished)
        };
        for stage in stages.iter_mut().filter(|s| s.state == State::Finished) {
            stage.matched = stage.matched.filter(|tap| done(*tap));
            for output in &mut stage.outputs {
                output.table = output.table.filter(|tap| done(*tap));
            }
        }
    }

    /// The report on one call, with its records.
    pub(super) fn report(&mut self, body: Body, whole: &Report) -> (Within, Vec<Vec<u8>>) {
        let Body {
            calls, mut stages, ..
        } = body;
        self.settle(&mut stages, &calls);
        let (mut tables, mut known) = (vec![], vec![]);
        for stage in &mut stages {
            let place = [&calls[..], std::slice::from_ref(&stage.name)].concat();
            // Only the first output of a call is told of, as for a tap.
            for output in &mut stage.outputs {
                if stage.kind == Kind::Composition && output.port.is_some() {
                    continue;
                }
                let found = self.tables.remove(&(place.clone(), output.port.clone()));
                // A step that is done and was not told of could have given any.
                if found.is_none() && stage.state == State::Finished {
                    continue;
                }
                output.table = Some(tables.len());
                let given = found.unwrap_or_default();
                known.push(given.fields.into_iter().collect());
                tables.push(given.rows);
            }
        }
        let stops = whole
            .stops
            .iter()
            .filter_map(|stop| stop.inside(&calls))
            .collect();
        let report = Report {
            stages,
            inputs: vec![],
            tables: vec![],
            known,
            stops,
            columns: whole.columns.clone(),
            files: whole.files.clone(),
            // An output in there writes nothing (clinker issue 1242).
            written: Some(0),
            together: false,
            varies: whole.varies,
            by_time: whole.by_time,
            failure: None,
            within: vec![],
            keys: vec![],
            held: vec![],
        };
        (Within { calls, report }, tables)
    }
}
