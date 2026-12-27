//! The records of one finished test run, and the questions asked of them.
//!
//! Every distinct value is stored once and each column is a list of value
//! numbers. A field that passes unchanged through ten stages therefore costs
//! ten small lists and one copy of its text.
use crate::compile::trial::{Input, Key, Kind, Leaves, ORIGIN, ROW, Report, Stage, State, Stop};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::cmp::Ordering;
use std::collections::{BTreeMap, HashMap, HashSet};

mod correlation;
mod examples;
mod journeys;
use correlation::Correlation;
pub(super) use correlation::Wanted;
use journeys::{Ends, Journeys};

const NONE: u32 = u32::MAX;
const PAGE: usize = 200;
/// How often one named record is listed at a stage that it reached many times.
const COPIES: usize = 5;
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

/// A field with more values than this is not told value by value.
const FEW_VALUES: usize = 24;

/// How often one value of a field occurs.
struct Tally<'a> {
    cell: &'a Cell,
    /// Where it is seen first, with chosen records before others.
    first: (bool, usize),
    /// Among the chosen records.
    count: u64,
    /// How many of those had a problem.
    bad: u64,
    /// Among all records of the stage.
    of: u64,
}

impl<'a> Tally<'a> {
    fn text(&self) -> &'a str {
        self.cell.text()
    }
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
    /// A run withholds it here, for the failure of another record or its own.
    held: bool,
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
    /// `stopped`, `groups`, `written` or `held`.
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

impl Outcome {
    /// How bad it is. A rule that leaves a record out is no problem.
    fn trouble(&self) -> u8 {
        match self.kind {
            "stopped" => 2,
            "unmatched" | "held" => 1,
            _ => 0,
        }
    }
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
    /// Why another run over the same data could give other records here.
    varies: Option<Varies>,
    received: u64,
    /// Which rejected record an event is.
    stops: HashMap<u32, u32>,
}

/// The engine held a record back with another one of its correlation group.
const CORRELATED: &str = "correlated";
/// The engine could not work out the total of a group.
const UNSETTLED: &str = "aggregate_finalize";

/// Why the records of a stage are not the same in every run.
#[derive(Clone, Copy, Serialize)]
#[serde(rename_all = "snake_case")]
enum Varies {
    /// A total before it could not be worked out.
    Total,
    /// It goes by the order of its records, which is not fixed.
    Order,
    /// Something goes by a value that is new in every run. Only said of a
    /// whole run. A stage has `by_time` instead, because its counts are right.
    Time,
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
    together: bool,
    /// Why another run could reject other records or end differently.
    varies: Option<Varies>,
    failure: Option<String>,
    journeys: Option<Journeys>,
    /// What became of all records, if the run finished.
    ends: Option<Ends>,
    /// Stages whose records are only looked up.
    supply: Vec<bool>,
    /// How far along the pipeline each stage is.
    place: Vec<usize>,
    correlation: Option<Correlation>,
    /// The calls of shared steps, by the names of the calls around them and
    /// their own. Each is a run of its own.
    within: Vec<(Vec<String>, Self)>,
}

/// Rejected records that share a stage and a reason.
#[derive(Clone, PartialEq, Eq, Hash, Serialize)]
struct ErrorKind {
    stage: Option<String>,
    /// Where it is inside shared steps. See `Stop`.
    inside: Vec<String>,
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
    /// Records that start here and went this way.
    Journey(String),
    Record(u32),
    /// Records of the correlation group of this source with these values.
    Group(Vec<String>),
    /// Records of the correlation groups of this source that are lost for this
    /// kind of failure, as `errors` numbers them.
    Lost(u32),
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

/// A record by where it started, which is the same at every stage.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Name {
    of: String,
    number: u64,
}

#[derive(Deserialize)]
#[serde(untagged, deny_unknown_fields)]
pub(super) enum Sort {
    Field {
        field: String,
        #[serde(default)]
        descending: bool,
    },
    /// Records that something went wrong with come before the others, and
    /// otherwise stay in the order they came in.
    Problems { problems_first: bool },
}

type Marks = Vec<Vec<bool>>;

/// What the engine says became of a record that did not leave a stage.
enum Fate {
    /// It failed, with this error.
    Stopped(u32),
    /// No error names it.
    Unnamed,
    /// An error may be about this record or about another one.
    Unclear,
}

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

