//! Which records a change affects, told by a few of them.
use super::{Capture, Cell, Event, Kind, Level, NONE, UNKNOWN};
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};

/// The most records named for one stage.
const EXAMPLES: usize = 5;
/// The most fields told of one of them.
const FIELDS: usize = 4;
/// The most fields sent to tell which record it is.
const RECORD: usize = 40;

/// What the steps that make records are called in the version before a draft.
#[derive(Default)]
struct Renamed {
    was: HashMap<String, String>,
    /// New or gone, and it is not clear which was which.
    unclear: HashSet<String>,
}

impl Capture {
    /// Sources and groups that only have another name in a draft.
    fn renamed(&self, draft: &Self) -> Renamed {
        let only = |here: &'_ Self, there: &Self| {
            let of = |l: &&Level| matches!(l.stage.kind, Kind::Source | Kind::Aggregate);
            let new = |l: &&Level| there.find(&l.stage.name).is_none();
            (here.levels.iter().enumerate())
                .filter(|(_, l)| of(l) && new(l))
                .map(|(at, _)| at)
                .collect::<Vec<_>>()
        };
        let alike = |old: usize, new: usize| {
            let (old, new) = (&self.levels[old], &draft.levels[new]);
            old.stage.kind == new.stage.kind
                && old.stage.group_by == new.stage.group_by
                && (old.stage.kind != Kind::Source || self.same_data(old, draft, new))
        };
        let (gone, new) = (only(self, draft), only(draft, self));
        let mut renamed = Renamed::default();
        for &at in &new {
            let was: Vec<_> = gone.iter().filter(|old| alike(**old, at)).collect();
            let Some(&&old) = was.first() else { continue };
            let name = draft.levels[at].stage.name.clone();
            // A grouping of other records can have groups of the same names.
            let same = draft.levels[at].stage.kind == Kind::Source
                || Self::same_input(&self.levels[old], &draft.levels[at], &renamed.was);
            if same && was.len() == 1 && new.iter().filter(|n| alike(old, **n)).count() == 1 {
                let old = self.levels[old].stage.name.clone();
                renamed.was.insert(name, old);
            } else {
                renamed.unclear.insert(name);
                let names = was.iter().map(|old| self.levels[**old].stage.name.clone());
                renamed.unclear.extend(names);
            }
        }
        renamed
    }

    /// Whether two sources read the same records, whatever they are called.
    fn same_data(&self, old: &Level, draft: &Self, new: &Level) -> bool {
        old.fields == new.fields
            && old.events.len() == new.events.len()
            && old.events.iter().zip(&new.events).all(|(a, b)| {
                (old.fields.iter())
                    .all(|f| self.cell(a, f).map(Cell::wire) == draft.cell(b, f).map(Cell::wire))
            })
    }

    /// Whether two groupings that have another name read the same step.
    fn same_input(old: &Level, new: &Level, was: &HashMap<String, String>) -> bool {
        let of = |l: &Level, renamed: bool| {
            let name = |name: &String| match was.get(name) {
                Some(was) if renamed => was.clone(),
                _ => name.clone(),
            };
            (l.stage.inputs.iter())
                .map(|i| (name(&i.stage), i.port.clone(), i.lookup))
                .collect::<Vec<_>>()
        };
        of(old, false) == of(new, true)
    }

    /// The record of a source, or the group, that a record was made from.
    fn root<'a>(&'a self, level: &'a Level, event: &Event) -> Option<(&'a Level, Event)> {
        let (mut level, mut event) = (level, *event);
        while event.parent != UNKNOWN {
            level = &self.levels[event.parent.stage as usize];
            event = *level.events.get(event.parent.event as usize)?;
        }
        Some((level, event))
    }

    /// Where a record started, which gives it one number at every step it comes
    /// to: its row at a source, as listed for one with an error, or its place
    /// among the groups. A step whose records cannot be followed back counts its own.
    pub(super) fn start<'a>(&'a self, level: &'a Level, id: u32) -> Option<(&'a Level, u64)> {
        let (mut level, mut id) = (level, id);
        loop {
            let event = level.events.get(id as usize)?;
            if event.parent != UNKNOWN {
                level = &self.levels[event.parent.stage as usize];
                id = event.parent.event;
                continue;
            }
            let row = || self.number(self.tables[event.table as usize].row[event.row as usize]);
            let number = (level.stage.kind == Kind::Source).then(row).flatten();
            // A record that a step made, such as a total, has no row. It can
            // still be what a call of shared steps starts with.
            let number = number.filter(|row| *row > 0);
            return Some((level, number.unwrap_or(u64::from(id) + 1)));
        }
    }

    pub(super) fn from(&self, level: &Level, id: u32) -> Option<Value> {
        let (level, number) = self.start(level, id)?;
        Some(json!({"of": level.stage.name, "kind": level.stage.kind, "number": number}))
    }

    /// What a record is called in every run over the same data: where it
    /// started, with its row there or the values of its group.
    fn name(&self, level: &Level, event: &Event) -> Option<Value> {
        let (level, event) = self.root(level, event)?;
        let of = &level.stage.name;
        match level.stage.kind {
            Kind::Source => {
                let row = self.number(self.tables[event.table as usize].row[event.row as usize])?;
                Some(json!({"of": of, "row": row}))
            }
            Kind::Aggregate => {
                let group: Vec<_> = (level.stage.group_by.iter())
                    .map(|field| Some((field, self.cell(&event, field)?.wire())))
                    .collect::<Option<_>>()?;
                Some(json!({"of": of, "group": group}))
            }
            _ => None,
        }
    }

    /// The only record with each name. Where several have it, none can be told
    /// from the others.
    ///
    /// Nothing where a record has no name or is not listed, as when a split
    /// sends copies that come together again. Any record can then be there
    /// once more, so none is known to be missing or to be the only one.
    fn singles(&self, level: &Level, renamed: &Renamed) -> Option<HashMap<u128, u32>> {
        if !level.seen {
            return None;
        }
        let mut all = HashMap::new();
        for (at, event) in level.events.iter().enumerate() {
            let mut name = self.name(level, event)?;
            let of = name["of"].as_str().unwrap_or_default();
            if renamed.unclear.contains(of) {
                continue;
            }
            if let Some(was) = renamed.was.get(of) {
                name["of"] = json!(was);
            }
            let mut short = [0; 16];
            let hash = blake3::hash(name.to_string().as_bytes());
            short.copy_from_slice(&hash.as_bytes()[..16]);
            all.entry(u128::from_le_bytes(short))
                .and_modify(|at| *at = NONE)
                .or_insert(at as u32);
        }
        Some(all)
    }

    /// Some records of a stage that differ in a draft, in the order of the
    /// draft and then those that no longer come.
    pub(super) fn examples(
        &self,
        old: &Level,
        draft: &Self,
        new: &Level,
        fields: &[String],
    ) -> Vec<Value> {
        let renamed = self.renamed(draft);
        // The old run has none of the new names.
        let (Some(before), Some(after)) =
            (self.singles(old, &renamed), draft.singles(new, &renamed))
        else {
            return vec![];
        };
        let mut pairs: Vec<(Option<u32>, Option<u32>)> = vec![];
        for (name, now) in &after {
            match before.get(name) {
                _ if *now == NONE => {}
                Some(&NONE) => {}
                None => pairs.push((None, Some(*now))),
                Some(was) => {
                    let events = (&old.events[*was as usize], &new.events[*now as usize]);
                    if self.identity(old, events.0, fields) != draft.identity(new, events.1, fields)
                    {
                        pairs.push((Some(*was), Some(*now)));
                    }
                }
            }
        }
        for (name, was) in &before {
            if *was != NONE && !after.contains_key(name) {
                pairs.push((Some(*was), None));
            }
        }
        pairs.sort_unstable_by_key(|(was, now)| (now.is_none(), *now, *was));
        pairs.truncate(EXAMPLES);
        let told = |(was, now): (Option<u32>, Option<u32>)| {
            let was = was.map(|at| &old.events[at as usize]);
            let now = now.map(|at| &new.events[at as usize]);
            let mut value = match (was, now) {
                (_, Some(event)) => draft.name(new, event)?,
                (Some(event), None) => self.name(old, event)?,
                (None, None) => return None,
            };
            if let Some(event) = was {
                value["was"] = json!(old.outcomes[event.outcome as usize]);
            }
            if let Some(event) = now {
                value["now"] = json!(new.outcomes[event.outcome as usize]);
            }
            if let (Some(was), Some(now)) = (was, now) {
                let wire =
                    |cell: Option<&Cell>| cell.map_or_else(|| json!({"missing": true}), Cell::wire);
                let cells: Vec<_> = (fields.iter())
                    .map(|f| (f, wire(self.cell(was, f)), wire(draft.cell(now, f))))
                    .filter(|(_, was, now)| was != now)
                    .collect();
                value["more"] = json!(cells.len().saturating_sub(FIELDS));
                value["cells"] = json!(cells[..cells.len().min(FIELDS)]);
            }
            let (run, event) = match (was, now) {
                (_, Some(now)) => (draft, now),
                (Some(was), None) => (self, was),
                (None, None) => return None,
            };
            let record: Vec<_> = (fields.iter())
                .filter_map(|f| Some((f, run.cell(event, f)?.wire())))
                .take(RECORD)
                .collect();
            value["record"] = json!(record);
            Some(value)
        };
        pairs.into_iter().filter_map(told).collect()
    }

    /// How many records went each way at a stage in both runs, where that differs.
    pub(super) fn moved(old: &Level, new: &Level) -> Vec<Value> {
        let count = |level: &Level, key: &str| {
            (level.events.iter())
                .filter(|e| level.outcomes[e.outcome as usize].key == key)
                .count()
        };
        let gone = (old.outcomes.iter()).filter(|o| !new.outcomes.iter().any(|n| n.key == o.key));
        (new.outcomes.iter().chain(gone))
            .map(|o| (o, count(old, &o.key), count(new, &o.key)))
            .filter(|(_, before, after)| before != after)
            .map(|(o, before, after)| json!({"outcome": o, "before": before, "after": after}))
            .collect()
    }

    /// The first records of one stage and what came of all of them there, for
    /// a draft that nobody keeps.
    pub(in super::super) fn sample(&self, stage: &str) -> Option<Value> {
        let summary = self.summary(&[])?;
        let counted = (summary["stages"].as_array()?.iter()).find(|s| s["name"] == stage)?;
        let records = self.levels[self.find(stage)?].events.len().min(3);
        let records: Vec<_> = (0..records)
            .filter_map(|id| self.record(stage, id as u32))
            .collect();
        Some(json!({"stage": counted, "records": records, "failure": self.failure}))
    }
}
