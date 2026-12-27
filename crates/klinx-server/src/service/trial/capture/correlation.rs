//! Correlation groups: the records of one source that are written together or
//! not at all.
//!
//! The engine says which records failed and which it held back. Here they are
//! put together by the group they are in, which is told by the source, its
//! fields and their values. Equal values in two sources are two groups.
//!
//! A group is named by the values that its records were read with, as long as
//! that explains what the engine did. Where it does not, the engine went by
//! other values, and the ones that it lists with its errors are used.
use super::*;

/// The most sizes told one by one. Larger groups are told together.
const SIZES: usize = 24;
/// The most values listed for one cause.
const VALUES: usize = 5;

/// What a record at a stage has to do with correlation groups.
#[derive(Clone, Copy)]
struct Tie {
    /// `NONE` if its source has no key, or if it was made from records of
    /// several groups.
    group: u32,
    /// It leads to a place where it is held back, with nothing wrong with it.
    held: bool,
    /// The record that it started as failed somewhere.
    fell: bool,
}

const LOOSE: Tie = Tie {
    group: NONE,
    held: false,
    fell: false,
};

struct Group {
    /// Among the sources with a key.
    source: u32,
    /// Its first record at that source.
    first: u32,
    /// The values that the engine went by, if not those of that record.
    values: Option<Vec<String>>,
    /// A record without any value for the key, which has no group but itself.
    alone: bool,
    size: u64,
    failed: u64,
    held: u64,
    /// The failure that took the others along: the first in the order of the
    /// steps, then of the file.
    cause: Option<u32>,
}

impl Group {
    fn lost(&self) -> bool {
        self.failed + self.held > 0
    }
}

struct Keyed {
    level: usize,
    fields: Vec<String>,
}

/// What one kind of failure costs a source.
#[derive(Default)]
struct Cause {
    /// Those that it was the first to take.
    groups: u64,
    /// Every record that failed this way, also in a group already lost.
    failed: u64,
    held: u64,
    /// The values it was reported for: how many groups, and records with them.
    values: HashMap<String, (u64, u64)>,
}

pub(super) struct Correlation {
    keyed: Vec<Keyed>,
    groups: Vec<Group>,
    /// For every record at every stage.
    ties: Vec<Vec<Tie>>,
    /// The failure of each record of a source with a key that had one.
    failures: HashMap<(u32, u32), u32>,
    /// By source and by kind of failure.
    causes: BTreeMap<(u32, u32), Cause>,
}

#[derive(Clone, Copy, Default, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(in super::super) enum Order {
    /// Those with the most records held back first.
    #[default]
    Held,
    Failed,
    /// By the values of the key.
    Value,
}

/// Which correlation groups to list.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(in super::super) struct Wanted {
    #[serde(default)]
    source: Option<String>,
    /// Only those with a record at this stage, with the number of them there.
    #[serde(default)]
    stage: Option<String>,
    /// Only those of which a record failed.
    #[serde(default)]
    lost: bool,
    /// Only those lost for this kind of failure, as `errors` numbers them.
    #[serde(default)]
    cause: Option<u32>,
    /// Text in one of the values.
    #[serde(default)]
    find: String,
    #[serde(default)]
    sort: Order,
    offset: usize,
    limit: usize,
}

