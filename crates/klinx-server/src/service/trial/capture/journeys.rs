//! Records that went the same way through a pipeline, as one journey.
use super::*;
use std::fmt::Write;
use std::sync::Arc;

/// Beyond this many ways, listing them says no more than the records do.
const WAYS: usize = 4096;
/// The most steps to keep while ways are put together, over all of them. The
/// rest of a way is kept from every stage on it, so long ways need more.
const STEPS: usize = 4 << 20;
/// The most journeys in one answer.
const LISTED: usize = 60;
/// Stands for an outcome when a record is only known to have arrived: it
/// joined a group, or the stage does not say what became of each record.
const ARRIVED: u32 = u32::MAX;

/// The stages a record came to, each with what happened there.
type Way = Arc<[(u32, u32)]>;

struct Journey {
    /// The same in every run in which records go this way.
    key: String,
    start: u32,
    count: u64,
    way: Way,
}

#[derive(Default)]
pub(super) struct Journeys {
    /// The largest first.
    all: Vec<Journey>,
    /// For a stage where records start, the journey of each.
    of: HashMap<u32, Vec<u32>>,
}

/// Every different way, stored once.
struct Ways {
    all: Vec<Way>,
    seen: HashMap<Way, u32>,
    joined: HashMap<(u32, u32), u32>,
    steps: usize,
}

impl Ways {
    fn keep(&mut self, way: Vec<(u32, u32)>) -> Option<u32> {
        if let Some(id) = self.seen.get(&way[..]) {
            return Some(*id);
        }
        self.steps += way.len();
        if self.steps > STEPS {
            return None;
        }
        let way: Way = way.into();
        let id = self.all.len() as u32;
        self.all.push(way.clone());
        self.seen.insert(way, id);
        Some(id)
    }

    /// A record can be sent several ways at once. This is all of them.
    fn join(&mut self, a: u32, b: u32) -> Option<u32> {
        if a == b || b == 0 {
            return Some(a);
        }
        if a == 0 {
            return Some(b);
        }
        let pair = (a.min(b), a.max(b));
        if let Some(id) = self.joined.get(&pair) {
            return Some(*id);
        }
        let mut way = self.all[a as usize].to_vec();
        way.extend(self.all[b as usize].iter());
        way.sort_unstable();
        way.dedup();
        let id = self.keep(way)?;
        self.joined.insert(pair, id);
        Some(id)
    }
}

impl Journeys {
    /// Absent if the run failed, because its records stopped part way, or if
    /// there are too many different ways.
    pub(super) fn new(capture: &Capture) -> Option<Self> {
        if capture.failure.is_some() || capture.together {
            return None;
        }
        let levels = &capture.levels;
        let order = capture.order();
        let supply = supply(capture, &order);
        let mut ways = Ways {
            all: vec![Arc::new([])],
            seen: HashMap::from([(Arc::from([]), 0)]),
            joined: HashMap::new(),
            steps: 0,
        };
        // What became of each record after the stage it is at.
        let mut after: Vec<Vec<u32>> = levels.iter().map(|l| vec![0; l.events.len()]).collect();
        let mut starts: BTreeMap<u32, Vec<u32>> = BTreeMap::new();
        for at in order.iter().rev().copied() {
            let level = &levels[at];
            let grouping = level.stage.makes_new();
            let mut own = HashMap::new();
            let mut began = vec![NONE; level.events.len()];
            for (index, event) in level.events.iter().enumerate() {
                let rest = after[at][index];
                let way = match own.get(&(event.outcome, rest)) {
                    Some(way) => *way,
                    None => {
                        let here = ways.keep(vec![(at as u32, event.outcome)])?;
                        let way = ways.join(here, rest)?;
                        own.insert((event.outcome, rest), way);
                        way
                    }
                };
                let from = event.parent;
                if from != UNKNOWN && (level.traced || grouping) {
                    let before = &mut after[from.stage as usize][from.event as usize];
                    *before = ways.join(*before, way)?;
                } else if !supply[at] {
                    began[index] = way;
                }
            }
            if began.iter().any(|way| *way != NONE) {
                starts.insert(at as u32, began);
            }
            if !grouping && level.traced && level.seen {
                continue;
            }
            let arrived = ways.keep(vec![(at as u32, ARRIVED)])?;
            let ended: HashSet<_> = (level.events.iter())
                .map(|e| (e.parent.stage, e.parent.event))
                .collect();
            for input in level.stage.inputs.iter().filter(|i| !i.lookup) {
                let Some(from) = capture.find(&input.stage) else {
                    continue;
                };
                for event in levels[from].passed(input) {
                    if (level.traced || grouping) && ended.contains(&(from as u32, event)) {
                        continue;
                    }
                    let before = &mut after[from][event as usize];
                    *before = ways.join(*before, arrived)?;
                }
            }
        }
        let found = Self::collect(capture, ways, starts);
        (found.all.len() <= WAYS).then_some(found)
    }

