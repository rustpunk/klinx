//! Route evidence is scoped to one replay transaction. Keep other terminals'
//! values out of the comparison and disclose only moves touching its output.
use super::{Observations, Outcome, Problem, Review};
use clinker_exec::preview::{AuthoredNodeAddress, Program};
use std::collections::{HashMap, HashSet};

type Driver = (Option<String>, String);

#[derive(Default)]
pub(in super::super) struct Membership(HashMap<Driver, Option<String>>);

impl Membership {
    fn add(&mut self, port: &str, page: Observations) -> bool {
        if page.coverage != "complete" || page.events.len() > 100 {
            return false;
        }
        for event in page.events {
            let Some(input) = event.input else {
                return false;
            };
            let destination = (event.outcome == Outcome::Row).then(|| port.to_owned());
            self.0
                .entry((event.source, input))
                .and_modify(|known| *known = None)
                .or_insert(destination);
        }
        true
    }
}

// As with following an input, cap the number of authenticated terminal scans.
// The host must already authorize all driver associations for this capture.
pub(in super::super) fn scan(
    plan: &Program,
    address: &AuthoredNodeAddress,
    mut inspect: impl FnMut(usize, &str) -> Result<Observations, Problem>,
) -> Result<Option<Membership>, Problem> {
    let boundaries = plan.boundaries();
    let mut matches = boundaries.iter().filter(|b| b.address == *address);
    let Some(node) = matches.next() else {
        return Ok(None);
    };
    if node.kind != "route" || matches.next().is_some() || !(2..=8).contains(&node.outputs.len()) {
        return Ok(None);
    }
    let mut seen = HashSet::new();
    let mut membership = Membership::default();
    for (index, output) in node.outputs.iter().enumerate() {
        let Some(name) = output.name else {
            return Ok(None);
        };
        if name.is_empty()
            || name.len() > 256
            || !seen.insert(name)
            || !membership.add(name, inspect(index, name)?)
        {
            return Ok(None);
        }
    }
    Ok(Some(membership))
}

impl Review {
    pub(in super::super) fn with_routes(
        mut self,
        before: Option<Membership>,
        after: Option<Membership>,
    ) -> Self {
        let (Some(selected), Some(before), Some(after)) = (&self.output, before, after) else {
            return self;
        };
        if self.baseline.coverage != "complete" || self.edited.coverage != "complete" {
            return self;
        }
        for (page, here, other) in [
            (&mut self.baseline, &before, &after),
            (&mut self.edited, &after, &before),
        ] {
            for event in &mut page.events {
                let Some(input) = &event.input else { continue };
                let key = (event.source.clone(), input.clone());
                if event.outcome == Outcome::Row
                    && here.0.get(&key).and_then(Option::as_ref) == Some(selected)
                    && let Some(Some(destination)) = other.0.get(&key)
                    && destination != selected
                {
                    event.other_output = Some(destination.clone());
                }
            }
        }
        self
    }
}

#[cfg(test)]
mod tests {
    use super::super::sample;
    use super::*;
    use clinker_exec::preview::End;
    use serde_json::{Value, json};

    fn row(source: &str, input: &str) -> Value {
        json!({"version":1,"terminal":0,"outcome":"row","source":source,"input":input,"cells":[]})
    }

    fn page(rows: &[Value]) -> Observations {
        sample(rows, End::Complete).unwrap()
    }

    fn review(rows: &[Value]) -> Review {
        Review {
            version: 1,
            calls: vec![],
            stage: "split".to_owned(),
            output: Some("large".to_owned()),
            baseline: page(rows),
            edited: page(&[]),
            pairs: vec![],
            baseline_failures: None,
            edited_failures: None,
        }
    }

    #[test]
    fn only_a_unique_move_of_the_same_driver_to_a_different_port_is_proven() {
        let rows = [
            row("orders", "1"),
            row("orders", "2"),
            row("orders", "3"),
            row("orders", "4"),
            row("orders", "5"),
        ];
        let mut old = Membership::default();
        let mut new = Membership::default();
        assert!(old.add("large", page(&rows)));
        assert!(old.add("other", page(&rows[2..3])));
        assert!(new.add(
            "small",
            page(&[
                row("returns", "1"),
                rows[1].clone(),
                rows[2].clone(),
                rows[3].clone()
            ])
        ));
        assert!(new.add("other", page(&rows[3..4])));
        let result = review(&rows).with_routes(Some(old), Some(new));
        assert_eq!(
            result
                .baseline
                .events
                .iter()
                .map(|e| e.other_output.as_deref())
                .collect::<Vec<_>>(),
            [None, Some("small"), None, None, None]
        );
    }

    #[test]
    fn incomplete_pages_and_missing_identities_withhold_moves() {
        let rows = [row("orders", "1")];
        for end in [End::ByteLimit, End::RowLimit] {
            let mut membership = Membership::default();
            assert!(!membership.add("large", sample(&rows, end).unwrap()));
            let mut r = review(&rows);
            r.edited = sample(&[], end).unwrap();
            let mut old = Membership::default();
            let mut new = Membership::default();
            assert!(old.add("large", page(&rows)));
            assert!(new.add("small", page(&rows)));
            assert!(
                r.with_routes(Some(old), Some(new)).baseline.events[0]
                    .other_output
                    .is_none()
            );
        }
        let mut unidentified = rows[0].clone();
        unidentified.as_object_mut().unwrap().remove("input");
        assert!(!Membership::default().add("large", page(&[unidentified])));
        let mut injected = rows[0].clone();
        injected["other_output"] = json!("fake");
        assert!(sample(&[injected], End::Complete).is_err());
    }
}
