//! The records of one finished test run, and the questions asked of them.
//!
//! Every distinct value is stored once and each column is a list of value
//! numbers. A field that passes unchanged through ten stages therefore costs
//! ten small lists and one copy of its text.
use crate::compile::trial::{Input, Kind, Leaves, ORIGIN, ROW, Report, Stage, Stop};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::cmp::Ordering;
use std::collections::{BTreeMap, HashMap};

const NONE: u32 = u32::MAX;
const PAGE: usize = 200;
/// The most one run may hold. Records that share few fields would otherwise
/// need far more room here than in the text the engine produced.
const MOST: usize = 512 * 1024 * 1024;

enum Cell {
    Null,
    Text(Box<str>),
    Number(Box<str>),
    Bool(bool),
    /// A list or map, as JSON.
    Nested(Box<str>),
}

impl Cell {
    fn wire(&self) -> Value {
        match self {
            Self::Null => Value::Null,
            Self::Text(text) => json!(text),
            // Digits survive as text. A JavaScript number would round some.
            Self::Number(text) => json!({ "n": text }),
            Self::Bool(value) => json!({ "b": value }),
            Self::Nested(text) => json!({ "j": text }),
        }
    }
    fn text(&self) -> &str {
        match self {
            Self::Null => "",
            Self::Text(t) | Self::Number(t) | Self::Nested(t) => t,
            Self::Bool(true) => "true",
            Self::Bool(false) => "false",
        }
    }
    /// Numbers, then text, then nothing. `numeric` reads text as numbers.
    fn compare(&self, other: &Self, numeric: bool) -> Ordering {
        let kind = |cell: &Self| match cell {
            Self::Number(_) => 0,
            _ if cell.text().is_empty() => 2,
            _ if numeric => 0,
            _ => 1,
        };
        let (a, b) = (self.text(), other.text());
        kind(self)
            .cmp(&kind(other))
            .then_with(|| match kind(self) {
                0 => compare(a, b).unwrap_or(Ordering::Equal),
                _ => Ordering::Equal,
            })
            .then_with(|| a.cmp(b))
    }
}

/// Sign, whole digits and decimals of a plain number, without padding.
fn plain(text: &str) -> Option<(bool, &str, &str)> {
    let (negative, rest) = match text.strip_prefix('-') {
        Some(rest) => (true, rest),
        None => (false, text),
    };
    let (whole, part) = rest.split_once('.').unwrap_or((rest, ""));
    if whole.is_empty() || !(whole.bytes().chain(part.bytes())).all(|b| b.is_ascii_digit()) {
        return None;
    }
    let (whole, part) = (whole.trim_start_matches('0'), part.trim_end_matches('0'));
    Some((negative && (whole, part) != ("", ""), whole, part))
}

fn float(text: &str) -> Option<f64> {
    let plain = |b: u8| b.is_ascii_digit() || b"+-.eE".contains(&b);
    text.parse()
        .ok()
        .filter(|n: &f64| n.is_finite() && text.bytes().all(plain))
}

/// Compare two numbers by their digits, so long ones are not rounded first.
fn compare(a: &str, b: &str) -> Option<Ordering> {
    let (Some(x), Some(y)) = (plain(a), plain(b)) else {
        return Some(float(a)?.total_cmp(&float(b)?));
    };
    if x.0 != y.0 {
        return Some(y.0.cmp(&x.0));
    }
    let size =
        x.1.len()
            .cmp(&y.1.len())
            .then_with(|| (x.1, x.2).cmp(&(y.1, y.2)));
    Some(if x.0 { size.reverse() } else { size })
}

/// Text that is a number written the usual way, unlike a code such as `007`.
fn counts(text: &str) -> bool {
    let digits = text.trim_start_matches('-');
    float(text).is_some() && (!digits.starts_with('0') || digits == "0" || digits.starts_with("0."))
}

struct Column {
    name: String,
    values: Vec<u32>,
}

struct Table {
    columns: Vec<Column>,
    row: Vec<u32>,
    origin: Vec<u32>,
    len: usize,
    /// Records a source could not read, by their place among the rejected.
    /// They follow the ones it could.
    rejected: Vec<u32>,
}

/// A record at a stage: one it passed on, or one that ended there.
#[derive(Clone, Copy)]
struct Event {
    table: u32,
    row: u32,
    outcome: u32,
    /// The event at an earlier stage that this record came from.
    parent: Parent,
}

#[derive(Clone, Copy, PartialEq)]
struct Parent {
    stage: u32,
    event: u32,
}

const UNKNOWN: Parent = Parent {
    stage: NONE,
    event: NONE,
};

#[derive(Clone, Serialize)]
struct Outcome {
    key: String,
    /// `read`, `passed`, `to`, `matched`, `unmatched`, `left_out`,
    /// `stopped`, `groups` or `written`.
    kind: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    port: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    reason: Option<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    category: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    field: Option<String>,
    ends: bool,
}

struct Level {
    stage: Stage,
    events: Vec<Event>,
    outcomes: Vec<Outcome>,
    fields: Vec<String>,
    /// For a group stage: the group each arriving record joined, by the
    /// arriving stage and event.
    joined: HashMap<(u32, u32), u32>,
    /// Why records cannot be traced to the stage before, if they cannot.
    traced: bool,
    /// Records could be counted here at all.
    seen: bool,
    received: u64,
    /// Which rejected record an event is.
    stops: HashMap<u32, u32>,
}

pub(super) struct Capture {
    cells: Vec<Cell>,
    tables: Vec<Table>,
    levels: Vec<Level>,
    /// Every row of the engine's error output, in its order.
    stops: Vec<Stop>,
    /// The fields of those records.
    errors: Table,
    kinds: Vec<ErrorKind>,
    /// The kind of each rejected record.
    kind_of: Vec<u32>,
    /// The stage and event of each rejected record that has one.
    spots: HashMap<u32, (u32, u32)>,
    files: Vec<Option<String>>,
    errors_file: bool,
    together: bool,
    failure: Option<String>,
}

/// Rejected records that share a stage and a reason.
#[derive(Clone, PartialEq, Eq, Hash, Serialize)]
struct ErrorKind {
    stage: Option<String>,
    reason: String,
    field: String,
    own: bool,
}

/// Rejected records by the stage and source row they are reported for.
type Rejected<'a> = Option<&'a HashMap<u64, Vec<u32>>>;
type ByRow<'a> = HashMap<u64, Vec<(Parent, Option<&'a str>)>>;

