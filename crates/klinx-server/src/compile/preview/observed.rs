//! Browser projection of one successful, baseline-verified target replay.
//! Never derive correspondence from a row offset, a field value or a branch.
#[path = "routes.rs"]
pub(super) mod routes;

use super::comparison::Problem;
use clinker_exec::preview::{AuthoredNodeAddress, End, Page};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};

#[derive(Serialize)]
pub struct Review {
    version: u16,
    calls: Vec<String>,
    stage: String,
    output: Option<String>,
    baseline: Observations,
    edited: Observations,
    pairs: Vec<Pair>,
    #[serde(skip_serializing_if = "Option::is_none")]
    baseline_failures: Option<Failures>,
    #[serde(skip_serializing_if = "Option::is_none")]
    edited_failures: Option<Failures>,
}

#[derive(Serialize)]
pub(super) struct Observations {
    terminal: usize,
    display_bytes: usize,
    coverage: &'static str,
    restricted: bool,
    events: Vec<Event>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Lookup {
    source: String,
    input: String,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Event {
    #[serde(skip_deserializing, skip_serializing_if = "Option::is_none")]
    other_output: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    lookup: Option<Lookup>,
    version: u16,
    terminal: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    source: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    input: Option<String>,
    outcome: Outcome,
    #[serde(skip_serializing_if = "Option::is_none")]
    reason: Option<Reason>,
    #[serde(skip_serializing_if = "Option::is_none")]
    cells: Option<Vec<Cell>>,
}

#[derive(Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
enum Reason {
    Filtered,
    Evaluation,
    TypeMismatch,
    DivisionByZero,
    ConversionFailed,
    IntegerOverflow,
    IndexOutOfBounds,
    ExpansionLimit,
}

#[derive(Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
enum Outcome {
    Row,
    Dropped,
    Rejected,
}

#[derive(Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "status", rename_all = "snake_case", deny_unknown_fields)]
enum Cell {
    Redacted {
        name: String,
    },
    Omitted {
        name: String,
    },
    Missing {
        name: String,
    },
    Value {
        name: String,
        kind: String,
        value: Scalar,
    },
}

#[derive(Serialize, Deserialize, PartialEq, Eq)]
#[serde(untagged)]
enum Scalar {
    Null,
    Bool(bool),
    Text(String),
}

impl Cell {
    fn name(&self) -> &str {
        match self {
            Self::Redacted { name }
            | Self::Omitted { name }
            | Self::Missing { name }
            | Self::Value { name, .. } => name,
        }
    }

    fn visible(&self) -> bool {
        matches!(self, Self::Value { .. } | Self::Missing { .. })
    }

    fn valid(&self) -> bool {
        match self {
            Self::Value { kind, value, .. } => match value {
                Scalar::Null => kind == "null",
                Scalar::Bool(_) => kind == "bool",
                Scalar::Text(_) => matches!(
                    kind.as_str(),
                    "string" | "int" | "decimal" | "float" | "date" | "datetime"
                ),
            },
            _ => true,
        }
    }
}

// A route evaluation failure is stage evidence. Do not give it a branch
// identity or deserialize a record, even when field grants are available.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct RouteFailure {
    version: u16,
    outcome: Outcome,
    reason: Reason,
    input: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    source: Option<String>,
}

pub(super) fn attach_failures(
    result: &mut serde_json::Value,
    page: Page<'_>,
    sources: &[&str],
) -> Result<(), Problem> {
    if let Some(failures) = decode_failures(page, sources)? {
        result["route_failures"] = serde_json::json!(failures);
    }
    Ok(())
}

#[derive(Serialize)]
pub(super) struct Failures {
    events: Vec<RouteFailure>,
    incomplete: bool,
}

pub(super) fn decode_failures(
    page: Page<'_>,
    sources: &[&str],
) -> Result<Option<Failures>, Problem> {
    let mut failures = Vec::new();
    for line in std::str::from_utf8(page.json)
        .map_err(|_| Problem::Failed)?
        .lines()
    {
        let item: RouteFailure = serde_json::from_str(line).map_err(|_| Problem::Failed)?;
        if !page.restricted
            || failures.len() >= 100
            || item.version != super::HOST.display
            || item.outcome != Outcome::Rejected
            || item.reason == Reason::Filtered
            || item.input.starts_with('0')
            || !item.input.bytes().all(|b| b.is_ascii_digit())
            || item.input.parse::<u64>().is_err()
            || match item.source.as_deref() {
                Some(source) => !sources.contains(&source),
                None => !sources.is_empty(),
            }
        {
            return Err(Problem::Failed);
        }
        failures.push(item);
    }
    if failures.len() as u64 != page.events {
        return Err(Problem::Failed);
    }
    let incomplete = page.end != End::Complete;
    Ok((incomplete || !failures.is_empty()).then_some(Failures {
        events: failures,
        incomplete,
    }))
}

impl Observations {
    pub(super) fn decode(
        page: Page<'_>,
        terminal: usize,
        fields: &[&str],
    ) -> Result<Self, Problem> {
        let mut events = Vec::new();
        for line in std::str::from_utf8(page.json)
            .map_err(|_| Problem::Failed)?
            .lines()
        {
            let event: Event = serde_json::from_str(line).map_err(|_| Problem::Failed)?;
            if event.version != super::HOST.display
                || event.terminal != terminal
                || (event.outcome == Outcome::Row) != event.cells.is_some()
                || (event.outcome == Outcome::Rejected && !page.restricted)
                || event.reason.as_ref().is_some_and(|reason| match reason {
                    Reason::Filtered => event.outcome != Outcome::Dropped,
                    _ => event.outcome != Outcome::Rejected,
                })
                || event.lookup.as_ref().is_some_and(|parent| {
                    event.source.is_none()
                        || event.input.is_none()
                        || event.outcome != Outcome::Row
                        || parent.source.is_empty()
                        || parent.input.starts_with('0')
                        || !parent.input.bytes().all(|b| b.is_ascii_digit())
                        || parent.input.parse::<u64>().is_err()
                })
                || event.input.as_ref().is_some_and(|id| {
                    id.starts_with('0')
                        || !id.bytes().all(|b| b.is_ascii_digit())
                        || id.parse::<u64>().is_err()
                })
            {
                return Err(Problem::Failed);
            }
            let mut names = HashSet::new();
            for cell in event.cells.iter().flatten() {
                if !cell.valid()
                    || !names.insert(cell.name())
                    || (cell.visible() && !fields.contains(&cell.name()))
                    || (!cell.visible() && !page.restricted)
                {
                    return Err(Problem::Failed);
                }
            }
            events.push(event);
        }
        if events.len() as u64 != page.events {
            return Err(Problem::Failed);
        }
        Ok(Self {
            terminal,
            // Only the granted projection is public. Storage reports include
            // hidden terminals and must never be used to fill this counter.
            display_bytes: page.json.len(),
            coverage: match page.end {
                End::Complete => "complete",
                End::RowLimit => "row_limit",
                End::ByteLimit => "byte_limit",
            },
            restricted: page.restricted,
            events,
        })
    }

