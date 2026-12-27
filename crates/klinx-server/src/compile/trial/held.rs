//! Which records a run holds back because another record of their correlation
//! group failed.
//!
//! The engine withholds them from every output, also from the attached ones, so
//! a run of the draft as written never shows how far they came. A run without
//! the correlation keys does. It reads each source in the order that its key
//! would give it, because some steps go by that order. Whatever the two runs do
//! not have in common was held back. Nothing here decides that by itself: where
//! the runs disagree in any other way, there is no answer.
use super::*;
use clinker_plan::config::{SortField, SortOrder, pipeline_node::PropagateCkSpec};
use serde_json::{Map, Value};

/// A source whose records are only written if all of their group are.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) struct Key {
    pub source: String,
    pub fields: Vec<String>,
}

pub(super) fn keys(config: &PipelineConfig) -> Vec<Key> {
    let key = |node: &Spanned<PipelineNode>| match &node.value {
        PipelineNode::Source { header, config } => Some(Key {
            source: header.name.clone(),
            fields: (config.correlation_key.as_ref()?.fields().into_iter())
                .map(str::to_owned)
                .collect(),
        }),
        _ => None,
    };
    config.nodes.iter().filter_map(key).collect()
}

/// The draft without its correlation keys, with each source in the order that
/// the planner gives one with a key.
pub(super) fn without_keys(config: &PipelineConfig) -> PipelineConfig {
    let mut config = config.clone();
    for node in &mut config.nodes {
        match &mut node.value {
            PipelineNode::Source { config, .. } => {
                let Some(key) = config.correlation_key.take() else {
                    continue;
                };
                let fields = key.fields();
                let declared: Vec<_> = (config.source.sort_order.iter().flatten())
                    .map(|spec| spec.clone().into_sort_field())
                    .collect();
                let sorted = fields.len() <= declared.len()
                    && fields.iter().zip(&declared).all(|(f, d)| *f == d.field);
                if sorted {
                    continue;
                }
                let first = fields.iter().map(|field| SortField {
                    field: (*field).to_owned(),
                    order: SortOrder::Asc,
                    null_order: None,
                });
                let rest = (declared.into_iter()).filter(|d| !fields.contains(&d.field.as_str()));
                config.source.sort_order =
                    Some(first.chain(rest).map(SortFieldSpec::Full).collect());
                // The file does not claim this order, so it is no fault of it.
                config.source.on_unsorted = None;
            }
            // It can name keys, which are not there any more.
            PipelineNode::Combine { config, .. } => config.propagate_ck = PropagateCkSpec::Driver,
            _ => {}
        }
    }
    config
}

/// Whether the same records failed, for the same reasons.
pub(super) fn alike(a: &[Stop], b: &[Stop]) -> bool {
    let own = |stops: &[Stop]| {
        let mut all: Vec<_> = (stops.iter().filter(|s| s.own))
            .map(|s| {
                let place = (s.stage.clone(), s.inside.clone(), s.origin.clone(), s.row);
                (place, s.reason.clone(), s.field.clone(), s.value.clone())
            })
            .collect();
        all.sort_unstable();
        all
    };
    own(a) == own(b)
}

/// The tables of a run without the keys, with the records of each that the run
/// with them held back.
pub(super) struct Compared {
    pub tables: Vec<Vec<u8>>,
    pub held: Vec<Vec<u32>>,
}

/// Compare what every step gave in both runs. Nothing if a record of the run
/// with the keys has no counterpart, or if it is not clear which one it has.
pub(super) fn compare(stages: &[Stage], reached: &[&[u8]], kept: &[&[u8]]) -> Option<Compared> {
    let mut result = Compared {
        tables: reached.iter().map(|t| t.to_vec()).collect(),
        held: vec![vec![]; reached.len()],
    };
    for (at, stage) in stages.iter().enumerate() {
        for table in stage.outputs.iter().filter_map(|o| o.table) {
            let names = identity(stages, at);
            let (lines, held) = rows(
                reached.get(table)?,
                kept.get(table)?,
                &stage.timed,
                names.as_deref(),
            )?;
            result.tables[table] = lines;
            result.held[table] = held;
        }
    }
    Some(result)
}

/// The fields that tell the records of a step apart when they are totals, which
/// have no record of a source to go by.
fn identity(stages: &[Stage], at: usize) -> Option<Vec<String>> {
    let mut at = at;
    // As many steps as there are, so that a circle ends.
    for _ in stages {
        let stage = &stages[at];
        if stage.kind == Kind::Aggregate {
            return Some(stage.group_by.clone());
        }
        let mut before = stage.inputs.iter().filter(|i| !i.lookup);
        let (Some(input), None) = (before.next(), before.next()) else {
            return None;
        };
        at = stages.iter().position(|s| s.name == input.stage)?;
    }
    None
}