#[derive(Debug, PartialEq)]
pub(super) enum Problem {
    /// The worker did not send what its header describes.
    Unreadable,
    TooLarge,
}

#[derive(Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Clause {
    stage: String,
    #[serde(flatten)]
    test: Test,
}

#[derive(Clone, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Test {
    Outcome(String),
    Record(u32),
    Field {
        name: String,
        op: Op,
        #[serde(default)]
        value: String,
    },
}

#[derive(Clone, Copy, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Op {
    /// Equal as a person would say it, whatever the case or padding.
    Is,
    /// This value exactly, as listed in a breakdown.
    Same,
    Contains,
    Above,
    Below,
    Empty,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Sort {
    field: String,
    #[serde(default)]
    descending: bool,
}

type Marks = Vec<Vec<bool>>;

/// Builds tables while watching how much room they take.
struct Builder {
    cells: Vec<Cell>,
    seen: HashMap<String, u32>,
    left: usize,
}

impl Builder {
    fn spend(&mut self, bytes: usize) -> Result<(), Problem> {
        self.left = self.left.checked_sub(bytes).ok_or(Problem::TooLarge)?;
        Ok(())
    }

    fn intern(&mut self, value: Value) -> Result<u32, Problem> {
        let key = serde_json::to_string(&value).map_err(|_| Problem::Unreadable)?;
        if let Some(id) = self.seen.get(&key) {
            return Ok(*id);
        }
        // The text is held twice while building, plus the map's own entry.
        self.spend(2 * key.len() + 3 * size_of::<Cell>())?;
        let id = self.cells.len() as u32;
        self.cells.push(match value {
            Value::Null => Cell::Null,
            Value::Bool(b) => Cell::Bool(b),
            Value::Number(n) => Cell::Number(n.to_string().into()),
            Value::String(s) => Cell::Text(s.into()),
            _ => Cell::Nested(key.as_str().into()),
        });
        self.seen.insert(key, id);
        Ok(id)
    }

    fn add(
        &mut self,
        table: &mut Table,
        index: &mut HashMap<String, usize>,
        record: impl IntoIterator<Item = (String, Value)>,
    ) -> Result<(), Problem> {
        let row = table.len;
        for (name, value) in record {
            let id = self.intern(value)?;
            let column = match name.as_str() {
                ROW => &mut table.row,
                ORIGIN => &mut table.origin,
                _ => {
                    let at = match index.get(&name) {
                        Some(at) => *at,
                        None => {
                            // Earlier records are filled in for a new field.
                            self.spend((row + 1) * size_of::<u32>())?;
                            table.columns.push(Column {
                                name: name.clone(),
                                values: vec![],
                            });
                            index.insert(name, table.columns.len() - 1);
                            table.columns.len() - 1
                        }
                    };
                    &mut table.columns[at].values
                }
            };
            column.resize(row, NONE);
            column.push(id);
        }
        table.len += 1;
        self.spend((table.columns.len() + 2) * size_of::<u32>())
    }
}

impl Table {
    fn empty() -> Self {
        Self {
            columns: vec![],
            row: vec![],
            origin: vec![],
            len: 0,
            rejected: vec![],
        }
    }

    /// Give every column a place for every record.
    fn square(&mut self) {
        for column in &mut self.columns {
            column.values.resize(self.len, NONE);
        }
        self.row.resize(self.len, NONE);
        self.origin.resize(self.len, NONE);
    }
}

impl Capture {
    pub(super) fn new(report: Report, bytes: &[u8]) -> Result<Self, Problem> {
        Self::within(MOST, report, bytes)
    }

    fn within(limit: usize, mut report: Report, mut bytes: &[u8]) -> Result<Self, Problem> {
        let mut builder = Builder {
            cells: vec![Cell::Null],
            seen: HashMap::from([("null".to_owned(), 0)]),
            left: limit,
        };
        let mut stops: HashMap<String, HashMap<u64, Vec<u32>>> = HashMap::new();
        for (index, stop) in report.stops.iter().enumerate() {
            // A record that reaches a split always leaves it unless it failed
            // there. Offering a failure to every split therefore explains
            // only the one where it happened.
            let at: Vec<&str> = match &stop.stage {
                Some(stage) => vec![stage],
                None => report
                    .stages
                    .iter()
                    .filter(|s| s.kind == Kind::Route)
                    .map(|s| s.name.as_str())
                    .collect(),
            };
            for stage in at {
                stops
                    .entry(stage.to_owned())
                    .or_default()
                    .entry(stop.row)
                    .or_default()
                    .push(index as u32);
            }
        }
        let named = |stop: &Stop| -> Vec<(String, Value)> {
            stop.record
                .iter()
                .filter_map(|(at, text)| Some((report.columns.get(*at)?.clone(), json!(text))))
                .collect()
        };
        let mut tables = vec![];
        for (at, length) in report.tables.iter().enumerate() {
            let (table, rest) = bytes
                .split_at_checked(*length as usize)
                .ok_or(Problem::Unreadable)?;
            bytes = rest;
            let mut result = Table::empty();
            let mut index = HashMap::new();
            let table = std::str::from_utf8(table).map_err(|_| Problem::Unreadable)?;
            for line in table.lines() {
                // A run that failed can leave its last line unfinished.
                let Ok(record) = serde_json::from_str::<serde_json::Map<_, _>>(line) else {
                    break;
                };
                builder.add(&mut result, &mut index, record)?;
            }
            let source = report
                .stages
                .iter()
                .find(|s| s.kind == Kind::Source && s.outputs.iter().any(|o| o.table == Some(at)));
            let rejected =
                report.stops.iter().enumerate().filter(|(_, stop)| {
                    source.is_some_and(|s| stop.stage.as_ref() == Some(&s.name))
                });
            for (at, stop) in rejected {
                let mut record = named(stop);
                // The error output does not tell a blank value from none.
                let given: std::collections::HashSet<_> =
                    record.iter().map(|(name, _)| name.clone()).collect();
                record.extend(
                    result
                        .columns
                        .iter()
                        .filter(|c| !given.contains(&c.name))
                        .map(|c| (c.name.clone(), json!(""))),
                );
                record.push((ROW.into(), json!(stop.row)));
                record.push((ORIGIN.into(), json!(stop.origin)));
                builder.add(&mut result, &mut index, record)?;
                result.rejected.push(at as u32);
            }
            result.square();
            tables.push(result);
        }
        let mut errors = Table::empty();
        let mut index = HashMap::new();
        let (mut kinds, mut kind_of) = (vec![], vec![]);
        let mut known = HashMap::new();
        for stop in &report.stops {
            builder.add(&mut errors, &mut index, named(stop))?;
            builder.spend(weight(stop))?;
            let kind = ErrorKind {
                stage: stop.stage.clone(),
                reason: stop.reason.clone(),
                field: stop.field.clone(),
                own: stop.own,
            };
            let at = known.entry(kind.clone()).or_insert_with(|| {
                kinds.push(kind);
                kinds.len() as u32 - 1
            });
            kind_of.push(*at);
        }
        errors.square();
        let mut left = builder.left;
        let mut held = std::mem::take(&mut report.stops);
        for stop in &mut held {
            stop.record = vec![];
        }
        let mut capture = Self {
            cells: builder.cells,
            tables,
            levels: vec![],
            stops: held,
            errors,
            kinds,
            kind_of,
            spots: HashMap::new(),
            files: report.files,
            errors_file: report.errors_file,
            together: report.together,
            failure: report.failure,
        };
        // Authors may declare stages in any order. Build each one after the
        // stages it reads, and keep the authored order for display.
        let names: HashMap<_, _> = report
            .stages
            .iter()
            .enumerate()
            .map(|(i, s)| (s.name.clone(), i))
            .collect();
        let mut built: Vec<Option<Level>> = report.stages.iter().map(|_| None).collect();
        for _ in 0..report.stages.len() {
            for (at, stage) in report.stages.iter().enumerate() {
                if built[at].is_some()
                    || stage
                        .inputs
                        .iter()
                        .any(|i| names.get(&i.stage).is_none_or(|n| built[*n].is_none()))
                {
                    continue;
                }
                let level = capture.level(stage, &built, &names, stops.get(stage.name.as_str()));
                left = left.checked_sub(level.weight()).ok_or(Problem::TooLarge)?;
                built[at] = Some(level);
            }
        }
        capture.levels = built
            .into_iter()
            .collect::<Option<_>>()
            .ok_or(Problem::Unreadable)?;
        for (at, level) in capture.levels.iter().enumerate() {
            for (event, stop) in &level.stops {
                capture.spots.entry(*stop).or_insert((at as u32, *event));
            }
        }
        Ok(capture)
    }