/// The fields that the engine's JSON output wrote as one group. It makes a
/// group `a` of the fields `a.b` and `a.c`. A field that a step makes can hold
/// such a value itself, so only one that no step declares is taken apart.
fn ungroup(name: String, value: Value, grouped: bool) -> Vec<(String, Value)> {
    match value {
        Value::Object(parts) if grouped && !parts.is_empty() => (parts.into_iter())
            .flat_map(|(part, value)| ungroup(format!("{name}.{part}"), value, true))
            .collect(),
        value => vec![(name, value)],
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

    /// The same questions can be asked of the steps of one call.
    pub(super) fn inside(&self, calls: &[String]) -> Option<&Self> {
        if calls.is_empty() {
            return Some(self);
        }
        (self.within.iter()).find_map(|(at, found)| (at == calls).then_some(found))
    }

    fn within(limit: usize, mut report: Report, bytes: &[u8]) -> Result<Self, Problem> {
        let calls = std::mem::take(&mut report.within);
        let size = |report: &Report| report.tables.iter().sum::<u64>() as usize;
        fn split(bytes: &[u8], at: usize) -> Result<(&[u8], &[u8]), Problem> {
            bytes.split_at_checked(at).ok_or(Problem::Unreadable)
        }
        let (own, mut rest) = split(bytes, size(&report))?;
        let mut whole = Self::alone(limit, report, own)?;
        let mut left = limit.saturating_sub(whole.size());
        for call in calls {
            let own;
            (own, rest) = split(rest, size(&call.report))?;
            let one = Self::alone(left, call.report, own)?;
            left = left.saturating_sub(one.size());
            whole.within.push((call.calls, one));
        }
        Ok(whole)
    }

    fn alone(limit: usize, mut report: Report, mut bytes: &[u8]) -> Result<Self, Problem> {
        let mut builder = Builder {
            cells: vec![Cell::Null],
            seen: HashMap::from([("null".to_owned(), 0)]),
            left: limit,
        };
        let mut stops: HashMap<String, HashMap<u64, Vec<u32>>> = HashMap::new();
        // One that was held back did not end at the stage it is reported for. It
        // went on to an output like any other.
        let ended = |(_, stop): &(usize, &Stop)| stop.reason != CORRELATED;
        for (index, stop) in report.stops.iter().enumerate().filter(ended) {
            // A record that reaches a split always leaves it unless it failed
            // there. Offering a failure to every split therefore explains
            // only the one where it happened.
            let at: Vec<&str> = match &stop.stage {
                Some(stage) => vec![stage],
                None => report
                    .stages
                    .iter()
                    .filter(|s| s.kind == Kind::Route || s.splits)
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
            let known: HashSet<_> = report.known.get(at).into_iter().flatten().collect();
            let table = std::str::from_utf8(table).map_err(|_| Problem::Unreadable)?;
            for line in table.lines() {
                // A run that failed can leave its last line unfinished.
                let Ok(record) = serde_json::from_str::<serde_json::Map<_, _>>(line) else {
                    break;
                };
                let record = record.into_iter().flat_map(|(name, value)| {
                    let grouped = !known.contains(&name);
                    ungroup(name, value, grouped)
                });
                builder.add(&mut result, &mut index, record)?;
            }
            let source = report
                .stages
                .iter()
                .find(|s| s.kind == Kind::Source && s.outputs.iter().any(|o| o.table == Some(at)));
            let rejected = report
                .stops
                .iter()
                .enumerate()
                .filter(ended)
                .filter(|(_, stop)| source.is_some_and(|s| stop.stage.as_ref() == Some(&s.name)));
            for (at, stop) in rejected {
                let mut record = named(stop);
                // The error output does not tell a blank value from none.
                let given: HashSet<_> = record.iter().map(|(name, _)| name.clone()).collect();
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
                inside: stop.inside.clone(),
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
            together: report.together,
            varies: (report.varies.then_some(Varies::Order))
                .or(report.by_time.then_some(Varies::Time)),
            failure: report.failure,
            journeys: None,
            ends: None,
            supply: vec![],
            place: vec![],
            correlation: None,
            within: vec![],
        };
        let mut withheld: Vec<HashSet<u32>> = vec![HashSet::new(); capture.tables.len()];
        for (table, rows) in withheld.iter_mut().zip(std::mem::take(&mut report.held)) {
            table.extend(rows);
        }
        // A draft that fails for it fails every time.
        if capture.failure.is_none() && capture.stops.iter().any(|s| s.reason == UNSETTLED) {
            capture.varies = Some(Varies::Total);
        }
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
                let mut level = capture.level(
                    stage,
                    &built,
                    &names,
                    stops.get(stage.name.as_str()),
                    &withheld,
                );
                let before = |i: &Input| built[names[&i.stage]].as_ref();
                // A looked-up row counts as well: it decides what matches.
                level.varies = stage.inputs.iter().find_map(|i| before(i)?.varies);
                if capture.unsettled(stops.get(stage.name.as_str())) {
                    level.varies = Some(Varies::Total);
                }
                if level.varies.is_none() && stage.varies {
                    level.varies = Some(Varies::Order);
                }
                level.seen &= level.varies.is_none();
                left = left.checked_sub(level.weight()).ok_or(Problem::TooLarge)?;
                built[at] = Some(level);
            }
        }
        capture.levels = built
            .into_iter()
            .collect::<Option<_>>()
            .ok_or(Problem::Unreadable)?;
        // The engine counts what it writes to all outputs together. If the
        // stages add up to anything else, do not vouch for any of them.
        let written: usize = capture
            .levels
            .iter()
            .filter(|l| l.stage.kind == Kind::Sink)
            .flat_map(|l| &l.events)
            .filter(|e| e.outcome == 0)
            .count();
        if report.written.is_some_and(|n| n != written as u64) {
            for level in &mut capture.levels {
                level.seen &= level.stage.kind != Kind::Sink;
            }
        }
        for (at, level) in capture.levels.iter().enumerate() {
            for (event, stop) in &level.stops {
                capture.spots.entry(*stop).or_insert((at as u32, *event));
            }
        }
        let order = capture.order();
        capture.supply = journeys::supply(&capture, &order);
        capture.place = vec![0; capture.levels.len()];
        for (place, at) in order.into_iter().enumerate() {
            capture.place[at] = place;
        }
        // The counts are worth showing without them.
        capture.correlation =
            Correlation::new(&capture, &report.keys).filter(|c| c.weight() <= left);
        left -= (capture.correlation.as_ref()).map_or(0, Correlation::weight);
        capture.trace_held();
        if capture.failure.is_none() && !capture.together {
            capture.ends = Some(Ends::new(&capture));
        }
        // The run is worth showing without them.
        capture.journeys = Journeys::new(&capture).filter(|j| j.weight() <= left);
        Ok(capture)
    }

    /// Say where each record that was held back is, which its error does not.
    fn trace_held(&mut self) {
        let held = |s: &Stop| s.reason == CORRELATED;
        let places: HashMap<_, _> = (self.stops.iter().filter(|s| held(s)))
            .map(|s| s.origin.clone())
            .collect::<HashSet<_>>()
            .into_iter()
            .filter_map(|name| {
                let at = self.find(&name)?;
                Some((name, (at as u32, self.by_row(at)?)))
            })
            .collect();
        for (index, stop) in self.stops.iter().enumerate().filter(|(_, s)| held(s)) {
            if let Some((at, rows)) = places.get(&stop.origin)
                && let Some(event) = rows.get(&stop.row)
            {
                self.spots.insert(index as u32, (*at, *event));
            }
        }
    }

    /// Whether a total could not be worked out. The engine then drops that
    /// group and any it had not finished yet, in no fixed order, and names
    /// none of them.
    fn unsettled(&self, stops: Rejected<'_>) -> bool {
        stops
            .into_iter()
            .flat_map(HashMap::values)
            .flatten()
            .any(|s| self.stops[*s as usize].reason == UNSETTLED)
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
        withheld: &[HashSet<u32>],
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
            varies: None,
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
            let mut told = HashSet::new();
            let mut unsorted = None;
            let mut back = None;
            for parent in &arrived {
                if let Some(event) = source(parent) {
                    // Writing can fail as well.
                    let outcome = match self.fate(parent, &event, stops, &by_row, &mut told, false)
                    {
                        Fate::Stopped(stop) => {
                            level.stops.insert(level.events.len() as u32, stop);
                            level.stopped(&mut reasons, &self.stops[stop as usize])
                        }
                        Fate::Unnamed
                            if stage.sorts.iter().any(|field| {
                                matches!(self.cell(&event, field), None | Some(Cell::Null))
                            }) =>
                        {
                            *unsorted.get_or_insert_with(|| {
                                level.outcomes.push(Outcome {
                                    reason: Some("unsorted"),
                                    ends: true,
                                    ..plain("left_out", "left_out")
                                });
                                level.outcomes.len() as u32 - 1
                            })
                        }
                        Fate::Unnamed if event.held => *back.get_or_insert_with(|| {
                            level.outcomes.push(Outcome {
                                ends: true,
                                ..plain("held", "held")
                            });
                            level.outcomes.len() as u32 - 1
                        }),
                        Fate::Unnamed => 0,
                        Fate::Unclear => {
                            level.seen = false;
                            continue;
                        }
                    };
                    level.events.push(Event {
                        outcome,
                        parent: *parent,
                        ..event
                    });
                }
            }
            level.seen &= self.explained(stops, &told, false);
            level.fields = self.fields(&level.events);
            return level;
        }
        // Which arriving records of a lookup found a match.
        let matched: Option<HashSet<(u32, u32)>> = stage.matched.map(|at| {
            let table = &self.tables[at];
            (0..table.len)
                .map(|i| find(self.number(table.row[i]), self.origin(table.origin[i])))
                .filter(|p| *p != UNKNOWN)
                .map(|p| (p.stage, p.event))
                .collect()
        });
        let grouping = stage.makes_new();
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
                    held: withheld[at].contains(&(i as u32)),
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
            let groups = level.events.len();
            let clear = self.endings(&mut level, &arrived, built, stops, &by_row, false);
            level.seen &= clear;
            let ended: HashSet<_> = level.events[groups..]
                .iter()
                .map(|e| (e.parent.stage, e.parent.event))
                .collect();
            arrived.retain(|p| !ended.contains(&(p.stage, p.event)));
            level.traced = clear
                && !stage.selects
                && !stage.regroups
                && self.join(&mut level, groups, &arrived, built);
        }
        // After a failure, a record that did not leave may only be unfinished,
        // unless the step was done.
        if stage.kind != Kind::Source
            && !grouping
            && level.traced
            && level.seen
            && (self.failure.is_none() || stage.state == State::Finished)
        {
            level.seen = self.endings(&mut level, &arrived, built, stops, &by_row, true);
        } else if !level.traced && !grouping && stage.kind != Kind::Source {
            // Which records are missing is not known here, only that some are.
            let own = stops
                .into_iter()
                .flat_map(HashMap::values)
                .flatten()
                .any(|s| self.stops[*s as usize].own);
            level.seen &= !own && (stage.kind == Kind::Route || self.balanced(&level, &by_row));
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
                held: false,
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

    /// What the engine's error rows say about a record that arrived. A row names
    /// only the source record, which can have reached a stage more than once.
    /// Those of a look-up also name the record that was found, which may have
    /// arrived as well and have an ending of its own.
    fn fate(
        &self,
        parent: &Parent,
        from: &Event,
        stops: Rejected<'_>,
        by_row: &ByRow<'_>,
        told: &mut HashSet<u32>,
        lookup: bool,
    ) -> Fate {
        let Some(stops) = stops.filter(|s| !s.is_empty()) else {
            return Fate::Unnamed;
        };
        let table = &self.tables[from.table as usize];
        let Some(row) = self.number(table.row[from.row as usize]) else {
            return Fate::Unclear;
        };
        let origin = self.origin(table.origin[from.row as usize]);
        let found: Vec<u32> = stops
            .get(&row)
            .into_iter()
            .flatten()
            .filter(|s| {
                let stop = &self.stops[**s as usize];
                origin.is_none_or(|o| stop.origin == o) && (stop.own || !lookup)
            })
            .copied()
            .collect();
        let Some(first) = found.first() else {
            return Fate::Unnamed;
        };
        let rivals: Vec<_> = by_row
            .get(&row)
            .into_iter()
            .flatten()
            .filter(|(_, o)| o.is_none() || origin.is_none() || *o == origin)
            .collect();
        if rivals.len() <= 1 {
            told.extend(&found);
            return Fate::Stopped(*first);
        }
        // Each of them failed, and in the same way, so it does not matter
        // which error belongs to which.
        let said = |s: &u32| {
            let s = &self.stops[*s as usize];
            (&s.reason, &s.field, &s.value, &s.detail)
        };
        if found.len() == rivals.len()
            && found.iter().all(|s| said(s) == said(first))
            && let Some(at) = rivals.iter().position(|(p, _)| p == parent)
        {
            told.insert(found[at]);
            return Fate::Stopped(found[at]);
        }
        Fate::Unclear
    }

    /// Records that arrived and did not leave, with the engine's reason.
    /// Unless `silent`, only those for which the engine gave one. Returns
    /// whether that accounts for all of them.
    fn endings(
        &self,
        level: &mut Level,
        arrived: &[Parent],
        built: &[Option<Level>],
        stops: Rejected<'_>,
        by_row: &ByRow<'_>,
        silent: bool,
    ) -> bool {
        // One that tries every match can fail for some and pass its record on
        // for others.
        let lookup = level.stage.kind == Kind::Combine;
        let mut clear = true;
        let mut told = HashSet::new();
        let left: HashSet<_> = level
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
            let outcome = match self.fate(parent, &from, stops, by_row, &mut told, lookup) {
                Fate::Unclear => {
                    clear = false;
                    continue;
                }
                Fate::Stopped(stop) => {
                    level.stops.insert(event, stop);
                    level.stopped(&mut reasons, &self.stops[stop as usize])
                }
                Fate::Unnamed if !silent => continue,
                Fate::Unnamed => *unexplained.get_or_insert_with(|| {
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
        clear && self.explained(stops, &told, lookup)
    }

    /// Whether a stage passed on as many records of every source row as came.
    fn balanced(&self, level: &Level, by_row: &ByRow<'_>) -> bool {
        let mut left: HashMap<_, usize> = HashMap::new();
        for event in &level.events {
            let table = &self.tables[event.table as usize];
            let Some(row) = self.number(table.row[event.row as usize]) else {
                return false;
            };
            let origin = self.origin(table.origin[event.row as usize]);
            *left.entry((row, origin)).or_default() += 1;
        }
        let mut came: HashMap<_, usize> = HashMap::new();
        for (row, all) in by_row {
            for (_, origin) in all {
                *came.entry((*row, *origin)).or_default() += 1;
            }
        }
        left == came
    }

    /// Whether every error of a stage was matched with a record. With `own`,
    /// only those of records that failed themselves.
    fn explained(&self, stops: Rejected<'_>, told: &HashSet<u32>, own: bool) -> bool {
        stops
            .into_iter()
            .flat_map(HashMap::values)
            .flatten()
            .all(|s| told.contains(s) || (own && !self.stops[*s as usize].own))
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

    /// The fields to show for a stage. If it passed nothing on, those of the
    /// records it left out or stopped, as they arrived.
    fn shown(&self, level: &Level) -> Vec<String> {
        if level.fields.is_empty() {
            self.fields(&level.events)
        } else {
            level.fields.clone()
        }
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
                Test::Group(values) => {
                    let known = self.correlation.as_ref()?;
                    known.mark(self, at, values, &mut marks[at])?;
                }
                Test::Lost(kind) => {
                    let known = self.correlation.as_ref()?;
                    known.mark_lost(self, at, *kind, &mut marks[at])?;
                }
                Test::Journey(key) => {
                    let journeys = self.journeys.as_ref()?;
                    journeys.mark(at, key, &mut marks[at])?;
                }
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

    /// Mark where the chosen records came from, then every place that those
    /// and the chosen ones went to.
    fn spread(&self, marks: &mut Marks, at: usize) {
        let order = self.order();
        let place = order.iter().position(|i| *i == at).unwrap_or(0);
        let mut settled = vec![false; self.levels.len()];
        settled[at] = true;
        // A split can send one record several ways. The condition decides what
        // is shown here, but the record still went to the others.
        let mut chosen = marks[at].clone();
        self.copies(at, &mut chosen);
        for i in order[..=place].iter().rev() {
            if !settled[*i] {
                continue;
            }
            let level = &self.levels[*i];
            for input in &level.stage.inputs {
                if let Some(from) = self.find(&input.stage) {
                    settled[from] = true;
                }
            }
            if *i != at {
                self.copies(*i, &mut marks[*i]);
            }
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
        std::mem::swap(&mut marks[at], &mut chosen);
        for i in order.iter().filter(|i| **i != at) {
            let level = &self.levels[*i];
            // Where a chosen record passed this stage before, what the stage
            // made of it is known. Another copy may have come here as well.
            let known: HashSet<_> = level
                .events
                .iter()
                .zip(&marks[*i])
                .filter(|(_, mark)| settled[*i] && **mark)
                .map(|(e, _)| (e.parent.stage, e.parent.event))
                .collect();
            for ((stage, event), group) in &level.joined {
                if marks[*stage as usize][*event as usize] {
                    marks[*i][*group as usize] = true;
                }
            }
            for (index, event) in level.events.iter().enumerate() {
                let p = event.parent;
                if p != UNKNOWN
                    && marks[p.stage as usize][p.event as usize]
                    && !known.contains(&(p.stage, p.event))
                {
                    marks[*i][index] = true;
                }
            }
        }
        marks[at] = chosen;
    }

    /// Mark what a split made of a record in all of its outputs, if in one.
    fn copies(&self, at: usize, marks: &mut [bool]) {
        let level = &self.levels[at];
        if level.stage.kind != Kind::Route {
            return;
        }
        let sent: HashSet<_> = level
            .events
            .iter()
            .zip(marks.iter())
            .filter(|(e, mark)| **mark && e.parent != UNKNOWN)
            .map(|(e, _)| (e.parent.stage, e.parent.event))
            .collect();
        for (mark, event) in marks.iter_mut().zip(&level.events) {
            *mark |= sent.contains(&(event.parent.stage, event.parent.event));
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
        // The other ways such a split sent the same record are unknown too.
        let blind = |level: &Level| level.stage.kind == Kind::Route && !level.traced;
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
        // Records went on from the stages settled above to all the others.
        let before = reach.clone();
        for i in order.iter().filter(|i| before[**i] == Reach::Apart) {
            for input in &self.levels[*i].stage.inputs {
                if let Some(from) = self.find(&input.stage) {
                    let by = match reach[from] {
                        Reach::Followed if blind(&self.levels[from]) => Reach::Lost,
                        reached => step(&self.levels[*i], input, reached),
                    };
                    raise(&mut reach[*i], by);
                }
            }
        }
        // Rows that were looked up say nothing of what they were used for, so
        // that none of them fits is not known either.
        let mut used = vec![false; self.levels.len()];
        for i in order.iter().rev() {
            for input in &self.levels[*i].stage.inputs {
                if let Some(from) = self.find(&input.stage) {
                    used[from] |= used[*i] || input.lookup && reach[*i] != Reach::Apart;
                }
            }
        }
        for (reach, _) in reach.iter_mut().zip(used).filter(|(_, used)| *used) {
            if *reach == Reach::Apart {
                *reach = Reach::Lost;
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
                let mut listed = vec![0u64; level.outcomes.len()];
                for (event, stop) in &level.stops {
                    let outcome = level.events[*event as usize].outcome as usize;
                    listed[outcome] += u64::from(self.listed(&self.stops[*stop as usize]));
                }
                for (i, event) in level.events.iter().enumerate() {
                    let count = &mut counts[event.outcome as usize];
                    count.0 += 1;
                    count.1 += u64::from(marks.as_ref().is_none_or(|m| m[at][i]));
                }
                let chosen = |at: usize, i: usize| marks.as_ref().is_none_or(|m| m[at][i]);
                let (held, counted) = (self.correlation.as_ref())
                    .map_or_else(Default::default, |c| c.count(level, at, chosen));
                let outcomes: Vec<_> = level
                    .outcomes
                    .iter()
                    .zip(&counts)
                    .zip(&listed)
                    .enumerate()
                    .map(|(of, ((outcome, (total, shown)), listed))| {
                        let mut value = json!(outcome);
                        if outcome.kind == "stopped" {
                            value["listed"] = json!(listed);
                        }
                        value["total"] = json!(total);
                        value["shown"] = json!(shown);
                        if let Some(held) = held.get(of).filter(|held| **held > 0) {
                            value["held"] = json!(held);
                        }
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
                let before: HashSet<_> = level
                    .stage
                    .inputs
                    .iter()
                    .filter(|i| !i.lookup)
                    .filter_map(|i| Some(&self.levels[self.find(&i.stage)?].fields))
                    .flatten()
                    .collect();
                let fields: Vec<_> = self
                    .shown(level)
                    .iter()
                    .map(|f| {
                        json!({"name": f, "new": level.stage.kind != Kind::Source && !before.contains(f)})
                    })
                    .collect();
                json!({
                    "name": level.stage.name, "kind": level.stage.kind,
                    "inputs": level.stage.inputs, "group_by": level.stage.group_by,
                    "received": level.received, "out": out, "outcomes": outcomes,
                    "fields": fields, "selects": level.stage.selects,
                    "traced": level.traced, "seen": level.seen, "varies": level.varies,
                    "by_time": level.stage.by_time,
                    "followed": !lost[at],
                    "supply": self.supply.get(at), "unsaid": level.unsaid(),
                    "state": level.stage.state, "mixed": level.stage.mixed(),
                    "counts_held": counted,
                })
            })
            .collect();
        let journeys = (self.journeys.as_ref()).map(|j| j.answer(self, marks.as_ref(), &lost));
        Some(
            json!({"stages": stages, "failure": self.failure, "journeys": journeys, "ends": self.ends,
            "varies": self.varies, "errors": self.stops.len(),
            "correlation": self.correlation.as_ref().map(|c| c.summary(self))}),
        )
    }

    /// The first failure, when it withheld the records of every stage.
    pub(super) fn withheld(&self) -> Option<Value> {
        let first = self.stops.iter().find(|s| s.own).or(self.stops.first());
        self.together
            .then(|| json!({"first": first, "rejected": self.stops.len(), "failure": self.failure, "varies": self.varies}))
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
            "varies": self.varies,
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

    /// Whether a run writes this record to an errors file.
    fn listed(&self, stop: &Stop) -> bool {
        self.files.get(stop.file).is_some_and(Option::is_some)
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
        let mut value = json!({
            "id": id, "outcome": level.outcomes[event.outcome as usize].key, "cells": cells,
            "from": self.from(level, id),
        });
        if let Some(stop) = level.stops.get(&id) {
            let stop = &self.stops[*stop as usize];
            value["value"] = json!(stop.value);
            value["detail"] = json!(stop.detail);
            value["listed"] = json!(self.listed(stop));
        }
        if let Some(known) = &self.correlation
            && let Some(at) = self.find(&level.stage.name)
        {
            known.describe(self, at, id, &mut value);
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
        let trouble = |id: &u32| {
            let event = &level.events[*id as usize];
            level.outcomes[event.outcome as usize].trouble()
        };
        if let Some(Sort::Problems {
            problems_first: true,
        }) = sort
        {
            rows.sort_by_key(|id| std::cmp::Reverse(trouble(id)));
        }
        if let Some(Sort::Field { field, descending }) = sort {
            let cell = |id: &u32| {
                self.cell(&level.events[*id as usize], field)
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
                let turn = *descending && !x.text().is_empty() && !y.text().is_empty();
                (if turn { values.reverse() } else { values }).then(a.cmp(b))
            });
        }
        let fields = self.shown(level);
        let page: Vec<_> = rows
            .iter()
            .skip(offset)
            .take(limit.min(PAGE))
            .map(|id| self.wire(level, *id, &fields))
            .collect();
        Some(json!({"total": rows.len(), "of": level.events.len(), "fields": fields, "rows": page}))
    }

    /// Named records as they are at a stage, whether they fit the conditions or
    /// not. One that several others were joined to can be there more than once.
    pub(super) fn named(&self, stage: &str, names: &[Name], clauses: &[Clause]) -> Option<Value> {
        let (at, chosen) = self.chosen(stage, clauses)?;
        let level = &self.levels[at];
        let fields = self.shown(level);
        let mut found = vec![vec![]; names.len()];
        for id in 0..level.events.len() as u32 {
            let Some((of, number)) = self.start(level, id) else {
                continue;
            };
            for (name, found) in names.iter().zip(&mut found) {
                if name.number == number && name.of == of.stage.name {
                    found.push(id);
                }
            }
        }
        let records: Vec<_> = (found.iter())
            .map(|ids| {
                let rows = ids.iter().take(COPIES);
                json!({
                    "found": ids.len(),
                    "chosen": ids.iter().any(|id| chosen.binary_search(id).is_ok()),
                    "rows": rows.map(|id| self.wire(level, *id, &fields)).collect::<Vec<_>>(),
                })
            })
            .collect();
        Some(json!({"fields": fields, "records": records}))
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
        let journeys = self.journeys.as_ref().map_or(0, Journeys::weight);
        let within: usize = self.within.iter().map(|(_, call)| call.size()).sum();
        let correlation = self.correlation.as_ref().map_or(0, Correlation::weight);
        text + columns + events + stops + journeys + within + correlation
    }

    /// The field that sorts these records into the fewest groups. Fields with
    /// one value, or almost as many values as records, explain nothing.
    fn telling(&self, level: &Level, rows: &[u32]) -> Option<String> {
        let sample = &rows[..rows.len().min(2000)];
        self.shown(level)
            .into_iter()
            .filter_map(|field| {
                let mut values = HashSet::new();
                for id in sample {
                    let cell = self.cell(&level.events[*id as usize], &field);
                    values.insert(cell.map_or("", Cell::text));
                    if values.len() > 50 {
                        return None;
                    }
                }
                (values.len() > 1 && values.len() < sample.len()).then_some((values.len(), field))
            })
            .min_by_key(|(count, _)| *count)
            .map(|(_, field)| field)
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
        if !self.shown(level).iter().any(|f| f == field) {
            return None;
        }
        let mut tallies = self.tally(level, field, &rows);
        tallies.retain(|t| t.count > 0);
        let distinct = tallies.len();
        tallies.sort_by(|a, b| b.count.cmp(&a.count).then_with(|| a.text().cmp(b.text())));
        let top: Vec<_> = tallies
            .iter()
            .take(20)
            .map(|t| json!({"value": t.cell.wire(), "count": t.count, "bad": t.bad, "of": t.of}))
            .collect();
        Some(json!({
            "field": field,
            "total": rows.len(),
            "of": level.events.len(),
            "distinct": distinct,
            "top": top,
        }))
    }

    /// What each field holds among the chosen records. `top` lists every value
    /// of a field that has few, by how common they are among all records, so
    /// that a choice of records changes their counts and not their order.
    pub(super) fn columns(&self, stage: &str, clauses: &[Clause]) -> Option<Value> {
        let (at, rows) = self.chosen(stage, clauses)?;
        let level = &self.levels[at];
        let columns: Vec<_> = self
            .shown(level)
            .into_iter()
            .map(|field| {
                let mut tallies = self.tally(level, &field, &rows);
                let distinct = tallies.iter().filter(|t| t.count > 0).count();
                let empty = tallies.iter().find(|t| t.text().is_empty());
                let empty = empty.map_or(0, |t| t.count);
                if tallies.len() > FEW_VALUES {
                    return json!({"field": field, "distinct": distinct, "empty": empty});
                }
                tallies.sort_by(|a, b| b.of.cmp(&a.of).then_with(|| a.text().cmp(b.text())));
                let top: Vec<_> = tallies
                    .iter()
                    .map(|t| json!({"value": t.cell.wire(), "count": t.count}))
                    .collect();
                json!({"field": field, "distinct": distinct, "empty": empty, "top": top})
            })
            .collect();
        Some(json!({"total": rows.len(), "columns": columns}))
    }

    /// How often each value of a field occurs in a stage, in no order. Values
    /// that read the same are one, whatever their types are.
    fn tally(&self, level: &Level, field: &str, chosen: &[u32]) -> Vec<Tally<'_>> {
        let mut marks = vec![false; level.events.len()];
        for id in chosen {
            marks[*id as usize] = true;
        }
        // Equal cells mostly share one place, which is cheaper to compare than
        // their text.
        let mut places: HashMap<Option<u32>, Tally> = HashMap::new();
        let mut column = None;
        for (id, event) in level.events.iter().enumerate() {
            if column.is_none_or(|(table, _)| table != event.table) {
                let columns = &self.tables[event.table as usize].columns;
                column = Some((event.table, columns.iter().find(|c| c.name == field)));
            }
            let values = column.and_then(|(_, found)| found);
            let place = values.map(|c| c.values[event.row as usize]);
            let cell = place.and_then(|p| self.cells.get(p as usize));
            // The value that stands for those that read the same is a chosen one.
            let first = (!marks[id], id);
            let tally = places.entry(place).or_insert_with(|| Tally {
                cell: cell.unwrap_or(&Cell::Null),
                first,
                count: 0,
                bad: 0,
                of: 0,
            });
            tally.first = tally.first.min(first);
            tally.of += 1;
            if marks[id] {
                tally.count += 1;
                tally.bad += u64::from(level.outcomes[event.outcome as usize].trouble() > 0);
            }
        }
        let mut texts: HashMap<&str, Tally> = HashMap::new();
        for tally in places.into_values() {
            texts
                .entry(tally.cell.text())
                .and_modify(|same| {
                    if tally.first < same.first {
                        (same.cell, same.first) = (tally.cell, tally.first);
                    }
                    same.count += tally.count;
                    same.bad += tally.bad;
                    same.of += tally.of;
                })
                .or_insert(tally);
        }
        texts.into_values().collect()
    }

    /// One record before and after a stage.
    pub(super) fn record(&self, stage: &str, id: u32) -> Option<Value> {
        let at = self.find(stage)?;
        let level = &self.levels[at];
        let event = level.events.get(id as usize)?;
        let fields = self.shown(level);
        let mut value = json!({
            "fields": fields,
            "after": self.wire(level, id, &fields),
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

    /// What each stage made of one record, where the conditions leave one.
    pub(super) fn follow(&self, clauses: &[Clause]) -> Option<Value> {
        let marks = self.marks(clauses)??;
        let records: Vec<_> = (self.levels.iter().zip(&marks))
            .filter_map(|(level, marks)| {
                let mut chosen = (marks.iter().enumerate()).filter(|(_, mark)| **mark);
                let (Some((id, _)), None) = (chosen.next(), chosen.next()) else {
                    return None;
                };
                let mut record = self.record(&level.stage.name, id as u32)?;
                record["stage"] = json!(level.stage.name);
                Some(record)
            })
            .collect();
        Some(json!(records))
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
        // A run that fails stops its stages wherever they are, so how far they
        // got is not an effect of the change. It may even finish another time.
        let cut = [self, draft]
            .into_iter()
            .filter(|run| run.failure.is_some())
            .map(|run| {
                if run.varies.is_some() {
                    "unknown"
                } else {
                    "failed"
                }
            })
            .max();
        for level in &draft.levels {
            let name = &level.stage.name;
            let Some(old) = self.find(name).map(|i| &self.levels[i]) else {
                all.push(json!({"stage": name, "change": "added"}));
                continue;
            };
            // Two runs of one draft would differ here as well.
            let differs = |l: &Level| l.varies.is_some() || l.stage.by_time;
            if differs(old) || differs(level) {
                all.push(json!({"stage": name, "change": "unknown"}));
                continue;
            }
            if !old.seen || !level.seen {
                all.push(json!({"stage": name, "change": "uncounted"}));
                continue;
            }
            let count = |l: &Level| {
                l.events
                    .iter()
                    .filter(|e| !l.outcomes[e.outcome as usize].ends)
                    .count()
            };
            let (before, after) = (count(old), count(level));
            // Compare as sets. The engine does not promise an order for
            // groups, so position says nothing about what changed. Stages that
            // go by that order were left out above.
            let mut fields = level.fields.clone();
            fields.extend(
                old.fields
                    .iter()
                    .filter(|f| !level.fields.contains(f))
                    .cloned(),
            );
            // Nor can values that are new in every run show an effect.
            fields.retain(|f| !old.stage.timed.contains(f) && !level.stage.timed.contains(f));
            let mut timed = level.stage.stamps.clone();
            timed.extend(old.stage.stamps.iter().cloned());
            timed.sort();
            timed.dedup();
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
            if let (Some(cut), false) = (cut, same) {
                all.push(json!({"stage": name, "change": cut}));
                continue;
            }
            let mut effect = if same {
                json!({"stage": name, "change": "time"})
            } else {
                json!({"stage": name, "change": if before == after {"values"} else {"count"},
                    "before": before, "after": after, "differ": differ,
                    "examples": self.examples(old, draft, level, &fields)})
            };
            let ways = Self::moved(old, level);
            if !ways.is_empty() {
                effect["ways"] = json!(ways);
            }
            if !timed.is_empty() {
                effect["timed"] = json!(timed);
            }
            if !same || !timed.is_empty() {
                all.push(effect);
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
    /// Records may have gone on without a match, and none of them tells.
    fn unsaid(&self) -> bool {
        self.stage.keeps
            && (self.events.iter()).any(|e| self.outcomes[e.outcome as usize].kind == "passed")
    }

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