impl Correlation {
    /// Nothing if no source has a key, or if it is not clear which record a
    /// failure is about.
    pub(super) fn new(capture: &Capture, keys: &[Key]) -> Option<Self> {
        if keys.is_empty() || capture.together || capture.failure.is_some() {
            return None;
        }
        let mut found = Self {
            keyed: vec![],
            groups: vec![],
            ties: vec![],
            failures: HashMap::new(),
            causes: BTreeMap::new(),
        };
        let ahead = capture.ahead(|o| o.kind == "held", |_| true);
        let written = capture.ahead(|o| o.kind == "written", |_| false);
        let mut own: HashMap<usize, Vec<Tie>> = HashMap::new();
        for key in keys {
            let at = capture.find(&key.source)?;
            let level = &capture.levels[at];
            let rows = capture.by_row(at)?;
            let mut ties = vec![LOOSE; level.events.len()];
            for (index, stop) in capture.stops.iter().enumerate() {
                if stop.origin != key.source {
                    continue;
                }
                let Some(event) = rows.get(&stop.row) else {
                    continue;
                };
                let tie = &mut ties[*event as usize];
                if stop.own {
                    tie.fell = true;
                    let place = (at as u32, *event);
                    let first = found.failures.entry(place).or_insert(index as u32);
                    if capture.rank(index as u32) < capture.rank(*first) {
                        *first = index as u32;
                    }
                } else if stop.reason == CORRELATED {
                    tie.held = true;
                }
            }
            for (tie, ahead) in ties.iter_mut().zip(&ahead[at]) {
                tie.held = !tie.fell && (tie.held || *ahead);
            }
            let source = found.keyed.len() as u32;
            let mut groups = capture.grouped(source, level, &key.fields, &mut ties, None);
            // All of a group are written, or none.
            let mut mixed: HashSet<u32> = (ties.iter().zip(&written[at]))
                .filter(|(_, w)| **w)
                .map(|(t, _)| t.group)
                .collect();
            mixed.retain(|g| groups[*g as usize].lost());
            if !mixed.is_empty() || groups.iter().any(|g| g.held > 0 && g.failed == 0) {
                let told = capture.told(&key.source, &key.fields, &rows);
                groups = capture.grouped(source, level, &key.fields, &mut ties, Some(&told));
            }
            let before = found.groups.len() as u32;
            for (index, tie) in ties.iter_mut().enumerate() {
                if let Some(stop) = found.failures.get(&(at as u32, index as u32)) {
                    let cause = &mut groups[tie.group as usize].cause;
                    if cause.is_none_or(|c| capture.rank(*stop) < capture.rank(c)) {
                        *cause = Some(*stop);
                    }
                }
                tie.group += before;
            }
            found.groups.extend(groups);
            own.insert(at, ties);
            found.keyed.push(Keyed {
                level: at,
                fields: key.fields.clone(),
            });
        }
        found.borrow_causes(capture);
        for ((at, _), stop) in &found.failures {
            let source = found.keyed.iter().position(|k| k.level == *at as usize)?;
            let kind = capture.kind_of[*stop as usize];
            let cause = found.causes.entry((source as u32, kind)).or_default();
            cause.failed += 1;
        }
        for group in &found.groups {
            let Some(stop) = group.cause else { continue };
            let kind = capture.kind_of[stop as usize];
            let cause = found.causes.entry((group.source, kind)).or_default();
            cause.groups += 1;
            cause.held += group.held;
            let value = capture.stops[stop as usize].value.clone();
            let value = cause.values.entry(value).or_default();
            value.0 += 1;
            value.1 += group.held;
        }
        found.ties = capture.levels.iter().map(|_| vec![]).collect();
        for at in capture.order() {
            let level = &capture.levels[at];
            found.ties[at] = match own.remove(&at) {
                Some(ties) => ties,
                None => found.carried(level, &ahead[at]),
            };
        }
        Some(found)
    }

    /// A total has no source, so the engine can hold back one of a group for a
    /// failure in the group with the same values of another source.
    fn borrow_causes(&mut self, capture: &Capture) {
        let bare = |g: &Group| g.held > 0 && g.cause.is_none();
        if !self.groups.iter().any(bare) {
            return;
        }
        let known: HashMap<_, _> = (self.groups.iter())
            .filter_map(|g| Some((self.named(capture, g), g.cause?)))
            .collect();
        let causes: Vec<_> = (self.groups.iter().enumerate())
            .filter(|(_, g)| bare(g))
            .filter_map(|(at, g)| Some((at, *known.get(&self.named(capture, g))?)))
            .collect();
        for (at, cause) in causes {
            self.groups[at].cause = Some(cause);
        }
    }

    /// What the records of a stage have from those they were made of.
    fn carried(&self, level: &Level, ahead: &[bool]) -> Vec<Tie> {
        // A total has a group if all of its records are in that one.
        let mut made: HashMap<u32, u32> = HashMap::new();
        for ((stage, event), total) in &level.joined {
            let group = self.ties[*stage as usize][*event as usize].group;
            made.entry(*total)
                .and_modify(|g| *g = if *g == group { group } else { NONE })
                .or_insert(group);
        }
        (level.events.iter().enumerate())
            .map(|(index, event)| {
                let mut tie = match event.parent {
                    UNKNOWN => Tie {
                        group: made.get(&(index as u32)).copied().unwrap_or(NONE),
                        ..LOOSE
                    },
                    from => self.ties[from.stage as usize][from.event as usize],
                };
                tie.held = ahead[index] && !tie.fell;
                tie
            })
            .collect()
    }