    fn number(&self, cell: u32) -> Option<u64> {
        match self.cells.get(cell as usize)? {
            Cell::Number(text) => text.parse().ok(),
            _ => None,
        }
    }

    /// Unknown after a lookup or group, where the engine merges its inputs.
    fn origin(&self, cell: u32) -> Option<&str> {
        match self.cells.get(cell as usize)? {
            Cell::Text(text) if !text.starts_with('<') => Some(text),
            _ => None,
        }
    }

    fn level(
        &self,
        stage: &Stage,
        built: &[Option<Level>],
        names: &HashMap<String, usize>,
        stops: Rejected<'_>,
    ) -> Level {
        // Everything that arrived, except rows only used to look things up.
        let mut arrived: Vec<Parent> = vec![];
        let mut known = true;
        for input in stage.inputs.iter().filter(|i| !i.lookup) {
            let at = names[&input.stage];
            let Some(level) = &built[at] else { continue };
            known &= level.supplies(input);
            arrived.extend(level.passed(input).map(|event| Parent {
                stage: at as u32,
                event,
            }));
        }
        let source = |p: &Parent| -> Option<Event> {
            built[p.stage as usize]
                .as_ref()?
                .events
                .get(p.event as usize)
                .copied()
        };
        let mut by_row: ByRow<'_> = HashMap::new();
        for parent in &arrived {
            if let Some(event) = source(parent) {
                let table = &self.tables[event.table as usize];
                if let Some(row) = self.number(table.row[event.row as usize]) {
                    by_row
                        .entry(row)
                        .or_default()
                        .push((*parent, self.origin(table.origin[event.row as usize])));
                }
            }
        }
        // Link only when one record can be meant. Never guess from values.
        let find = |row: Option<u64>, origin: Option<&str>| -> Parent {
            let Some(all) = row.and_then(|r| by_row.get(&r)) else {
                return UNKNOWN;
            };
            let mut fits = all
                .iter()
                .filter(|(_, o)| o.is_none() || origin.is_none() || *o == origin);
            match (fits.next(), fits.next()) {
                (Some((parent, _)), None) => *parent,
                _ => UNKNOWN,
            }
        };
        let mut level = Level {
            stage: stage.clone(),
            events: vec![],
            outcomes: vec![],
            fields: vec![],
            joined: HashMap::new(),
            traced: true,
            seen: known,
            received: arrived.len() as u64,
            stops: HashMap::new(),
        };
        let plain = |key: &str, kind| Outcome {
            key: key.into(),
            kind,
            port: None,
            reason: None,
            category: None,
            field: None,
            ends: false,
        };
        if stage.kind == Kind::Sink {
            level.outcomes.push(plain("written", "written"));
            let mut reasons = BTreeMap::new();
            for parent in &arrived {
                if let Some(event) = source(parent) {
                    // Writing can fail as well. Say so only for a record that
                    // cannot be mistaken for another from the same row.
                    let stop = self.stop(&event, stops, &by_row, true);
                    let outcome = stop.map_or(0, |stop| {
                        level.stops.insert(level.events.len() as u32, stop);
                        level.stopped(&mut reasons, &self.stops[stop as usize])
                    });
                    level.events.push(Event {
                        outcome,
                        parent: *parent,
                        ..event
                    });
                }
            }
            level.fields = self.fields(&level.events);
            return level;
        }
        // Which arriving records of a lookup found a match.
        let matched: Option<std::collections::HashSet<(u32, u32)>> = stage.matched.map(|at| {
            let table = &self.tables[at];
            (0..table.len)
                .map(|i| find(self.number(table.row[i]), self.origin(table.origin[i])))
                .filter(|p| *p != UNKNOWN)
                .map(|p| (p.stage, p.event))
                .collect()
        });
        let grouping = stage.kind == Kind::Aggregate;
        for output in &stage.outputs {
            let Some(at) = output.table else {
                level.seen = false;
                continue;
            };
            let table = &self.tables[at];
            let good = table.len - table.rejected.len();
            let first = level.outcomes.len() as u32;
            level.outcomes.extend(match (&output.port, stage.kind) {
                (Some(port), _) => vec![Outcome {
                    port: Some(port.clone()),
                    ..plain(&format!("to:{port}"), "to")
                }],
                (None, Kind::Source) if good == 0 && table.len > 0 => vec![],
                (None, Kind::Source) => vec![plain("read", "read")],
                (None, Kind::Aggregate) => vec![plain("groups", "groups")],
                (None, Kind::Combine) if matched.is_some() => {
                    vec![plain("matched", "matched"), plain("unmatched", "unmatched")]
                }
                _ => vec![plain("passed", "passed")],
            });
            for i in 0..good {
                let parent = if stage.kind == Kind::Source || grouping {
                    UNKNOWN
                } else {
                    find(self.number(table.row[i]), self.origin(table.origin[i]))
                };
                if parent == UNKNOWN && stage.kind != Kind::Source {
                    level.traced = false;
                }
                let outcome = match &matched {
                    Some(found) if output.port.is_none() => {
                        first + u32::from(!found.contains(&(parent.stage, parent.event)))
                    }
                    _ => first,
                };
                level.events.push(Event {
                    table: at as u32,
                    row: i as u32,
                    outcome,
                    parent,
                });
            }
        }
        if stage.kind == Kind::Source {
            self.unread(&mut level);
        }
        if grouping {
            // Groups finish in no fixed order. Show them in key order, so two
            // tests of one draft look the same.
            level.events.sort_by(|a, b| {
                stage
                    .group_by
                    .iter()
                    .map(|field| {
                        let part = |e| self.cell(e, field).unwrap_or(&Cell::Null);
                        part(a).compare(part(b), false)
                    })
                    .find(|o| o.is_ne())
                    .unwrap_or(Ordering::Equal)
            });
        }
        // Without links an unmatched record cannot be told from a matched one.
        if matched.is_some() && !level.traced {
            for event in &mut level.events {
                event.outcome = 0;
            }
            level.outcomes = vec![plain("passed", "passed")];
        }
        level.fields = self.fields(&level.events);
        if grouping {
            // A total that could not be worked out leaves no group behind, and
            // the engine does not say which.
            level.seen &= !stops
                .into_iter()
                .flat_map(HashMap::values)
                .flatten()
                .any(|s| self.stops[*s as usize].reason == "aggregate_finalize");
            let groups = level.events.len();
            self.endings(&mut level, &arrived, built, stops, &by_row, false);
            let ended: std::collections::HashSet<_> = level.events[groups..]
                .iter()
                .map(|e| (e.parent.stage, e.parent.event))
                .collect();
            arrived.retain(|p| !ended.contains(&(p.stage, p.event)));
            level.traced = !stage.selects && self.join(&mut level, groups, &arrived, built);
        }
        // After a failure, a record that did not leave may only be unfinished.
        if stage.kind != Kind::Source
            && !grouping
            && level.traced
            && level.seen
            && self.failure.is_none()
        {
            self.endings(&mut level, &arrived, built, stops, &by_row, true);
        } else if stage.kind == Kind::Source {
            level.received = level.events.len() as u64;
        }
        // Keep the order in which records arrived, whatever became of them.
        if level.traced && stage.kind != Kind::Source && !grouping {
            let position: HashMap<_, _> = arrived
                .iter()
                .enumerate()
                .map(|(i, p)| ((p.stage, p.event), i))
                .collect();
            let mut order: Vec<_> = (0..level.events.len()).collect();
            order.sort_by_key(|i| {
                let p = level.events[*i].parent;
                position.get(&(p.stage, p.event)).copied()
            });
            let moved: HashMap<_, _> = order
                .iter()
                .enumerate()
                .map(|(new, old)| (*old as u32, new as u32))
                .collect();
            level.events = order.iter().map(|i| level.events[*i]).collect();
            level.stops = level.stops.drain().map(|(k, v)| (moved[&k], v)).collect();
        }
        // A test that never uses an outcome should not list it.
        let mut used = vec![false; level.outcomes.len()];
        for event in &level.events {
            used[event.outcome as usize] = true;
        }
        if level.outcomes.len() > 1 && stage.kind == Kind::Combine {
            let keep: Vec<_> = (0..used.len()).filter(|i| used[*i]).collect();
            if !keep.is_empty() {
                let moved: HashMap<_, _> = keep
                    .iter()
                    .enumerate()
                    .map(|(n, o)| (*o as u32, n as u32))
                    .collect();
                level.outcomes = keep.iter().map(|i| level.outcomes[*i].clone()).collect();
                for event in &mut level.events {
                    event.outcome = moved[&event.outcome];
                }
            }
        }
        level
    }