    fn unique_inputs(&self) -> HashMap<(Option<&str>, &str), Option<usize>> {
        let mut inputs = HashMap::new();
        for (index, event) in self.events.iter().enumerate() {
            if let Some(input) = event.input.as_deref() {
                inputs
                    .entry((event.source.as_deref(), input))
                    .and_modify(|prior| *prior = None)
                    .or_insert(Some(index));
            }
        }
        inputs
    }
}

#[derive(Serialize)]
struct Pair {
    baseline: usize,
    edited: usize,
    changed_fields: Vec<String>,
}

fn match_inputs(before: &Observations, after: &Observations) -> Vec<Pair> {
    // A hidden suffix could contain another output for the same input.
    if before.coverage != "complete" || after.coverage != "complete" {
        return vec![];
    }
    let left = before.unique_inputs();
    let right = after.unique_inputs();
    let mut pairs = Vec::new();
    for (baseline, old) in before.events.iter().enumerate() {
        let Some(input) = old.input.as_deref() else {
            continue;
        };
        let key = (old.source.as_deref(), input);
        let (Some(Some(_)), Some(&Some(edited))) = (left.get(&key), right.get(&key)) else {
            continue;
        };
        let new = &after.events[edited];
        let visible: HashMap<_, _> = old
            .cells
            .iter()
            .flatten()
            .filter(|cell| cell.visible())
            .map(|cell| (cell.name(), cell))
            .collect();
        let changed_fields = new
            .cells
            .iter()
            .flatten()
            .filter(|cell| {
                cell.visible() && visible.get(cell.name()).is_some_and(|prior| prior != cell)
            })
            .map(|cell| cell.name().to_owned())
            .collect();
        pairs.push(Pair {
            baseline,
            edited,
            changed_fields,
        });
    }
    pairs
}

impl Review {
    /// A successful descendant may have a rejected sibling with the same
    /// driver. A display prefix cannot rule that out for any driver.
    pub(super) fn with_failures(
        mut self,
        before: Option<Failures>,
        after: Option<Failures>,
    ) -> Self {
        let ambiguous = |row: &Event| {
            [before.as_ref(), after.as_ref()]
                .into_iter()
                .flatten()
                .any(|page| {
                    page.incomplete
                        || page
                            .events
                            .iter()
                            .any(|e| e.source == row.source && Some(&e.input) == row.input.as_ref())
                })
        };
        self.pairs
            .retain(|pair| !ambiguous(&self.baseline.events[pair.baseline]));
        for event in self
            .baseline
            .events
            .iter_mut()
            .chain(&mut self.edited.events)
        {
            if ambiguous(event) {
                event.other_output = None;
            }
        }
        self.baseline_failures = before;
        self.edited_failures = after;
        self
    }