    pub(super) fn weight(&self) -> usize {
        let ties: usize = self.ties.iter().map(Vec::len).sum();
        ties * size_of::<Tie>()
            + self.groups.len() * size_of::<Group>()
            + 2 * self.failures.len() * size_of::<[u32; 3]>()
    }

    /// Whether a record of a source was held back, and whether it failed.
    pub(super) fn fate(&self, at: usize, event: usize) -> (bool, bool) {
        let tie = self.ties[at].get(event).unwrap_or(&LOOSE);
        (tie.held, tie.fell)
    }

    /// Mark the records of a source that are in the group with these values.
    pub(super) fn mark(
        &self,
        capture: &Capture,
        at: usize,
        values: &[String],
        marks: &mut [bool],
    ) -> Option<()> {
        let source = self.keyed.iter().position(|k| k.level == at)?;
        let group = (self.groups.iter()).position(|g| {
            g.source as usize == source && !g.alone && self.named(capture, g) == *values
        });
        for (mark, tie) in marks.iter_mut().zip(&self.ties[at]) {
            *mark = Some(tie.group as usize) == group;
        }
        Some(())
    }

    /// Mark the records of a source that are lost for one kind of failure:
    /// those that failed that way and those held back for it.
    pub(super) fn mark_lost(
        &self,
        capture: &Capture,
        at: usize,
        kind: u32,
        marks: &mut [bool],
    ) -> Option<()> {
        self.keyed.iter().find(|k| k.level == at)?;
        for (index, (mark, tie)) in marks.iter_mut().zip(&self.ties[at]).enumerate() {
            let own = self.failures.get(&(at as u32, index as u32)).copied();
            let cause = || self.groups.get(tie.group as usize)?.cause;
            let stop = own.or_else(|| if tie.held { cause() } else { None });
            *mark = stop.is_some_and(|stop| capture.kind_of[stop as usize] == kind);
        }
        Some(())
    }

    fn named<'a>(&self, capture: &'a Capture, group: &'a Group) -> Vec<&'a str> {
        if let Some(values) = &group.values {
            return values.iter().map(String::as_str).collect();
        }
        let keyed = &self.keyed[group.source as usize];
        let event = &capture.levels[keyed.level].events[group.first as usize];
        capture.values(event, &keyed.fields)
    }

    /// The source and values of a group and what became of it, as shown on its records.
    fn tag(&self, capture: &Capture, group: &Group) -> Value {
        let keyed = &self.keyed[group.source as usize];
        let level = &capture.levels[keyed.level];
        let event = &level.events[group.first as usize];
        let cells: Vec<_> = match &group.values {
            Some(values) => values.iter().map(|v| json!(v)).collect(),
            None => (keyed.fields.iter())
                .map(|f| capture.cell(event, f).map_or(Value::Null, Cell::wire))
                .collect(),
        };
        json!({"source": level.stage.name, "values": cells, "size": group.size,
            "failed": group.failed, "held": group.held, "alone": group.alone,
            "cause": group.cause.map(|stop| capture.failure_of(stop))})
    }

    /// What to say of one record: its group, whether it is held back, and the
    /// failure of its own that it had, here or elsewhere.
    pub(super) fn describe(&self, capture: &Capture, at: usize, id: u32, record: &mut Value) {
        let tie = self.ties[at].get(id as usize).unwrap_or(&LOOSE);
        if let Some(group) = self.groups.get(tie.group as usize) {
            record["group"] = self.tag(capture, group);
        }
        record["held"] = json!(tie.held);
        if tie.fell
            && let Some(root) = capture.root_of(at, id)
            && let Some(stop) = self.failures.get(&root)
        {
            record["failed"] = capture.failure_of(*stop);
        }
    }