    /// Records a source rejected, placed among the others as they were read.
    fn unread(&self, level: &mut Level) {
        let Some(at) = level.stage.outputs.first().and_then(|o| o.table) else {
            return;
        };
        let table = &self.tables[at];
        if table.rejected.is_empty() {
            return;
        }
        let good = table.len - table.rejected.len();
        let mut reasons = BTreeMap::new();
        for (i, stop) in table.rejected.iter().enumerate() {
            let outcome = level.stopped(&mut reasons, &self.stops[*stop as usize]);
            level.events.push(Event {
                table: at as u32,
                row: (good + i) as u32,
                outcome,
                parent: UNKNOWN,
            });
        }
        level
            .events
            .sort_by_key(|e| self.number(table.row[e.row as usize]));
        for (index, event) in level.events.iter().enumerate() {
            if let Some(stop) = (event.row as usize)
                .checked_sub(good)
                .and_then(|i| table.rejected.get(i))
            {
                level.stops.insert(index as u32, *stop);
            }
        }
    }

    /// The rejected record that an arriving one became, if it did. With
    /// `single`, only when no other record came from the same source row.
    fn stop(
        &self,
        from: &Event,
        stops: Rejected<'_>,
        by_row: &ByRow<'_>,
        single: bool,
    ) -> Option<u32> {
        let table = &self.tables[from.table as usize];
        let row = self.number(table.row[from.row as usize])?;
        let origin = self.origin(table.origin[from.row as usize]);
        let found = stops?.get(&row)?;
        let all = by_row.get(&row)?;
        let alone = all.len() == 1;
        if single && all.iter().filter(|(_, o)| *o == origin).count() > 1 {
            return None;
        }
        found
            .iter()
            .find(|s| alone || origin.is_some_and(|o| self.stops[**s as usize].origin == o))
            .copied()
    }

