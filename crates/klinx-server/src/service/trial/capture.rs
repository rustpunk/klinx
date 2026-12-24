//! The records of one finished test run, and the questions asked of them.
//!
//! Every distinct value is stored once and each column is a list of value
//! numbers. A field that passes unchanged through ten stages therefore costs
//! ten small lists and one copy of its text.
use crate::compile::trial::{Input, Kind, Leaves, ORIGIN, ROW, Report, Stage};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashMap};

const NONE: u32 = u32::MAX;
const PAGE: usize = 200;

enum Cell {
    Null,
    Text(Box<str>),
    Number(Box<str>, f64),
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
            Self::Number(text, _) => json!({ "n": text }),
            Self::Bool(value) => json!({ "b": value }),
            Self::Nested(text) => json!({ "j": text }),
        }
    }
    fn text(&self) -> &str {
        match self {
            Self::Null => "",
            Self::Text(t) | Self::Number(t, _) | Self::Nested(t) => t,
            Self::Bool(true) => "true",
            Self::Bool(false) => "false",
        }
    }
    fn order(&self) -> (u8, f64, &str) {
        match self {
            Self::Number(_, n) => (0, *n, ""),
            Self::Null => (2, 0., ""),
            other => (1, 0., other.text()),
        }
    }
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
    /// The field and value the engine rejected, by event.
    stops: HashMap<u32, (String, String)>,
}

pub(super) struct Capture {
    cells: Vec<Cell>,
    tables: Vec<Table>,
    levels: Vec<Level>,
    pub failure: Option<String>,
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
    Is,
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

fn read(
    line: &str,
    cells: &mut Vec<Cell>,
    seen: &mut HashMap<String, u32>,
    table: &mut Table,
    index: &mut HashMap<String, usize>,
) -> Option<()> {
    let object: serde_json::Map<String, Value> = serde_json::from_str(line).ok()?;
    let row = table.len;
    for (name, value) in object {
        let key = serde_json::to_string(&value).ok()?;
        let next = cells.len() as u32;
        let id = *seen.entry(key.clone()).or_insert_with(|| {
            cells.push(match value {
                Value::Null => Cell::Null,
                Value::Bool(b) => Cell::Bool(b),
                Value::Number(n) => {
                    let text = n.to_string();
                    let number = text.parse().unwrap_or(f64::NAN);
                    Cell::Number(text.into(), number)
                }
                Value::String(s) => Cell::Text(s.into()),
                _ => Cell::Nested(key.into()),
            });
            next
        });
        let column = match name.as_str() {
            ROW => &mut table.row,
            ORIGIN => &mut table.origin,
            _ => {
                let at = *index.entry(name.clone()).or_insert_with(|| {
                    table.columns.push(Column {
                        name,
                        values: vec![],
                    });
                    table.columns.len() - 1
                });
                &mut table.columns[at].values
            }
        };
        column.resize(row, NONE);
        column.push(id);
    }
    table.len += 1;
    Some(())
}

impl Capture {
    pub(super) fn new(report: Report, mut bytes: &[u8]) -> Option<Self> {
        let mut cells = vec![Cell::Null];
        let mut seen = HashMap::from([("null".to_owned(), 0)]);
        let mut tables = vec![];
        for length in &report.tables {
            let (table, rest) = bytes.split_at_checked(*length as usize)?;
            bytes = rest;
            let mut result = Table {
                columns: vec![],
                row: vec![],
                origin: vec![],
                len: 0,
            };
            let mut index = HashMap::new();
            // A run that failed can leave its last line unfinished.
            for line in std::str::from_utf8(table).ok()?.lines() {
                if read(line, &mut cells, &mut seen, &mut result, &mut index).is_none() {
                    break;
                }
            }
            for column in &mut result.columns {
                column.values.resize(result.len, NONE);
            }
            result.row.resize(result.len, NONE);
            result.origin.resize(result.len, NONE);
            tables.push(result);
        }
        drop(seen);
        let mut capture = Self {
            cells,
            tables,
            levels: vec![],
            failure: report.failure,
        };
        let mut stops: HashMap<&str, HashMap<u64, Vec<_>>> = HashMap::new();
        for stop in &report.stops {
            stops
                .entry(&stop.stage)
                .or_default()
                .entry(stop.row)
                .or_default()
                .push(stop);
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
                let level = capture.level(stage, &built, &names, stops.get(stage.name.as_str()));
                built[at] = Some(level);
            }
        }
        capture.levels = built.into_iter().collect::<Option<_>>()?;
        Some(capture)
    }