fn rows(
    reached: &[u8],
    kept: &[u8],
    timed: &[String],
    names: Option<&[String]>,
) -> Option<(Vec<u8>, Vec<u32>)> {
    let read = |line: &[u8]| serde_json::from_slice::<Map<String, Value>>(line).ok();
    // A value that is new in every run says nothing about which record it is.
    let plain = |line: &[u8]| -> Option<Vec<u8>> {
        if timed.is_empty() {
            return Some(line.to_vec());
        }
        let mut record = read(line)?;
        record.retain(|name, _| !timed.contains(name));
        serde_json::to_vec(&record).ok()
    };
    let lines = |table: &'_ [u8]| -> Vec<std::ops::Range<usize>> {
        let mut from = 0;
        (table.split_inclusive(|b| *b == b'\n'))
            .map(|line| {
                let range = from..from + line.len();
                from = range.end;
                range
            })
            .collect()
    };
    let (all, some) = (lines(reached), lines(kept));
    if some.len() > all.len() {
        return None;
    }
    let mut left: HashMap<Vec<u8>, Vec<usize>> = HashMap::new();
    for (index, range) in some.iter().enumerate() {
        left.entry(plain(&kept[range.clone()])?)
            .or_default()
            .push(index);
    }
    let mut same: HashMap<Vec<u8>, Vec<usize>> = HashMap::new();
    for (index, range) in all.iter().enumerate() {
        same.entry(plain(&reached[range.clone()])?)
            .or_default()
            .push(index);
    }
    let mut missing = vec![];
    for (line, places) in same {
        match left.remove(&line).map_or(0, |found| found.len()) {
            0 => missing.extend(places),
            // Of records that are the same in every way, some went and some
            // did not, and nothing tells which.
            n if n != places.len() => return None,
            _ => {}
        }
    }
    missing.sort_unstable();
    let differ: Vec<usize> = left.into_values().flatten().collect();
    if differ.is_empty() {
        let held = missing.into_iter().map(|at| at as u32).collect();
        return Some((reached.to_vec(), held));
    }
    // Totals leave out records that failed, so a record can have other values
    // with the key. Those are what a real run writes.
    let name = |line: &[u8]| -> Option<String> {
        let record = read(line)?;
        let parts: Vec<_> = match names {
            Some(names) => names.iter().map(|n| record.get(n)).collect::<Option<_>>()?,
            None => vec![record.get(ROW)?, record.get(ORIGIN)?],
        };
        serde_json::to_string(&parts).ok()
    };
    let mut known: HashMap<String, usize> = HashMap::new();
    for at in &missing {
        if known
            .insert(name(&reached[all[*at].clone()])?, *at)
            .is_some()
        {
            return None;
        }
    }
    let mut other = HashMap::new();
    for at in differ {
        let line = some[at].clone();
        other.insert(known.remove(&name(&kept[line.clone()])?)?, line);
    }
    let mut table = Vec::with_capacity(reached.len());
    for (at, range) in all.iter().enumerate() {
        match other.get(&at) {
            Some(line) => table.extend_from_slice(&kept[line.clone()]),
            None => table.extend_from_slice(&reached[range.clone()]),
        }
    }
    let held = missing.into_iter().filter(|at| !other.contains_key(at));
    Some((table, held.map(|at| at as u32).collect()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn found(reached: &str, kept: &str, names: Option<&[String]>) -> Option<(String, Vec<u32>)> {
        let (table, held) = rows(
            reached.as_bytes(),
            kept.as_bytes(),
            &["at".to_owned()],
            names,
        )?;
        Some((String::from_utf8(table).unwrap(), held))
    }

    fn row(row: u64, value: &str, at: u32) -> String {
        format!("{{\"v\":\"{value}\",\"at\":{at},\"{ROW}\":{row},\"{ORIGIN}\":\"a\"}}\n")
    }

    #[test]
    fn a_record_missing_from_the_run_with_keys_was_held_back() {
        let reached = [row(1, "x", 1), row(2, "x", 1), row(3, "y", 1)].concat();
        let kept = [row(3, "y", 2), row(1, "x", 2)].concat();
        assert_eq!(found(&reached, &kept, None), Some((reached, vec![1])));
    }

    #[test]
    fn a_record_with_other_values_takes_those_of_the_run_with_keys() {
        let reached = [row(1, "10", 1), row(2, "7", 1)].concat();
        let kept = row(1, "8", 1);
        let now = [row(1, "8", 1), row(2, "7", 1)].concat();
        assert_eq!(found(&reached, &kept, None), Some((now, vec![1])));
    }

    #[test]
    fn nothing_is_said_when_the_runs_do_not_fit() {
        let twice = [row(1, "x", 1), row(1, "x", 1)].concat();
        assert_eq!(found(&twice, &row(1, "x", 1), None), None);
        assert_eq!(found(&row(1, "x", 1), &row(2, "x", 1), None), None);
        assert_eq!(found("", &row(2, "x", 1), None), None);
    }
}
