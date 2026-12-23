//! Direct data edges between two calls in the same compiled parent scope.
use super::crossings::{caller_port, row, terminal_rows};
use clinker_plan::plan::{
    BoundBody, CompiledPlan,
    execution::{DependencyType, PlanNode},
};
use klinx_api::WorkspaceError as Error;
use klinx_core::pipeline_view::{BodyScope, StageKind, carried_input_fields};
use serde_json::{Value, json};
use std::collections::BTreeMap;

pub(super) fn incoming(
    plan: &CompiledPlan,
    scopes: &BTreeMap<Vec<String>, (&BoundBody, BodyScope)>,
    chain: &[String],
    remaining: &mut usize,
) -> Result<Vec<Value>, Error> {
    let Some((name, parents)) = chain.split_last() else {
        return Err(Error::InvalidRequest);
    };
    let graph = if parents.is_empty() {
        &plan.dag().graph
    } else {
        &scopes.get(parents).ok_or(Error::InvalidRequest)?.0.graph
    };
    let (consumer, scope) = &scopes[chain];
    let mut producers = BTreeMap::new();
    for idx in graph.edge_indices() {
        let Some((from, to)) = graph.edge_endpoints(idx) else {
            continue;
        };
        if !matches!(&graph[to], PlanNode::Composition {name: n, body, ..}
            if n == name && consumer.body_scope == (*body).into())
        {
            continue;
        }
        let edge = &graph[idx];
        let Some(port) = edge.port.as_deref() else {
            continue;
        };
        let source = match &graph[from] {
            PlanNode::Composition { name, body, .. }
                if matches!(edge.dependency_type, DependencyType::Data)
                    && edge.producer_port.is_none() =>
            {
                Some((name, *body))
            }
            _ => None,
        };
        // Any second producer makes this input ambiguous, even if one edge
        // happens to refer to a supported composition.
        producers
            .entry(port)
            .and_modify(|p| *p = None)
            .or_insert(source);
    }
    let mut result = Vec::new();
    for (input, producer) in producers {
        let Some((source, id)) = producer else {
            continue;
        };
        let mut sibling = parents.to_vec();
        sibling.push(source.clone());
        let Some((body, upstream)) = scopes.get(&sibling) else {
            continue;
        };
        if body.body_scope != id.into() {
            continue;
        }
        let Some(output) = caller_port(body, upstream) else {
            continue;
        };
        let Some(fields) = body.output_port_rows.get(output) else {
            continue;
        };
        let (Some(&exit), Some(&entry), Some(inputs)) = (
            upstream.output_port_to_slot.get(output),
            scope.input_port_to_slot.get(input),
            consumer.input_port_rows.get(input),
        ) else {
            continue;
        };
        let terminal = &upstream.view.stages[exit];
        let seed = &scope.view.stages[entry];
        if !matches!(
            terminal.kind,
            StageKind::Source
                | StageKind::Cull
                | StageKind::Reshape
                | StageKind::Envelope
                | StageKind::Transform
                | StageKind::Combine
                | StageKind::Aggregate
                | StageKind::Merge
        ) || seed.kind != StageKind::Source
            || seed.id != input
        {
            continue;
        }
        let output_row = terminal_rows(upstream, exit);
        for (field, ty) in inputs
            .fields()
            .chain(carried_input_fields(consumer, name, input))
        {
            if field.qualifier.is_some() || fields.declared_map().get(field) != Some(ty) {
                continue;
            }
            let (Some(from), Some(to)) = (output_row(&field.name), row(seed, &field.name)) else {
                continue;
            };
            let Some(kind) = from.ty.as_deref() else {
                continue;
            };
            if to.ty.as_deref() != Some(kind) {
                continue;
            }
            *remaining = remaining.checked_sub(1).ok_or(Error::InvalidRequest)?;
            result.push(json!({
                "from_call":source, "from_port":output, "from_stage":terminal.id,
                "to_port":input, "field":from.name, "type":kind
            }));
        }
    }
    Ok(result)
}