    fn collect(capture: &Capture, ways: Ways, starts: BTreeMap<u32, Vec<u32>>) -> Self {
        let mut all = vec![];
        let mut known = HashMap::new();
        let mut of = HashMap::new();
        for (start, began) in starts {
            let began: Vec<_> = began
                .into_iter()
                .map(|way| {
                    if way == NONE {
                        return NONE;
                    }
                    let at = *known.entry((start, way)).or_insert_with(|| {
                        let way = ways.all[way as usize].clone();
                        all.push(Journey {
                            key: capture.key(start, &way),
                            start,
                            count: 0,
                            way,
                        });
                        all.len() as u32 - 1
                    });
                    all[at as usize].count += 1;
                    at
                })
                .collect();
            of.insert(start, began);
        }
        let mut order: Vec<_> = (0..all.len() as u32).collect();
        order.sort_by_key(|i| {
            let journey = &all[*i as usize];
            (std::cmp::Reverse(journey.count), *i)
        });
        let mut place = vec![0; all.len()];
        for (new, old) in order.iter().enumerate() {
            place[*old as usize] = new as u32;
        }
        for began in of.values_mut() {
            for journey in began.iter_mut().filter(|j| **j != NONE) {
                *journey = place[*journey as usize];
            }
        }
        let mut sorted: Vec<_> = all.into_iter().map(Some).collect();
        Self {
            all: (order.iter())
                .filter_map(|i| sorted[*i as usize].take())
                .collect(),
            of,
        }
    }

    pub(super) fn weight(&self) -> usize {
        let of: usize = self.of.values().map(|v| v.len() * size_of::<u32>()).sum();
        let ways: usize = self.all.iter().map(|j| size_of_val(&j.way[..])).sum();
        of + ways + self.all.len() * size_of::<Journey>()
    }

    /// Mark the records at a stage that start this journey.
    pub(super) fn mark(&self, at: usize, key: &str, marks: &mut [bool]) -> Option<()> {
        let start = at as u32;
        let journey = (self.all.iter()).position(|j| j.start == start && j.key == key)? as u32;
        for (mark, of) in marks.iter_mut().zip(self.of.get(&start)?) {
            *mark = *of == journey;
        }
        Some(())
    }