    /// Records that arrived and did not leave, with the engine's reason.
    /// Unless `silent`, only those for which the engine gave one.
    fn endings(
        &self,
        level: &mut Level,
        arrived: &[Parent],
        built: &[Option<Level>],
        stops: Rejected<'_>,
        by_row: &ByRow<'_>,
        silent: bool,
    ) {
        let left: std::collections::HashSet<_> = level
            .events
            .iter()
            .map(|e| (e.parent.stage, e.parent.event))
            .collect();
        let mut reasons = BTreeMap::new();
        let mut unexplained = None;
        for parent in arrived {
            if left.contains(&(parent.stage, parent.event)) {
                continue;
            }
            let Some(from) = built[parent.stage as usize]
                .as_ref()
                .map(|l| l.events[parent.event as usize])
            else {
                continue;
            };
            let event = level.events.len() as u32;
            let outcome = match self.stop(&from, stops, by_row, false) {
                Some(stop) => {
                    level.stops.insert(event, stop);
                    level.stopped(&mut reasons, &self.stops[stop as usize])
                }
                None if !silent => continue,
                None => *unexplained.get_or_insert_with(|| {
                    level.outcomes.push(Outcome {
                        key: "left_out".into(),
                        kind: "left_out",
                        port: None,
                        reason: Some(match level.stage.leaves {
                            Leaves::Filter => "filter",
                            Leaves::Repeat => "repeat",
                            Leaves::NoMatch => "no_match",
                            Leaves::Unstated => "unstated",
                        }),
                        category: None,
                        field: None,
                        ends: true,
                    });
                    level.outcomes.len() as u32 - 1
                }),
            };
            level.events.push(Event {
                outcome,
                parent: *parent,
                ..from
            });
        }
    }

    /// Give every arriving record its group. The engine can split one key
    /// into several groups, which makes the group of a record uncertain.
    /// The first `count` events are groups, and records that failed follow.
    fn join(
        &self,
        level: &mut Level,
        count: usize,
        arrived: &[Parent],
        built: &[Option<Level>],
    ) -> bool {
        if level.stage.group_by.is_empty() {
            if count == 1 {
                level.joined = arrived.iter().map(|p| ((p.stage, p.event), 0)).collect();
            }
            return count == 1;
        }
        let key = |table: &Table, row: usize| -> Option<Vec<u32>> {
            level
                .stage
                .group_by
                .iter()
                .map(|name| {
                    table.columns.iter().find(|c| c.name == *name).map(|c| {
                        if c.values[row] == NONE {
                            0
                        } else {
                            c.values[row]
                        }
                    })
                })
                .collect()
        };
        let mut groups = HashMap::new();
        for (index, event) in level.events[..count].iter().enumerate() {
            let Some(key) = key(&self.tables[event.table as usize], event.row as usize) else {
                return false;
            };
            if groups.insert(key, index as u32).is_some() {
                return false;
            }
        }
        let mut joined = HashMap::with_capacity(arrived.len());
        for parent in arrived {
            let Some(event) = built[parent.stage as usize]
                .as_ref()
                .map(|l| l.events[parent.event as usize])
            else {
                return false;
            };
            let group = key(&self.tables[event.table as usize], event.row as usize)
                .and_then(|k| groups.get(&k).copied());
            let Some(group) = group else { return false };
            joined.insert((parent.stage, parent.event), group);
        }
        level.joined = joined;
        true
    }

    fn fields(&self, events: &[Event]) -> Vec<String> {
        let mut tables: Vec<_> = events.iter().map(|e| e.table).collect();
        tables.sort_unstable();
        tables.dedup();
        let mut fields = vec![];
        for table in tables {
            for column in &self.tables[table as usize].columns {
                if !fields.contains(&column.name) {
                    fields.push(column.name.clone());
                }
            }
        }
        fields
    }

    fn cell(&self, event: &Event, field: &str) -> Option<&Cell> {
        let column = self.tables[event.table as usize]
            .columns
            .iter()
            .find(|c| c.name == field)?;
        self.cells.get(column.values[event.row as usize] as usize)
    }

    fn find(&self, stage: &str) -> Option<usize> {
        self.levels.iter().position(|l| l.stage.name == stage)
    }

    fn marks(&self, clauses: &[Clause]) -> Option<Option<Marks>> {
        let mut all: Option<Marks> = None;
        for clause in clauses {
            let at = self.find(&clause.stage)?;
            let level = &self.levels[at];
            let mut marks: Marks = self
                .levels
                .iter()
                .map(|l| vec![false; l.events.len()])
                .collect();
            match &clause.test {
                Test::Record(row) => *marks[at].get_mut(*row as usize)? = true,
                Test::Outcome(key) => {
                    let outcome = level.outcomes.iter().position(|o| o.key == *key)? as u32;
                    for (mark, event) in marks[at].iter_mut().zip(&level.events) {
                        *mark = event.outcome == outcome;
                    }
                }
                Test::Field { name, op, value } => {
                    let said = value.trim();
                    if matches!(op, Op::Above | Op::Below) && compare(said, said).is_none() {
                        return None;
                    }
                    let wanted = said.to_lowercase();
                    let numeric = counts(said);
                    for (mark, event) in marks[at].iter_mut().zip(&level.events) {
                        let cell = self.cell(event, name).unwrap_or(&Cell::Null);
                        let text = cell.text();
                        *mark = match op {
                            Op::Empty => text.is_empty(),
                            Op::Same => text == value && !matches!(cell, Cell::Null),
                            Op::Is => {
                                !matches!(cell, Cell::Null)
                                    && (text.trim().to_lowercase() == wanted
                                        || numeric
                                            && counts(text)
                                            && compare(text, said) == Some(Ordering::Equal))
                            }
                            Op::Contains => {
                                !matches!(cell, Cell::Null) && text.to_lowercase().contains(&wanted)
                            }
                            // Exact decimals arrive as text, so text counts too.
                            Op::Above => compare(text, said) == Some(Ordering::Greater),
                            Op::Below => compare(text, said) == Some(Ordering::Less),
                        };
                    }
                }
            }
            self.spread(&mut marks, at);
            match &mut all {
                None => all = Some(marks),
                Some(all) => {
                    for (kept, more) in all.iter_mut().zip(marks) {
                        for (kept, more) in kept.iter_mut().zip(more) {
                            *kept &= more;
                        }
                    }
                }
            }
        }
        Some(all)
    }