    /// The records of a stage that will be held back: for each outcome, among
    /// the chosen ones. For totals also how many such records they count that
    /// are not held back with them.
    pub(super) fn count(
        &self,
        level: &Level,
        at: usize,
        chosen: impl Fn(usize, usize) -> bool,
    ) -> (Vec<u64>, u64) {
        let mut held = vec![0; level.outcomes.len()];
        for (index, (event, tie)) in level.events.iter().zip(&self.ties[at]).enumerate() {
            held[event.outcome as usize] += u64::from(tie.held && chosen(at, index));
        }
        let counted = (level.joined.iter())
            .filter(|((stage, event), total)| {
                let (stage, event) = (*stage as usize, *event as usize);
                !self.ties[at][**total as usize].held
                    && self.elsewhere(stage, event)
                    && chosen(stage, event)
            })
            .count();
        (held, counted as u64)
    }

    /// Whether the record that this one started as is held back.
    fn elsewhere(&self, stage: usize, event: usize) -> bool {
        let tie = &self.ties[stage][event];
        tie.held || (self.groups.get(tie.group as usize)).is_some_and(|g| g.held > 0 && !tie.fell)
    }

    pub(super) fn summary(&self, capture: &Capture) -> Value {
        let sources: Vec<_> = (self.keyed.iter().enumerate())
            .map(|(source, keyed)| {
                let own = || (self.groups.iter()).filter(|g| g.source as usize == source);
                let lost = || own().filter(|g| g.lost());
                let mut sizes: BTreeMap<u64, (u64, u64)> = BTreeMap::new();
                for group in own() {
                    let of = sizes.entry(group.size).or_default();
                    of.0 += 1;
                    of.1 += u64::from(group.lost());
                }
                let largest = sizes.keys().next_back().copied().unwrap_or(0);
                let rest = sizes.split_off(&sizes.keys().nth(SIZES).copied().unwrap_or(u64::MAX));
                let mut sizes: Vec<_> = (sizes.iter())
                    .map(|(size, (groups, lost))| json!({"size": size, "groups": groups, "lost": lost}))
                    .collect();
                if let Some(first) = rest.keys().next() {
                    let sum = |of: fn(&(u64, u64)) -> u64| rest.values().map(of).sum::<u64>();
                    sizes.push(json!({"size": first, "more": true,
                        "groups": sum(|g| g.0), "lost": sum(|g| g.1)}));
                }
                json!({
                    "source": capture.levels[keyed.level].stage.name, "fields": keyed.fields,
                    "records": own().map(|g| g.size).sum::<u64>(), "groups": own().count(),
                    "alone": own().filter(|g| g.alone).count(), "lost": lost().count(),
                    "failed": lost().map(|g| g.failed).sum::<u64>(),
                    "held": lost().map(|g| g.held).sum::<u64>(),
                    "largest": largest, "sizes": sizes,
                })
            })
            .collect();
        let mut causes: Vec<_> = self.causes.iter().collect();
        causes.sort_by_key(|(_, c)| std::cmp::Reverse((c.held, c.groups)));
        let causes: Vec<_> = (causes.into_iter())
            .map(|((source, kind), cause)| {
                let mut values: Vec<_> = cause.values.iter().filter(|(v, _)| !v.is_empty()).collect();
                values.sort_by(|a, b| (b.1.1, b.1.0).cmp(&(a.1.1, a.1.0)).then(a.0.cmp(b.0)));
                let distinct = values.len();
                let values: Vec<_> = (values.into_iter().take(VALUES))
                    .map(|(value, (groups, held))| json!({"value": value, "groups": groups, "held": held}))
                    .collect();
                let mut value = json!(capture.kinds[*kind as usize]);
                value["id"] = json!(kind);
                let keyed = &self.keyed[*source as usize];
                value["source"] = json!(capture.levels[keyed.level].stage.name);
                value["groups"] = json!(cause.groups);
                value["failed"] = json!(cause.failed);
                value["held"] = json!(cause.held);
                value["distinct"] = json!(distinct);
                value["values"] = json!(values);
                value
            })
            .collect();
        json!({"sources": sources, "causes": causes})
    }