    fn number(&self, cell: u32) -> Option<u64> {
        match self.cells.get(cell as usize)? {
            Cell::Number(text, _) => text.parse().ok(),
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
        stops: Option<&HashMap<u64, Vec<&crate::compile::trial::Stop>>>,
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
        let mut by_row: HashMap<u64, Vec<(Parent, Option<&str>)>> = HashMap::new();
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
            for parent in &arrived {
                if let Some(event) = source(parent) {
                    level.events.push(Event {
                        outcome: 0,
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
            let first = level.outcomes.len() as u32;
            level.outcomes.extend(match (&output.port, stage.kind) {
                (Some(port), _) => vec![Outcome {
                    port: Some(port.clone()),
                    ..plain(&format!("to:{port}"), "to")
                }],
                (None, Kind::Source) => vec![plain("read", "read")],
                (None, Kind::Aggregate) => vec![plain("groups", "groups")],
                (None, Kind::Combine) if matched.is_some() => {
                    vec![plain("matched", "matched"), plain("unmatched", "unmatched")]
                }
                _ => vec![plain("passed", "passed")],
            });
            for i in 0..table.len {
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
        if grouping {
            // Groups finish in no fixed order. Show them in key order, so two
            // tests of one draft look the same.
            level.events.sort_by(|a, b| {
                stage
                    .group_by
                    .iter()
                    .map(|field| {
                        let part = |e| self.cell(e, field).unwrap_or(&Cell::Null).order();
                        let (x, y) = (part(a), part(b));
                        x.0.cmp(&y.0)
                            .then_with(|| x.1.total_cmp(&y.1))
                            .then_with(|| x.2.cmp(y.2))
                    })
                    .find(|o| o.is_ne())
                    .unwrap_or(std::cmp::Ordering::Equal)
            });
            level.traced = self.join(&mut level, &arrived, built);
        }
        // Without links an unmatched record cannot be told from a matched one.
        if matched.is_some() && !level.traced {
            for event in &mut level.events {
                event.outcome = 0;
            }
            level.outcomes = vec![plain("passed", "passed")];
        }
        level.fields = self.fields(&level.events);
        // After a failure, a record that did not leave may only be unfinished.
        if stage.kind != Kind::Source
            && !grouping
            && level.traced
            && level.seen
            && self.failure.is_none()
        {
            self.endings(&mut level, &arrived, built, stops, &by_row);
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

    /// Records that arrived and did not leave, with the engine's reason.
    fn endings(
        &self,
        level: &mut Level,
        arrived: &[Parent],
        built: &[Option<Level>],
        stops: Option<&HashMap<u64, Vec<&crate::compile::trial::Stop>>>,
        by_row: &HashMap<u64, Vec<(Parent, Option<&str>)>>,
    ) {
        let left: std::collections::HashSet<_> = level
            .events
            .iter()
            .map(|e| (e.parent.stage, e.parent.event))
            .collect();
        let mut reasons: BTreeMap<(String, String), u32> = BTreeMap::new();
        let mut silent = None;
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
            let table = &self.tables[from.table as usize];
            let row = self.number(table.row[from.row as usize]);
            let origin = self.origin(table.origin[from.row as usize]);
            let stop = row.and_then(|row| {
                let alone = by_row.get(&row).is_some_and(|all| all.len() == 1);
                stops?
                    .get(&row)?
                    .iter()
                    .find(|s| alone || origin.is_some_and(|o| s.origin == o))
            });
            let event = level.events.len() as u32;
            let outcome = match stop {
                Some(stop) => {
                    level
                        .stops
                        .insert(event, (stop.field.clone(), stop.value.clone()));
                    *reasons
                        .entry((stop.reason.clone(), stop.field.clone()))
                        .or_insert_with(|| {
                            level.outcomes.push(Outcome {
                                key: format!("stopped:{}:{}", stop.reason, stop.field),
                                kind: "stopped",
                                port: None,
                                reason: None,
                                category: Some(stop.reason.clone()),
                                field: Some(stop.field.clone()).filter(|f| !f.is_empty()),
                                ends: true,
                            });
                            level.outcomes.len() as u32 - 1
                        })
                }
                None => *silent.get_or_insert_with(|| {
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
    fn join(&self, level: &mut Level, arrived: &[Parent], built: &[Option<Level>]) -> bool {
        if level.stage.group_by.is_empty() {
            if level.events.len() == 1 {
                level.joined = arrived.iter().map(|p| ((p.stage, p.event), 0)).collect();
            }
            return level.events.len() == 1;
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
        for (index, event) in level.events.iter().enumerate() {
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
                    let number: Option<f64> = value.trim().parse().ok();
                    if matches!(op, Op::Above | Op::Below) && number.is_none() {
                        return None;
                    }
                    let wanted = value.trim().to_lowercase();
                    for (mark, event) in marks[at].iter_mut().zip(&level.events) {
                        let cell = self.cell(event, name).unwrap_or(&Cell::Null);
                        *mark = match (op, cell) {
                            (Op::Empty, c) => c.text().is_empty(),
                            (_, Cell::Null) => false,
                            (Op::Is, Cell::Number(_, n)) if number.is_some() => Some(*n) == number,
                            (Op::Is, c) => c.text().to_lowercase() == wanted,
                            (Op::Contains, c) => c.text().to_lowercase().contains(&wanted),
                            (Op::Above, Cell::Number(_, n)) => number.is_some_and(|v| *n > v),
                            (Op::Below, Cell::Number(_, n)) => number.is_some_and(|v| *n < v),
                            _ => false,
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
            if level.stage.kind == Kind::Aggregate {
                for ((stage, event), group) in &level.joined {
                    if marks[*i][*group as usize] {
                        marks[*stage as usize][*event as usize] = true;
                    }
                }
            } else {
                for (index, event) in level.events.iter().enumerate() {
                    if marks[*i][index] && event.parent != UNKNOWN {
                        marks[event.parent.stage as usize][event.parent.event as usize] = true;
                    }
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
                })
            })
            .collect();
        Some(json!({"stages": stages, "failure": self.failure}))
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
        if let Some((_, bad)) = level.stops.get(&id) {
            value["value"] = json!(bad);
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
            let order = |id: &u32| {
                self.cell(&level.events[*id as usize], &sort.field)
                    .unwrap_or(&Cell::Null)
                    .order()
            };
            rows.sort_by(|a, b| {
                let (x, y) = (order(a), order(b));
                let values = x.1.total_cmp(&y.1).then_with(|| x.2.cmp(y.2));
                // Empty values stay last in both directions.
                x.0.cmp(&y.0)
                    .then(if sort.descending {
                        values.reverse()
                    } else {
                        values
                    })
                    .then(a.cmp(b))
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
            .map(|t| (t.columns.len() + 2) * t.len * size_of::<u32>())
            .sum();
        let events: usize = self
            .levels
            .iter()
            .map(|l| l.events.len() * size_of::<Event>())
            .sum();
        text + columns + events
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
        let mut counts: HashMap<(u8, &str), (u64, Value)> = HashMap::new();
        for id in &rows {
            let cell = self
                .cell(&level.events[*id as usize], field)
                .unwrap_or(&Cell::Null);
            let kind = matches!(cell, Cell::Null) as u8;
            counts
                .entry((kind, cell.text()))
                .or_insert_with(|| (0, cell.wire()))
                .0 += 1;
        }
        let distinct = counts.len();
        let mut top: Vec<_> = counts.into_iter().collect();
        top.sort_by(|a, b| b.1.0.cmp(&a.1.0).then_with(|| a.0.cmp(&b.0)));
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
        if level.stage.kind == Kind::Aggregate {
            if level.traced {
                value["members"] = json!(level.joined.values().filter(|g| **g == id).count());
            }
        } else if event.parent != UNKNOWN {
            let from = &self.levels[event.parent.stage as usize];
            value["from"] = json!(from.stage.name);
            value["before_fields"] = json!(from.fields);
            value["before"] = self.wire(from, event.parent.event, &from.fields);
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

impl Level {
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