    /// Mark where the chosen records came from, then what became of them.
    fn spread(&self, marks: &mut Marks, at: usize) {
        let order = self.order();
        let place = order.iter().position(|i| *i == at).unwrap_or(0);
        for i in order[..=place].iter().rev() {
            let level = &self.levels[*i];
            for ((stage, event), group) in &level.joined {
                if marks[*i][*group as usize] {
                    marks[*stage as usize][*event as usize] = true;
                }
            }
            for (index, event) in level.events.iter().enumerate() {
                if marks[*i][index] && event.parent != UNKNOWN {
                    marks[event.parent.stage as usize][event.parent.event as usize] = true;
                }
            }
        }
        let mut below = vec![false; self.levels.len()];
        below[at] = true;
        for i in &order[place + 1..] {
            let level = &self.levels[*i];
            for ((stage, event), group) in &level.joined {
                if below[*stage as usize] && marks[*stage as usize][*event as usize] {
                    marks[*i][*group as usize] = true;
                    below[*i] = true;
                }
            }
            for (index, event) in level.events.iter().enumerate() {
                let p = event.parent;
                if p != UNKNOWN
                    && below[p.stage as usize]
                    && marks[p.stage as usize][p.event as usize]
                {
                    marks[*i][index] = true;
                    below[*i] = true;
                }
            }
        }
    }

    /// The stages where a condition on this one cannot be answered. Records
    /// are not followed through rows that were only looked up, or past a
    /// stage that does not say which records it made its own from.
    fn unanswered(&self, at: usize) -> Vec<bool> {
        #[derive(Clone, Copy, PartialEq, PartialOrd)]
        enum Reach {
            Apart,
            Followed,
            Lost,
        }
        let order = self.order();
        let place = order.iter().position(|i| *i == at).unwrap_or(0);
        let mut reach = vec![Reach::Apart; self.levels.len()];
        reach[at] = Reach::Followed;
        let step = |level: &Level, input: &Input, from: Reach| match from {
            Reach::Followed if input.lookup || !level.traced => Reach::Lost,
            other => other,
        };
        let raise = |to: &mut Reach, by: Reach| {
            if by > *to {
                *to = by;
            }
        };
        for i in order[..=place].iter().rev() {
            for input in &self.levels[*i].stage.inputs {
                if let Some(from) = self.find(&input.stage) {
                    let by = step(&self.levels[*i], input, reach[*i]);
                    raise(&mut reach[from], by);
                }
            }
        }
        // Stages before this one were settled above. Start again from here.
        let before = reach.clone();
        for i in &order[place + 1..] {
            for input in &self.levels[*i].stage.inputs {
                let from = self
                    .find(&input.stage)
                    .filter(|f| *f == at || before[*f] == Reach::Apart);
                if let Some(from) = from {
                    let by = step(&self.levels[*i], input, reach[from]);
                    raise(&mut reach[*i], by);
                }
            }
        }
        reach.into_iter().map(|r| r == Reach::Lost).collect()
    }

    /// Every stage after the stages it reads.
    fn order(&self) -> Vec<usize> {
        let mut order: Vec<usize> = vec![];
        while order.len() < self.levels.len() {
            let before = order.len();
            for (i, level) in self.levels.iter().enumerate() {
                if !order.contains(&i)
                    && level
                        .stage
                        .inputs
                        .iter()
                        .all(|n| self.find(&n.stage).is_none_or(|at| order.contains(&at)))
                {
                    order.push(i);
                }
            }
            if order.len() == before {
                break;
            }
        }
        order
    }

    pub(super) fn summary(&self, clauses: &[Clause]) -> Option<Value> {
        let marks = self.marks(clauses)?;
        let mut lost = vec![false; self.levels.len()];
        for clause in clauses {
            for (lost, more) in lost
                .iter_mut()
                .zip(self.unanswered(self.find(&clause.stage)?))
            {
                *lost |= more;
            }
        }
        let stages: Vec<_> = self
            .levels
            .iter()
            .enumerate()
            .map(|(at, level)| {
                let mut counts = vec![(0u64, 0u64); level.outcomes.len()];
                for (i, event) in level.events.iter().enumerate() {
                    let count = &mut counts[event.outcome as usize];
                    count.0 += 1;
                    count.1 += u64::from(marks.as_ref().is_none_or(|m| m[at][i]));
                }
                let outcomes: Vec<_> = level
                    .outcomes
                    .iter()
                    .zip(&counts)
                    .map(|(outcome, (total, shown))| {
                        let mut value = json!(outcome);
                        value["total"] = json!(total);
                        value["shown"] = json!(shown);
                        value
                    })
                    .collect();
                let out: u64 = level
                    .outcomes
                    .iter()
                    .zip(&counts)
                    .filter(|(o, _)| !o.ends)
                    .map(|(_, c)| c.1)
                    .sum();
                let before: std::collections::HashSet<_> = level
                    .stage
                    .inputs
                    .iter()
                    .filter(|i| !i.lookup)
                    .filter_map(|i| Some(&self.levels[self.find(&i.stage)?].fields))
                    .flatten()
                    .collect();
                let fields: Vec<_> = level
                    .fields
                    .iter()
                    .map(|f| {
                        json!({"name": f, "new": level.stage.kind != Kind::Source && !before.contains(f)})
                    })
                    .collect();
                json!({
                    "name": level.stage.name, "kind": level.stage.kind,
                    "inputs": level.stage.inputs, "group_by": level.stage.group_by,
                    "received": level.received, "out": out, "outcomes": outcomes,
                    "fields": fields, "traced": level.traced, "seen": level.seen,
                    "followed": !lost[at],
                })
            })
            .collect();
        Some(
            json!({"stages": stages, "failure": self.failure, "errors_file": self.errors_file,
            "errors": self.stops.len()}),
        )
    }

    /// The first failure, when it withheld the records of every stage.
    pub(super) fn withheld(&self) -> Option<Value> {
        let first = self.stops.iter().find(|s| s.own).or(self.stops.first());
        self.together
            .then(|| json!({"first": first, "rejected": self.stops.len(), "failure": self.failure}))
    }