    pub(super) fn list(&self, capture: &Capture, wanted: &Wanted) -> Option<Value> {
        let source = match &wanted.source {
            Some(name) => Some(
                (self.keyed.iter()).position(|k| capture.levels[k.level].stage.name == *name)?
                    as u32,
            ),
            None => None,
        };
        let here = match &wanted.stage {
            Some(name) => {
                let mut here: HashMap<u32, u64> = HashMap::new();
                for tie in &self.ties[capture.find(name)?] {
                    *here.entry(tie.group).or_default() += 1;
                }
                Some(here)
            }
            None => None,
        };
        let find: Vec<_> = wanted
            .find
            .split_whitespace()
            .map(str::to_lowercase)
            .collect();
        let kind = |g: &Group| g.cause.map(|stop| capture.kind_of[stop as usize]);
        let mut all: Vec<_> = (0u32..)
            .zip(&self.groups)
            .filter(|(id, g)| {
                source.is_none_or(|s| g.source == s)
                    && here.as_ref().is_none_or(|here| here.contains_key(id))
                    && (!wanted.lost || g.lost())
                    && (wanted.cause.is_none() || kind(g) == wanted.cause)
                    && (find.is_empty() || {
                        let named = self.named(capture, g);
                        let holds = |part: &String| {
                            named
                                .iter()
                                .any(|v| v.to_lowercase().contains(part.as_str()))
                        };
                        find.iter().all(holds)
                    })
            })
            .collect();
        // A group that is the text looked for comes before others that hold it.
        // A value can hold spaces too.
        let whole = wanted.find.trim().to_lowercase();
        let exact = |g: &Group| {
            let named = self.named(capture, g);
            !find.is_empty()
                && ((named.iter()).all(|v| find.contains(&v.to_lowercase()))
                    || named.join(" ").to_lowercase() == whole)
        };
        match wanted.sort {
            Order::Held => all.sort_by_key(|(_, g)| std::cmp::Reverse((g.held, g.failed))),
            Order::Failed => all.sort_by_key(|(_, g)| std::cmp::Reverse((g.failed, g.held))),
            Order::Value => all.sort_by_cached_key(|(_, g)| ByValue(self.named(capture, g))),
        }
        all.sort_by_key(|(_, g)| !exact(g));
        let page: Vec<_> = (all.iter().skip(wanted.offset))
            .take(wanted.limit.min(PAGE))
            .collect();
        // Which other sources have a group with the same values.
        let mut same: HashMap<Vec<&str>, Vec<u32>> = HashMap::new();
        if self.keyed.len() > 1 {
            for (_, group) in page.iter().filter(|(_, g)| !g.alone) {
                same.entry(self.named(capture, group)).or_default();
            }
            for group in self.groups.iter().filter(|g| !g.alone) {
                if let Some(found) = same.get_mut(&self.named(capture, group)) {
                    found.push(group.source);
                }
            }
        }
        let rows: Vec<_> = (page.iter())
            .map(|(id, group)| {
                let mut row = self.tag(capture, group);
                let twins = same.get(&self.named(capture, group)).into_iter().flatten();
                let twins = twins.filter(|s| !group.alone && **s != group.source);
                let name = |s: &u32| {
                    let level = self.keyed[*s as usize].level;
                    capture.levels[level].stage.name.clone()
                };
                row["also_in"] = twins.map(name).collect();
                row["first"] = json!(group.first);
                if let Some(here) = &here {
                    row["here"] = json!(here[id]);
                }
                row
            })
            .collect();
        let sum = |of: fn(&Group) -> u64| all.iter().map(|(_, g)| of(g)).sum::<u64>();
        Some(
            json!({"total": all.len(), "failed": sum(|g| g.failed), "held": sum(|g| g.held), "rows": rows}),
        )
    }
}

/// The values of a key, in the order that a column of them is sorted in.
struct ByValue<'a>(Vec<&'a str>);

