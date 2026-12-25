//! Which records a change affects, told by a few of them.
use super::{Capture, Cell, Event, Kind, Level, NONE, UNKNOWN};
use serde_json::{Value, json};
use std::collections::HashMap;

/// The most records named for one stage.
const EXAMPLES: usize = 5;
/// The most fields told of one of them.
const FIELDS: usize = 4;

impl Capture {
    /// The record of a source, or the group, that a record was made from.
    fn root<'a>(&'a self, level: &'a Level, event: &Event) -> Option<(&'a Level, Event)> {
        let (mut level, mut event) = (level, *event);
        while event.parent != UNKNOWN {
            level = &self.levels[event.parent.stage as usize];
            event = *level.events.get(event.parent.event as usize)?;
        }
        Some((level, event))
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

    /// The only record with each name. Where several have it, as after a split
    /// that sends copies, none can be told from the others.
    fn singles(&self, level: &Level) -> HashMap<u128, u32> {
        let mut all = HashMap::new();
        for (at, event) in level.events.iter().enumerate() {
            if let Some(name) = self.name(level, event) {
                let mut short = [0; 16];
                let hash = blake3::hash(name.to_string().as_bytes());
                short.copy_from_slice(&hash.as_bytes()[..16]);
                all.entry(u128::from_le_bytes(short))
                    .and_modify(|at| *at = NONE)
                    .or_insert(at as u32);
            }
        }
        all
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
        let (before, after) = (self.singles(old), draft.singles(new));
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
            Some(value)
        };
        pairs.into_iter().filter_map(told).collect()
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