    /// Those with a problem and the largest ones, and what all of them add up
    /// to. `marks` are the records that fit the conditions, if there are any.
    pub(super) fn answer(&self, capture: &Capture, marks: Option<&Marks>, lost: &[bool]) -> Value {
        let mut shown = vec![0u64; self.all.len()];
        for (start, of) in &self.of {
            for (index, journey) in of.iter().enumerate().filter(|(_, j)| **j != NONE) {
                let fits = marks.is_none_or(|m| m[*start as usize][index]);
                shown[*journey as usize] += u64::from(fits);
            }
        }
        let outcome = |(at, outcome): &(u32, u32)| -> Option<&Outcome> {
            (capture.levels[*at as usize].outcomes).get(*outcome as usize)
        };
        let has = |journey: &Journey, kind| {
            (journey.way.iter()).any(|step| outcome(step).is_some_and(|o| o.kind == kind))
        };
        let troubled = |journey: &Journey| {
            ["stopped", "unmatched", "held"]
                .into_iter()
                .any(|kind| has(journey, kind))
        };
        let unsure = capture.unsure();
        // Whether nothing can have gone wrong that the way does not tell.
        let sure = |journey: &Journey| {
            (journey.way.iter()).all(|(at, outcome)| *outcome != ARRIVED && !unsure[*at as usize])
        };
        // Half of the room is for problems, so neither can crowd out the other.
        let (bad, good): (Vec<_>, Vec<_>) =
            (0..self.all.len()).partition(|i| troubled(&self.all[*i]));
        let bad_room = bad.len().min(LISTED - good.len().min(LISTED / 2));
        let mut chosen = bad[..bad_room].to_vec();
        chosen.extend(good.iter().take(LISTED - bad_room));
        chosen.sort_unstable();
        let list: Vec<_> = chosen
            .iter()
            .map(|i| {
                let journey = &self.all[*i];
                let way: Vec<_> = (journey.way.iter())
                    .map(|step| {
                        let stage = &capture.levels[step.0 as usize].stage.name;
                        json!([stage, outcome(step).map(|o| &o.key)])
                    })
                    .collect();
                let start = journey.start as usize;
                json!({
                    "key": journey.key, "start": capture.levels[start].stage.name,
                    "count": journey.count, "trouble": troubled(journey), "sure": sure(journey), "way": way,
                    "shown": (!lost[start]).then_some(shown[*i]),
                })
            })
            .collect();
        let read = (self.all.iter())
            .filter(|j| capture.levels[j.start as usize].stage.kind == Kind::Source)
            .count();
        json!({"all": self.all.len(), "read": read, "list": list})
    }
}

/// What became of the records of the sources, followed through groups too.
#[derive(Clone, Copy, Default, Serialize)]
pub(super) struct Ends {
    records: u64,
    /// Reached an output, themselves or in a group.
    through: u64,
    /// Of those, the ones that found no match on their way.
    unmatched: u64,
    /// Did not, as far as is known, but they cannot be followed to the end.
    lost: u64,
    /// Held back with nothing wrong with them, because another record of their
    /// correlation group failed.
    #[serde(skip_serializing_if = "is_none")]
    held: u64,
    /// Some record or group anywhere failed.
    stopped: bool,
    /// No record anywhere was rejected or found no match, and that is certain.
    clean: bool,
}

fn is_none(count: &u64) -> bool {
    *count == 0
}

const WRITTEN: u8 = 1;
const UNMATCHED: u8 = 2;
const LOST: u8 = 4;