impl Ord for ByValue<'_> {
    fn cmp(&self, other: &Self) -> Ordering {
        // Numbers by their size, then text, then nothing.
        let kind = |text: &str| (text.is_empty(), !counts(text));
        (self.0.iter().zip(&other.0))
            .map(|(a, b)| {
                kind(a).cmp(&kind(b)).then_with(|| match kind(a) {
                    (false, false) => compare(a, b).unwrap_or(Ordering::Equal).then(a.cmp(b)),
                    _ => a.cmp(b),
                })
            })
            .find(|o| o.is_ne())
            .unwrap_or(self.0.len().cmp(&other.0.len()))
    }
}
impl PartialOrd for ByValue<'_> {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}
impl PartialEq for ByValue<'_> {
    fn eq(&self, other: &Self) -> bool {
        self.cmp(other).is_eq()
    }
}
impl Eq for ByValue<'_> {}

impl Capture {
    /// The text of these fields. A record without one has a blank there, which
    /// the engine groups the same way.
    fn values(&self, event: &Event, fields: &[String]) -> Vec<&str> {
        let text = |f: &String| self.cell(event, f).map_or("", Cell::text);
        fields.iter().map(text).collect()
    }

    /// Put the records of a source into groups, by the values they were read
    /// with or by those that were `told` for them.
    fn grouped(
        &self,
        source: u32,
        level: &Level,
        fields: &[String],
        ties: &mut [Tie],
        told: Option<&HashMap<u32, Vec<String>>>,
    ) -> Vec<Group> {
        let mut groups: Vec<Group> = vec![];
        let mut known: HashMap<Vec<&str>, u32> = HashMap::new();
        for (index, (event, tie)) in level.events.iter().zip(ties).enumerate() {
            let other = told.and_then(|t| t.get(&(index as u32)));
            let values = match other {
                Some(values) => values.iter().map(String::as_str).collect(),
                None => self.values(event, fields),
            };
            let next = groups.len() as u32;
            let alone = values.iter().all(|v| v.is_empty());
            tie.group = if alone {
                next
            } else {
                *known.entry(values).or_insert(next)
            };
            if tie.group == next {
                groups.push(Group {
                    source,
                    first: index as u32,
                    values: other.cloned(),
                    alone,
                    size: 0,
                    failed: 0,
                    held: 0,
                    cause: None,
                });
            }
            let group = &mut groups[tie.group as usize];
            group.size += 1;
            group.failed += u64::from(tie.fell);
            group.held += u64::from(tie.held);
        }
        groups
    }

    /// The values that the engine lists for the rejected records of a source as
    /// those of their group, where it lists any.
    fn told(
        &self,
        source: &str,
        fields: &[String],
        rows: &HashMap<u64, u32>,
    ) -> HashMap<u32, Vec<String>> {
        let columns: Option<Vec<_>> = (fields.iter())
            .map(|f| (self.errors.columns.iter()).find(|c| c.name.strip_prefix("$ck.") == Some(f)))
            .collect();
        let Some(columns) = columns else {
            return HashMap::new();
        };
        let text = |cell: u32| self.cells.get(cell as usize).map_or("", Cell::text);
        (self.stops.iter().enumerate())
            .filter(|(_, stop)| stop.origin == source)
            .filter_map(|(index, stop)| {
                let values: Vec<_> = columns.iter().map(|c| text(c.values[index])).collect();
                let event = *rows.get(&stop.row)?;
                let own = self.values(
                    &self.levels[self.find(source)?].events[event as usize],
                    fields,
                );
                // It can write a number in another way.
                let same =
                    |(a, b): (&&str, &&str)| a == b || compare(a, b) == Some(Ordering::Equal);
                let differs = !values.iter().zip(&own).all(same);
                (differs && values.iter().any(|v| !v.is_empty()))
                    .then(|| (event, values.into_iter().map(str::to_owned).collect()))
            })
            .collect()
    }

    /// The record of each row of a source. Nothing if a row stands for several.
    pub(super) fn by_row(&self, at: usize) -> Option<HashMap<u64, u32>> {
        let mut rows = HashMap::new();
        for (index, event) in self.levels[at].events.iter().enumerate() {
            let row = self.number(self.tables[event.table as usize].row[event.row as usize])?;
            if rows.insert(row, index as u32).is_some() {
                return None;
            }
        }
        Some(rows)
    }

    /// Where a failure stands among others: by step, then by record.
    fn rank(&self, stop: u32) -> (usize, u64, u32) {
        let found = &self.stops[stop as usize];
        let step = found.stage.as_ref().and_then(|name| self.find(name));
        let place = step.and_then(|at| self.place.get(at)).copied();
        (place.unwrap_or(usize::MAX), found.row, stop)
    }