    /// The rows a run would write to its error files, a page at a time.
    pub(super) fn errors(&self, kind: Option<usize>, offset: usize, limit: usize) -> Option<Value> {
        if kind.is_some_and(|k| k >= self.kinds.len()) {
            return None;
        }
        let mut counts = vec![0u64; self.kinds.len()];
        let mut files = vec![0u64; self.files.len()];
        let mut chosen = vec![];
        for (index, (stop, of)) in self.stops.iter().zip(&self.kind_of).enumerate() {
            counts[*of as usize] += 1;
            *files.get_mut(stop.file)? += 1;
            if kind.is_none_or(|k| k == *of as usize) {
                chosen.push(index);
            }
        }
        let mut kinds: Vec<_> = self.kinds.iter().zip(&counts).enumerate().collect();
        kinds.sort_by_key(|(_, (_, count))| std::cmp::Reverse(**count));
        let kinds: Vec<_> = kinds
            .into_iter()
            .map(|(id, (kind, count))| {
                let mut value = json!(kind);
                value["id"] = json!(id);
                value["count"] = json!(count);
                value
            })
            .collect();
        let columns: Vec<_> = self
            .errors
            .columns
            .iter()
            .filter(|c| chosen.iter().any(|i| c.values[*i] != NONE))
            .collect();
        let rows: Vec<_> = chosen
            .iter()
            .skip(offset)
            .take(limit.min(PAGE))
            .map(|index| {
                let mut value = json!(self.stops[*index]);
                value["id"] = json!(index);
                value["at"] = json!(self.spots.get(&(*index as u32)).map(|(level, event)| {
                    json!({"stage": self.levels[*level as usize].stage.name, "record": event})
                }));
                value["cells"] = columns
                    .iter()
                    .map(|c| match self.cells.get(c.values[*index] as usize) {
                        Some(cell) => cell.wire(),
                        None => json!({"missing": true}),
                    })
                    .collect();
                value
            })
            .collect();
        let files: Vec<_> = self
            .files
            .iter()
            .zip(&files)
            .map(|(path, rows)| json!({"path": path, "rows": rows}))
            .collect();
        Some(json!({
            "all": self.stops.len(), "own": self.stops.iter().filter(|s| s.own).count(),
            "files": files, "kinds": kinds, "total": chosen.len(), "failure": self.failure,
            "fields": columns.iter().map(|c| &c.name).collect::<Vec<_>>(), "rows": rows,
        }))
    }

    fn chosen(&self, stage: &str, clauses: &[Clause]) -> Option<(usize, Vec<u32>)> {
        let at = self.find(stage)?;
        let marks = self.marks(clauses)?;
        let rows = (0..self.levels[at].events.len() as u32)
            .filter(|i| marks.as_ref().is_none_or(|m| m[at][*i as usize]))
            .collect();
        Some((at, rows))
    }

    fn wire(&self, level: &Level, id: u32, fields: &[String]) -> Value {
        let event = &level.events[id as usize];
        let ends = level.outcomes[event.outcome as usize].ends;
        let cells: Vec<_> = fields
            .iter()
            .map(|f| match self.cell(event, f) {
                Some(cell) => cell.wire(),
                // The stage would have made this field, or it was not sent.
                None if ends => json!({"missing": true}),
                None => Value::Null,
            })
            .collect();
        let mut value = json!({"id": id, "outcome": level.outcomes[event.outcome as usize].key, "cells": cells});
        if let Some(stop) = level.stops.get(&id) {
            let stop = &self.stops[*stop as usize];
            value["value"] = json!(stop.value);
            value["detail"] = json!(stop.detail);
        }
        value
    }

    pub(super) fn rows(
        &self,
        stage: &str,
        clauses: &[Clause],
        sort: Option<&Sort>,
        offset: usize,
        limit: usize,
    ) -> Option<Value> {
        let (at, mut rows) = self.chosen(stage, clauses)?;
        let level = &self.levels[at];
        if let Some(sort) = sort {
            let cell = |id: &u32| {
                self.cell(&level.events[*id as usize], &sort.field)
                    .unwrap_or(&Cell::Null)
            };
            // Exact decimals arrive as text. Sort by value if all of it is.
            let numeric = rows.iter().map(cell).all(|c| {
                let text = c.text();
                text.is_empty() || compare(text, text).is_some()
            });
            rows.sort_by(|a, b| {
                let (x, y) = (cell(a), cell(b));
                let values = x.compare(y, numeric);
                // Empty values stay last in both directions.
                let turn = sort.descending && !x.text().is_empty() && !y.text().is_empty();
                (if turn { values.reverse() } else { values }).then(a.cmp(b))
            });
        }
        let page: Vec<_> = rows
            .iter()
            .skip(offset)
            .take(limit.min(PAGE))
            .map(|id| self.wire(level, *id, &level.fields))
            .collect();
        Some(
            json!({"total": rows.len(), "of": level.events.len(), "fields": level.fields, "rows": page}),
        )
    }

    /// Approximate memory held, for the limit over all test runs.
    pub(super) fn size(&self) -> usize {
        let text: usize = self
            .cells
            .iter()
            .map(|c| size_of::<Cell>() + c.text().len())
            .sum();
        let columns: usize = self
            .tables
            .iter()
            .chain([&self.errors])
            .map(|t| (t.columns.len() + 2) * t.len * size_of::<u32>())
            .sum();
        let events: usize = self.levels.iter().map(Level::weight).sum();
        let stops: usize = self.stops.iter().map(weight).sum();
        text + columns + events + stops
    }

    /// The field that sorts these records into the fewest groups. Fields with
    /// one value, or almost as many values as records, explain nothing.
    fn telling(&self, level: &Level, rows: &[u32]) -> Option<String> {
        let sample = &rows[..rows.len().min(2000)];
        level
            .fields
            .iter()
            .filter_map(|field| {
                let mut values = std::collections::HashSet::new();
                for id in sample {
                    let cell = self.cell(&level.events[*id as usize], field);
                    values.insert(cell.map_or("", Cell::text));
                    if values.len() > 50 {
                        return None;
                    }
                }
                (values.len() > 1 && values.len() < sample.len()).then_some((values.len(), field))
            })
            .min_by_key(|(count, _)| *count)
            .map(|(_, field)| field.clone())
    }

