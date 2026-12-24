//! The columns that an output writes. It can leave fields out, write one under
//! another name, or add a column that no field fills.
use super::{FieldEdge, FieldRow};
use clinker_plan::config::SinkConfig;
use clinker_plan::plan::CompiledPlan;
use std::collections::HashSet;

/// What the step before an output sets, or nothing if it only passes records on.
pub(super) fn set_before(plan: &CompiledPlan, sink: &str) -> Vec<String> {
    let dag = plan.dag();
    let node = dag.graph.node_weights().find(|node| node.name() == sink);
    node.map(|node| node.cxl_emit_names_in(dag))
        .unwrap_or_default()
}

/// Each column that is written, in order, with the field that fills it. This
/// does as the projection of the engine.
pub(super) fn columns(
    sink: &SinkConfig,
    set_before: &[String],
    arriving: &[FieldRow],
) -> Vec<(String, String)> {
    let only_set = !sink.include_unmapped && sink.mapping.is_none() && !set_before.is_empty();
    let excluded: HashSet<&String> = sink.exclude.iter().flatten().collect();
    let fields = (arriving.iter().map(|row| &row.name))
        .filter(|name| !excluded.contains(name) && (!only_set || set_before.contains(name)));
    let same = |name: &String| (name.clone(), name.clone());
    let Some(mapping) = &sink.mapping else {
        return fields.map(same).collect();
    };
    let listed = mapping.entries().iter();
    let rest = fields.filter(|name| {
        sink.include_unmapped && !mapping.claims_source(name) && !mapping.claims_output(name)
    });
    (listed.map(|entry| (entry.output.clone(), entry.source.clone())))
        .chain(rest.map(same))
        .collect()
}

/// Let the rows of an output, and the links to them, be those of its columns.
pub(super) fn write(
    idx: usize,
    columns: &[(String, String)],
    rows: &mut Vec<FieldRow>,
    edges: &mut Vec<FieldEdge>,
) {
    let arriving = std::mem::take(rows);
    let (links, others): (Vec<_>, Vec<_>) =
        (std::mem::take(edges).into_iter()).partition(|edge| edge.to_node == idx);
    *edges = others;
    for (column, field) in columns {
        let row = arriving.iter().find(|row| row.name == *field);
        rows.push(FieldRow {
            name: column.clone(),
            ..row.cloned().unwrap_or_default()
        });
        for link in links.iter().filter(|link| link.to_field == *field) {
            edges.push(if column == field {
                link.clone()
            } else {
                let from = link.from_field.clone();
                let mut renamed =
                    FieldEdge::derive(link.from_node, from, idx, column.clone(), false);
                renamed.precision = link.precision;
                renamed.precision_reason = link.precision_reason.clone();
                renamed
            });
        }
    }
}