    fn failure_of(&self, stop: u32) -> Value {
        let found = &self.stops[stop as usize];
        json!({"kind": self.kind_of[stop as usize], "stage": found.stage, "inside": found.inside,
            "reason": found.reason, "field": found.field, "value": found.value,
            "row": found.row, "origin": found.origin})
    }

    /// The stage and event that a record started as.
    fn root_of(&self, at: usize, id: u32) -> Option<(u32, u32)> {
        let (mut at, mut id) = (at as u32, id);
        loop {
            match self.levels[at as usize].events.get(id as usize)?.parent {
                UNKNOWN => return Some((at, id)),
                from => (at, id) = (from.stage, from.event),
            }
        }
    }

    /// Which records lead to an outcome of this kind, themselves or in a total
    /// that they are followed `through`.
    fn ahead(
        &self,
        ends: impl Fn(&Outcome) -> bool,
        through: impl Fn(&Stage) -> bool,
    ) -> Vec<Vec<bool>> {
        let mut ahead: Vec<Vec<bool>> =
            (self.levels.iter().map(|l| vec![false; l.events.len()])).collect();
        for at in self.order().into_iter().rev() {
            let level = &self.levels[at];
            for (index, event) in level.events.iter().enumerate() {
                ahead[at][index] |= ends(&level.outcomes[event.outcome as usize]);
                if ahead[at][index] && event.parent != UNKNOWN {
                    ahead[event.parent.stage as usize][event.parent.event as usize] = true;
                }
            }
            if through(&level.stage) {
                for ((stage, event), total) in &level.joined {
                    if ahead[at][*total as usize] {
                        ahead[*stage as usize][*event as usize] = true;
                    }
                }
            }
        }
        ahead
    }

    /// How many records of a source would be held back if each of these lists
    /// of fields were its correlation key. The same records fail whatever the
    /// key is, so this needs no other run.
    pub(in super::super) fn keyed(&self, stage: &str, by: &[Vec<String>]) -> Option<Value> {
        let at = self.find(stage)?;
        let level = &self.levels[at];
        if level.stage.kind != Kind::Source {
            return None;
        }
        // Which records fail is not known in full.
        let rows = self
            .by_row(at)
            .filter(|_| self.failure.is_none() && !self.together);
        let Some(rows) = rows else {
            return Some(json!(vec![Value::Null; by.len()]));
        };
        let mut fell = vec![false; level.events.len()];
        for stop in self.stops.iter().filter(|s| s.own && s.origin == stage) {
            if let Some(event) = rows.get(&stop.row) {
                fell[*event as usize] = true;
            }
        }
        let answer = |fields: &Vec<String>| {
            if fields.is_empty() || fields.iter().any(|f| !level.fields.contains(f)) {
                return Value::Null;
            }
            // A total of whole groups is held back with them. Another still
            // counts their records, and is written.
            let whole = |s: &Stage| fields.iter().all(|f| s.group_by.contains(f));
            let written = |o: &Outcome| matches!(o.kind, "written" | "held");
            let ahead = &self.ahead(written, whole)[at];
            let mut groups: HashMap<Vec<&str>, (u64, u64)> = HashMap::new();
            let (mut alone, mut failed) = (0, 0);
            for (index, event) in level.events.iter().enumerate() {
                let values = self.values(event, fields);
                failed += u64::from(fell[index]);
                if values.iter().all(|v| v.is_empty()) {
                    alone += 1;
                    continue;
                }
                let group = groups.entry(values).or_default();
                group.0 += u64::from(fell[index]);
                group.1 += u64::from(!fell[index] && ahead[index]);
            }
            let lost = groups.values().filter(|g| g.0 > 0);
            json!({"groups": groups.len() + alone, "alone": alone, "failed": failed,
                "lost": lost.clone().count(), "held": lost.map(|g| g.1).sum::<u64>()})
        };
        Some(json!(by.iter().map(answer).collect::<Vec<_>>()))
    }

    pub(in super::super) fn correlated(&self, wanted: &Wanted) -> Option<Value> {
        self.correlation.as_ref()?.list(self, wanted)
    }
}
