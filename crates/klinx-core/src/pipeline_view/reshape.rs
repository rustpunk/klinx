//! A rule sees the original trigger row. Never substitute another rule's
//! assignments, even for an earlier write in the same rule.
use super::{EdgeAccumulator, FieldEdge, FieldEdgeKind, FieldRow, Precision};
use clinker_plan::config::pipeline_node::{
    CopyFrom, RESHAPE_MUTATED_BY_COLUMN, RESHAPE_SYNTHESIZED_BY_COLUMN, RESHAPE_SYNTHETIC_COLUMN,
};
use clinker_plan::plan::execution::CompiledReshapeRule;
use cxl::ast::Statement;
use std::collections::{BTreeSet, HashMap, HashSet};

#[derive(Default)]
struct Write {
    reads: BTreeSet<String>,
    guards: BTreeSet<String>,
}

/// The fields that a rule can give a value.
pub(super) fn written(rules: &[CompiledReshapeRule]) -> BTreeSet<&str> {
    let programs = rules.iter().flat_map(|rule| {
        let made = rule.synth.iter().flat_map(|s| &s.overrides);
        rule.set.iter().chain(made)
    });
    programs.map(|(field, _)| field.as_str()).collect()
}

pub(super) fn mark_writes(rows: &mut [FieldRow], rules: &[CompiledReshapeRule]) {
    let written = written(rules);
    for row in rows {
        // A second Reshape stamps the same names again. The incoming
        // audit columns are not the source of those output values.
        if matches!(
            row.name.as_str(),
            RESHAPE_MUTATED_BY_COLUMN | RESHAPE_SYNTHESIZED_BY_COLUMN | RESHAPE_SYNTHETIC_COLUMN
        ) {
            row.kind = super::FieldKind::Emitted;
            row.is_correlation_key = false;
            row.precision_reason = "Reshape stamps this audit field on output rows.".into();
        } else if written.contains(row.name.as_str()) {
            row.kind = super::FieldKind::Emitted;
            row.is_correlation_key = false;
            row.lineage_precision = Precision::Approximate;
            row.precision_reason = "A Reshape rule can replace this field.".into();
        }
    }
}

pub(super) fn links(
    acc: &mut EdgeAccumulator,
    to: usize,
    rules: &[CompiledReshapeRule],
    producers: &HashMap<String, Vec<usize>>,
    rows: &[FieldRow],
) {
    let mut writes = HashMap::<&str, Write>::new();
    let mut blank = false;
    for rule in rules {
        let mut guard = HashSet::new();
        for statement in &rule.when.program.statements {
            if let Statement::Filter { predicate, .. } = statement {
                predicate.support_into(&mut guard);
            }
        }
        if rule
            .synth
            .as_ref()
            .is_some_and(|s| matches!(s.copy_from, CopyFrom::None))
        {
            blank = true;
        }
        for (name, program) in rule
            .set
            .iter()
            .chain(rule.synth.iter().flat_map(|s| &s.overrides))
        {
            let write = writes.entry(name).or_default();
            write.guards.extend(guard.iter().cloned());
            let mut reads = HashSet::new();
            for statement in &program.program.statements {
                if let Statement::Emit { expr, .. } = statement {
                    expr.support_into(&mut reads);
                }
            }
            write.reads.extend(reads);
        }
    }

    for row in rows {
        let target = row.name.as_str();
        // The engine creates its own audit fields. An upstream stage may
        // already have audit fields with the same names.
        if target.starts_with('$') {
            continue;
        }
        let write = writes.get(target);
        let single = |field: &str| match producers.get(field)?.as_slice() {
            [from] => Some(*from),
            _ => None,
        };
        // A nonmatching row retains its original value. When the expression
        // itself reads this value, one derived cable represents both cases.
        if let Some(from) = single(target)
            && !write.is_some_and(|w| w.reads.contains(target))
        {
            let mut copy = FieldEdge::carry(
                from,
                row.name.clone(),
                to,
                row.name.clone(),
                FieldEdgeKind::Passthrough,
            );
            if write.is_some() || blank {
                copy.precision = Precision::Approximate;
                copy.precision_reason =
                    "The original value can survive when a rule does not replace it.".into();
            }
            acc.push_direct(copy);
        }
        let Some(write) = write else { continue };
        for field in &write.reads {
            if let Some(from) = single(field) {
                let mut edge = FieldEdge::derive(from, field.clone(), to, row.name.clone(), false);
                edge.precision = Precision::Approximate;
                edge.precision_reason = if field == target {
                    "A matching rule reads this field. Other rows can retain its original value."
                } else {
                    "A matching rule uses this field to calculate a possible value."
                }
                .into();
                acc.push_direct(edge);
            }
        }
        for field in &write.guards {
            if let Some(from) = single(field) {
                let mut edge = FieldEdge::influence(
                    from,
                    field.clone(),
                    to,
                    row.name.clone(),
                    FieldEdgeKind::Conditional,
                );
                edge.precision_reason =
                    "A rule condition controls whether this field is written.".into();
                acc.push_direct(edge);
            }
        }
    }
}