impl Ends {
    pub(super) fn new(capture: &Capture) -> Self {
        let levels = &capture.levels;
        let order = capture.order();
        let supply = supply(capture, &order);
        // What is ahead of each record, from the last stage to the first.
        let mut ahead: Vec<Vec<u8>> = levels.iter().map(|l| vec![0; l.events.len()]).collect();
        for at in order.iter().rev().copied() {
            let level = &levels[at];
            let grouping = level.stage.makes_new();
            let known = level.traced && level.seen;
            let mut told = HashSet::new();
            for (index, event) in level.events.iter().enumerate() {
                let outcome = level.outcomes.get(event.outcome as usize);
                ahead[at][index] |= match outcome.map(|o| o.kind) {
                    Some("written") if level.seen => WRITTEN,
                    Some("written") => LOST,
                    Some("unmatched") => UNMATCHED,
                    _ => 0,
                };
                let from = event.parent;
                if from != UNKNOWN {
                    ahead[from.stage as usize][from.event as usize] |= ahead[at][index];
                    told.insert((from.stage, from.event));
                }
            }
            for ((stage, event), group) in &level.joined {
                ahead[*stage as usize][*event as usize] |= ahead[at][*group as usize];
                told.insert((*stage, *event));
            }
            if known && !grouping {
                continue;
            }
            for input in level.stage.inputs.iter().filter(|i| !i.lookup) {
                let Some(from) = capture.find(&input.stage) else {
                    continue;
                };
                for event in levels[from].passed(input) {
                    if !told.contains(&(from as u32, event)) {
                        ahead[from][event as usize] |= LOST;
                    }
                }
            }
        }
        let mut ends = Self {
            stopped: capture.stops.iter().any(|s| s.reason != CORRELATED),
            clean: capture.stops.is_empty()
                && levels.iter().all(|l| l.seen && !l.unsaid())
                && (levels.iter()).all(|l| {
                    (l.events.iter()).all(|e| l.outcomes[e.outcome as usize].kind != "unmatched")
                }),
            ..Self::default()
        };
        for (at, level) in levels.iter().enumerate() {
            if level.stage.kind != Kind::Source || supply[at] {
                continue;
            }
            for (index, ahead) in ahead[at].iter().enumerate() {
                ends.records += 1;
                // Totals can still count one that is held back. One that failed
                // is taken out of them again.
                match capture.correlation.as_ref().map(|c| c.fate(at, index)) {
                    Some((true, _)) => {
                        ends.held += 1;
                        continue;
                    }
                    Some((_, true)) => continue,
                    _ => {}
                }
                if ahead & WRITTEN != 0 {
                    ends.through += 1;
                    ends.unmatched += u64::from(ahead & UNMATCHED != 0);
                } else if ahead & LOST != 0 {
                    ends.lost += 1;
                }
            }
        }
        ends
    }
}

/// The stages whose records reach others only by being looked up.
pub(super) fn supply(capture: &Capture, order: &[usize]) -> Vec<bool> {
    let mut supply = vec![false; capture.levels.len()];
    for at in order.iter().rev().copied() {
        let name = &capture.levels[at].stage.name;
        let mut readers = capture
            .levels
            .iter()
            .enumerate()
            .flat_map(|(to, level)| level.stage.inputs.iter().map(move |i| (to, i)))
            .filter(|(_, input)| input.stage == *name)
            .peekable();
        supply[at] =
            readers.peek().is_some() && readers.all(|(to, input)| input.lookup || supply[to]);
    }
    supply
}

impl Capture {
    /// The stages where something can have gone wrong that no record there
    /// tells, because it cannot be said which one it was.
    fn unsure(&self) -> Vec<bool> {
        let unplaced = |name: &str| {
            (self.stops.iter().enumerate()).any(|(i, stop)| {
                let here =
                    stop.reason != CORRELATED && stop.stage.as_deref().is_none_or(|s| s == name);
                here && !self.spots.contains_key(&(i as u32))
            })
        };
        (self.levels.iter())
            .map(|level| {
                let started = level.stage.kind == Kind::Source || level.stage.makes_new();
                let orphan = (level.events.iter()).any(|e| {
                    e.parent == UNKNOWN
                        && matches!(
                            level.outcomes[e.outcome as usize].kind,
                            "stopped" | "unmatched"
                        )
                });
                !level.seen || level.unsaid() || !started && orphan || unplaced(&level.stage.name)
            })
            .collect()
    }

    fn key(&self, start: u32, way: &[(u32, u32)]) -> String {
        let mut said = self.levels[start as usize].stage.name.clone();
        for (at, outcome) in way {
            let level = &self.levels[*at as usize];
            let outcome = level.outcomes.get(*outcome as usize);
            let outcome = outcome.map_or("", |o| o.key.as_str());
            // Names can hold any character, so their length tells them apart.
            let name = &level.stage.name;
            let _ = write!(said, "\n{} {name} {outcome}", name.len());
        }
        blake3::hash(said.as_bytes()).to_hex()[..24].to_owned()
    }
}