    pub(super) fn verified(
        address: &AuthoredNodeAddress,
        output: Option<&str>,
        fields: &[&str],
        before: (Page<'_>, usize),
        after: (Page<'_>, usize),
    ) -> Result<Self, Problem> {
        let baseline = Observations::decode(before.0, before.1, fields)?;
        let edited = Observations::decode(after.0, after.1, fields)?;
        let pairs = match_inputs(&baseline, &edited);
        Ok(Self {
            version: 1,
            calls: address.call_path().to_vec(),
            stage: address.node_name().to_owned(),
            output: output.map(str::to_owned),
            baseline,
            edited,
            pairs,
            baseline_failures: None,
            edited_failures: None,
        })
    }
}

#[cfg(test)]
fn sample(lines: &[serde_json::Value], end: End) -> Result<Observations, Problem> {
    let json: String = lines.iter().map(|line| format!("{line}\n")).collect();
    Observations::decode(
        Page {
            json: json.as_bytes(),
            events: lines.len() as u64,
            restricted: true,
            end,
        },
        0,
        &["a", "b", "c", "d", "e"],
    )
}

#[test]
fn partial_and_ambiguous_inputs_stay_independent() {
    use serde_json::json;
    let first = json!({"version":1,"terminal":0,"outcome":"row","input":"1","cells":[]});
    let other = json!({"version":1,"terminal":0,"outcome":"dropped","input":"2"});
    let rejected = json!({"version":1,"terminal":0,"outcome":"rejected","input":"1"});
    let before = sample(&[first.clone(), other.clone()], End::Complete).unwrap();
    let after = sample(&[other.clone(), rejected.clone()], End::Complete).unwrap();
    let links = match_inputs(&before, &after);
    assert_eq!(links.len(), 2);
    assert_eq!((links[0].baseline, links[0].edited), (0, 1));
    assert!(links[0].changed_fields.is_empty());
    let fanout = sample(&[first.clone(), rejected.clone()], End::Complete).unwrap();
    assert!(match_inputs(&before, &fanout).is_empty());
    assert!(match_inputs(&fanout, &after).is_empty());
    for end in [End::ByteLimit, End::RowLimit] {
        let page = sample(std::slice::from_ref(&first), end).unwrap();
        assert!(match_inputs(&before, &page).is_empty());
        assert!(match_inputs(&page, &after).is_empty());
    }
    let mut invalid = rejected;
    invalid["message"] = json!("private diagnostics");
    assert!(sample(&[invalid], End::Complete).is_err());
}

#[test]
fn typed_changes_preserve_scalar_text_and_masking() {
    use serde_json::json;
    let event = json!({"version":1,"terminal":0,"outcome":"row","input":"9007199254740993","cells":[
        {"name":"a","status":"value","kind":"int","value":"9007199254740993"},
        {"name":"b","status":"value","kind":"string","value":"7"},
        {"name":"c","status":"missing"},
        {"name":"d","status":"omitted"},
        {"name":"e","status":"redacted"}]});
    let mut changed = event.clone();
    changed["cells"][0]["value"] = json!("9007199254740992");
    changed["cells"][1]["kind"] = json!("int");
    changed["cells"][2] = json!({"name":"c","status":"value","kind":"null","value":null});
    changed["cells"][3] = json!({"name":"d","status":"value","kind":"bool","value":false});
    changed["cells"][4] = json!({"name":"e","status":"missing"});
    let before = sample(std::slice::from_ref(&event), End::Complete).unwrap();
    let after = sample(&[changed], End::Complete).unwrap();
    assert_eq!(
        match_inputs(&before, &after)[0].changed_fields,
        ["a", "b", "c"]
    );
    assert_eq!(serde_json::to_value(&before.events[0]).unwrap(), event);
    let mut invalid = event.clone();
    invalid["cells"][0]["name"] = json!("unauthorized");
    assert!(sample(&[invalid], End::Complete).is_err());
    let mut invalid = event.clone();
    invalid["cells"][4]["value"] = json!("leak");
    assert!(sample(&[invalid], End::Complete).is_err());
    let mut invalid = event;
    invalid["cells"][0]["value"] = json!(9007199254740993u64);
    assert!(sample(&[invalid], End::Complete).is_err());
}

#[test]
fn match_only_unique_drivers_within_each_source() {
    let row = |source: &str| serde_json::json!({"version":1,"terminal":0,"outcome":"row","source":source,"input":"1","cells":[]});
    let before = sample(&[row("left"), row("right")], End::Complete).unwrap();
    let after = sample(&[row("right"), row("left"), row("right")], End::Complete).unwrap();
    let pairs = match_inputs(&before, &after);
    assert_eq!(pairs.len(), 1);
    assert_eq!((pairs[0].baseline, pairs[0].edited), (0, 1));
}

#[test]
fn display_bytes_count_only_the_authorized_event_prefix() {
    let row = serde_json::json!({"version":1,"terminal":0,"outcome":"row","cells":[
        {"name":"a","status":"value","kind":"string","value":"café"},
        {"name":"secret","status":"redacted"}
    ]});
    let size = serde_json::to_vec(&row).unwrap().len() + 1;
    for end in [End::Complete, End::RowLimit, End::ByteLimit] {
        let display = sample(std::slice::from_ref(&row), end).unwrap();
        assert_eq!(display.display_bytes, size);
        assert_eq!(sample(&[], end).unwrap().display_bytes, 0);
    }
}

#[test]
fn outcome_codes_are_closed_and_tied_to_event_kind() {
    use serde_json::json;
    let event = |outcome: &str, reason: &str| json!({"version":1,"terminal":0,"outcome":outcome,"reason":reason,"input":"1"});
    let accepted = |outcome, reason| sample(&[event(outcome, reason)], End::Complete).is_ok();
    assert!(accepted("dropped", "filtered"));
    assert!(accepted("rejected", "division_by_zero"));
    assert!(!accepted("rejected", "private diagnostic"));
    assert!(!accepted("rejected", "filtered"));
    assert!(!accepted("dropped", "division_by_zero"));
}

#[test]
fn route_failure_siblings_prevent_pairing_and_moves() {
    let row = |source| serde_json::json!({"version":1,"outcome":"row","terminal":0,"input":"1","source":source,"cells":[]});
    for incomplete in [false, true] {
        let page = || sample(&[row("orders"), row("returns")], End::Complete).unwrap();
        let mut baseline = page();
        let edited = page();
        baseline.events[0].other_output = Some("other".into());
        let pairs = match_inputs(&baseline, &edited);
        assert_eq!(pairs.len(), 2);
        let review = Review {
            version: 1,
            calls: vec![],
            stage: "split".into(),
            output: Some("a".into()),
            baseline,
            edited,
            pairs,
            baseline_failures: None,
            edited_failures: None,
        };
        let failures = Failures {
            events: vec![RouteFailure {
                version: 1,
                outcome: Outcome::Rejected,
                reason: Reason::DivisionByZero,
                input: "1".into(),
                source: Some("orders".into()),
            }],
            incomplete,
        };
        let checked = review.with_failures(None, Some(failures));
        assert!(checked.baseline.events[0].other_output.is_none());
        assert_eq!(checked.pairs.len(), usize::from(!incomplete));
        if !incomplete {
            assert_eq!(checked.pairs[0].baseline, 1);
        }
    }
}