    pub(super) fn groups(
        &self,
        stage: &str,
        field: Option<&str>,
        clauses: &[Clause],
    ) -> Option<Value> {
        let (at, rows) = self.chosen(stage, clauses)?;
        let level = &self.levels[at];
        let field = match field {
            Some(field) => field.to_owned(),
            None => match self.telling(level, &rows) {
                Some(field) => field,
                None => {
                    return Some(
                        json!({"field": null, "total": rows.len(), "distinct": 0, "top": []}),
                    );
                }
            },
        };
        let field = field.as_str();
        if !level.fields.iter().any(|f| f == field) {
            return None;
        }
        let mut counts: HashMap<&str, (u64, Value)> = HashMap::new();
        for id in &rows {
            let cell = self
                .cell(&level.events[*id as usize], field)
                .unwrap_or(&Cell::Null);
            counts
                .entry(cell.text())
                .or_insert_with(|| (0, cell.wire()))
                .0 += 1;
        }
        let distinct = counts.len();
        let mut top: Vec<_> = counts.into_iter().collect();
        top.sort_by(|a, b| b.1.0.cmp(&a.1.0).then_with(|| a.0.cmp(b.0)));
        top.truncate(20);
        let top: Vec<_> = top
            .into_iter()
            .map(|(_, (count, value))| json!({"value": value, "count": count}))
            .collect();
        Some(json!({"field": field, "total": rows.len(), "distinct": distinct, "top": top}))
    }

    /// One record before and after a stage.
    pub(super) fn record(&self, stage: &str, id: u32) -> Option<Value> {
        let at = self.find(stage)?;
        let level = &self.levels[at];
        let event = level.events.get(id as usize)?;
        let mut value = json!({
            "fields": level.fields,
            "after": self.wire(level, id, &level.fields),
        });
        if event.parent != UNKNOWN {
            let from = &self.levels[event.parent.stage as usize];
            value["from"] = json!(from.stage.name);
            value["before_fields"] = json!(from.fields);
            value["before"] = self.wire(from, event.parent.event, &from.fields);
        } else if level.stage.kind == Kind::Aggregate && level.traced {
            value["members"] = json!(level.joined.values().filter(|g| **g == id).count());
        }
        Some(value)
    }

    fn identity(&self, level: &Level, event: &Event, fields: &[String]) -> u128 {
        let mut hash = blake3::Hasher::new();
        let mut add = |part: &str| {
            hash.update(&(part.len() as u64).to_le_bytes());
            hash.update(part.as_bytes());
        };
        add(&level.outcomes[event.outcome as usize].key);
        for field in fields {
            match self.cell(event, field) {
                None => add("absent"),
                Some(cell) => {
                    add(match cell {
                        Cell::Null => "null",
                        Cell::Text(_) => "text",
                        Cell::Number(..) => "number",
                        Cell::Bool(_) => "bool",
                        Cell::Nested(_) => "nested",
                    });
                    add(cell.text());
                }
            }
        }
        let mut short = [0; 16];
        short.copy_from_slice(&hash.finalize().as_bytes()[..16]);
        u128::from_le_bytes(short)
    }

    /// What differs, stage by stage, between two runs over the same inputs.
    pub(super) fn compare(&self, draft: &Self) -> Value {
        let mut all = vec![];
        for level in &draft.levels {
            let name = &level.stage.name;
            let Some(old) = self.find(name).map(|i| &self.levels[i]) else {
                all.push(json!({"stage": name, "change": "added"}));
                continue;
            };
            let count = |l: &Level| {
                l.events
                    .iter()
                    .filter(|e| !l.outcomes[e.outcome as usize].ends)
                    .count()
            };
            let (before, after) = (count(old), count(level));
            // Compare as sets. The engine does not promise an order for
            // groups, so position says nothing about what changed.
            let mut fields = level.fields.clone();
            fields.extend(
                old.fields
                    .iter()
                    .filter(|f| !level.fields.contains(f))
                    .cloned(),
            );
            let mut known: HashMap<_, u64> = HashMap::new();
            for event in &old.events {
                *known.entry(self.identity(old, event, &fields)).or_default() += 1;
            }
            let differ = level
                .events
                .iter()
                .filter(
                    |event| match known.get_mut(&draft.identity(level, event, &fields)) {
                        Some(left) if *left > 0 => {
                            *left -= 1;
                            false
                        }
                        _ => true,
                    },
                )
                .count();
            let same = differ == 0 && old.events.len() == level.events.len();
            if !same {
                all.push(
                    json!({"stage": name, "change": if before == after {"values"} else {"count"},
                    "before": before, "after": after, "differ": differ}),
                );
            }
        }
        for level in &self.levels {
            if draft.find(&level.stage.name).is_none() {
                all.push(json!({"stage": level.stage.name, "change": "removed"}));
            }
        }
        json!(all)
    }
}

/// Memory for a rejected record, without its fields.
fn weight(stop: &Stop) -> usize {
    let stage = stop.stage.as_ref().map_or(0, String::len);
    let words = [&stop.origin, &stop.reason, &stop.field, &stop.value];
    let text: usize = words.iter().map(|t| t.len()).sum();
    // Its kind and its place among the records of its stage.
    size_of::<Stop>() + stage + text + stop.detail.len() + 4 * size_of::<(u32, u32)>()
}

impl Level {
    fn weight(&self) -> usize {
        self.events.len() * size_of::<Event>() + 2 * self.joined.len() * size_of::<(u64, u32)>()
    }

    /// The outcome for this reason, listed the first time it is needed.
    fn stopped(&mut self, reasons: &mut BTreeMap<(String, String), u32>, stop: &Stop) -> u32 {
        *reasons
            .entry((stop.reason.clone(), stop.field.clone()))
            .or_insert_with(|| {
                self.outcomes.push(Outcome {
                    key: format!("stopped:{}:{}", stop.reason, stop.field),
                    kind: "stopped",
                    port: None,
                    reason: None,
                    category: Some(stop.reason.clone()),
                    field: Some(stop.field.clone()).filter(|f| !f.is_empty()),
                    ends: true,
                });
                self.outcomes.len() as u32 - 1
            })
    }

    fn supplies(&self, input: &Input) -> bool {
        self.stage
            .outputs
            .iter()
            .any(|o| o.port == input.port && o.table.is_some())
    }

    /// The events an input receives.
    fn passed(&self, input: &Input) -> impl Iterator<Item = u32> {
        self.events
            .iter()
            .enumerate()
            .filter(move |(_, e)| {
                let outcome = &self.outcomes[e.outcome as usize];
                !outcome.ends && outcome.port == input.port
            })
            .map(|(i, _)| i as u32)
    }
}

#[cfg(test)]
mod tests;
