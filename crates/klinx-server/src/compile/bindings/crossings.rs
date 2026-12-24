//! A call's input marker identifies its port. An exit has no marker, so its
//! column must belong to the bound caller output before we look up a slot.
use clinker_plan::config::{PipelineNode, node_header::NodeInput};
use clinker_plan::plan::{
    BoundBody, CompiledPlan, CompositionBodyId,
    execution::{DependencyType, PlanNode},
};
use klinx_api::WorkspaceError as Error;
use klinx_core::pipeline_view::{
    BodyScope, FieldEdge, FieldEdgeKind, FieldRow, PipelineView, Precision, StageKind, StageView,
    carried_input_fields, envelope_body, parse_composition_in_boundary_field, valid_cull,
};
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet};

// Clinker binds the first output row and harvests the first terminal for
// an unqualified data edge. Require both ordered maps to agree. Neither
// the display order nor a same-name column on another exit identifies it.
pub(super) fn caller_port<'a>(body: &'a BoundBody, scope: &BodyScope) -> Option<&'a str> {
    let (port, index) = body.output_port_to_node_idx.first()?;
    if !body
        .output_port_rows
        .keys()
        .eq(body.output_port_to_node_idx.keys())
        || scope.output_port_to_slot.len() != body.output_port_rows.len()
    {
        return None;
    }
    // The plan strips the suffix from screen.excluded. Only a bare
    // Cull or its explicit main output can represent the kept records.
    let producer = body.graph.node_weight(*index)?;
    if matches!(producer, PlanNode::Cull { .. }) {
        let (declared, reference) = scope.first_output.as_ref()?;
        if !valid_cull(producer)
            || declared != port
            || reference.strip_suffix(".main").unwrap_or(reference) != producer.name()
        {
            return None;
        }
    }
    if body.output_port_rows.len() > 1 {
        let stage = scope
            .view
            .stages
            .get(*scope.output_port_to_slot.get(port)?)?;
        let terminal = body.graph.node_weight(*index)?;
        let checked = matches!(
            (&stage.kind, terminal),
            (
                StageKind::Transform,
                PlanNode::Transform {
                    resolved: Some(_),
                    ..
                }
            ) | (
                StageKind::Combine,
                PlanNode::Combine {
                    typed: Some(_),
                    combine_inputs: Some(_),
                    decomposed_from: None,
                    ..
                }
            ) | (StageKind::Merge, PlanNode::Merge { .. })
                | (StageKind::Aggregate, PlanNode::Aggregation { .. })
                | (StageKind::Cull, PlanNode::Cull { .. })
                | (StageKind::Reshape, PlanNode::Reshape { .. })
                | (StageKind::Envelope, PlanNode::Envelope { .. })
        );
        if !checked
            || terminal.name() != stage.id
            || body
                .output_port_to_node_idx
                .values()
                .skip(1)
                .any(|other| other == index)
        {
            return None;
        }
    }
    Some(port)
}

#[derive(Serialize, PartialEq, Eq, PartialOrd, Ord)]
pub(super) struct Crossing<'a> {
    direction: &'static str,
    kind: &'static str,
    port: &'a str,
    outer_stage: &'a str,
    outer_field: &'a str,
    inner_stage: &'a str,
    inner_field: &'a str,
    outer_type: Option<&'a str>,
    inner_type: Option<&'a str>,
}

// Match Clinker’s build_input_port_rows. Only an explicit Any can
// bridge a concrete type difference at a declared composition input.
fn compatible_input(outer: &FieldRow, inner: &FieldRow) -> bool {
    matches!((outer.ty.as_deref(), inner.ty.as_deref()), (Some(a), Some(b)) if a == b || a == "any" || b == "any")
}

fn unique_row<'a>(stage: &'a StageView, name: &str) -> Option<&'a FieldRow> {
    if name.is_empty() || name.starts_with('$') {
        return None;
    }
    let mut rows = stage.fields.iter().filter(|r| r.name == name);
    let found = rows.next()?;
    rows.next().is_none().then_some(found)
}

pub(super) fn row<'a>(stage: &'a StageView, name: &str) -> Option<&'a FieldRow> {
    unique_row(stage, name).filter(|r| r.lineage_precision == Precision::Exact)
}

// The provenance *into* a conditional write is approximate. A typed
// consumer can still read the resulting field exactly. Never use this
// relaxation for the destination, or for a crossing into the rule.
pub(super) fn link_source<'a>(view: &'a PipelineView, edge: &FieldEdge) -> Option<&'a FieldRow> {
    if edge.precision != Precision::Exact {
        return None;
    }
    readable_source(view, edge)
}

// A rule reads the original record. Separate possible value inputs
// from control reads and exact exits in both bodies and caller rules.
pub(super) fn body_link<'a>(
    view: &'a PipelineView,
    edge: &FieldEdge,
) -> Option<(&'a FieldRow, &'a FieldRow, &'static str)> {
    let stage = view.stages.get(edge.to_node)?;
    if edge.precision == Precision::Exact {
        return Some((
            link_source(view, edge)?,
            row(stage, &edge.to_field)?,
            value_kind(edge)?,
        ));
    }
    let from = readable_source(view, edge)?;
    let to = unique_row(stage, &edge.to_field)?;
    if stage.kind != StageKind::Reshape
        || edge.precision != Precision::Approximate
        || to.kind != klinx_core::pipeline_view::FieldKind::Emitted
        || to.lineage_precision != Precision::Approximate
        || from.ty.is_none()
        || to.ty.is_none()
    {
        return None;
    }
    let kind = match edge.kind {
        FieldEdgeKind::Derive => "possible_derive",
        FieldEdgeKind::Passthrough if edge.from_field == edge.to_field && from.ty == to.ty => {
            "possible_copy"
        }
        _ => return None,
    };
    Some((from, to, kind))
}

fn readable_source<'a>(view: &'a PipelineView, edge: &FieldEdge) -> Option<&'a FieldRow> {
    let stage = view.stages.get(edge.from_node)?;
    readable_row(stage, &edge.from_field)
}

fn readable_row<'a>(stage: &'a StageView, name: &str) -> Option<&'a FieldRow> {
    unique_row(stage, name).filter(|field| {
        field.lineage_precision == Precision::Exact
            || (stage.kind == StageKind::Reshape
                && field.kind == klinx_core::pipeline_view::FieldKind::Emitted
                && field.lineage_precision == Precision::Approximate
                && field.ty.is_some())
    })
}

#[derive(Serialize, PartialEq, Eq, PartialOrd, Ord)]
pub(super) struct Link<'a> {
    from_stage: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    from_port: Option<&'a str>,
    from_field: &'a str,
    from_type: &'a str,
    to_stage: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    to_alias: Option<&'a str>,
    to_field: &'a str,
    to_type: &'a str,
    kind: &'static str,
}

#[derive(Default)]
pub(super) struct Routes<'a> {
    pub(super) forward: BTreeMap<&'a str, BTreeMap<&'a str, Vec<Link<'a>>>>,
    joined: BTreeSet<(usize, String)>,
}

// Preserve accessed carries so hiding pure copies cannot hide a value
// used in a calculation. An identity carry must retain its field name.
pub(super) fn value_kind(edge: &FieldEdge) -> Option<&'static str> {
    match edge.kind {
        FieldEdgeKind::Derive => Some("derive"),
        FieldEdgeKind::Access if edge.from_field == edge.to_field => Some("access"),
        FieldEdgeKind::Passthrough if edge.from_field == edge.to_field => Some("copy"),
        _ => None,
    }
}

// A Merge stacks compatible rows. Its generic view collapses parallel
// branches and conservatively grades shared columns. Recover the actual
// ports only when the declared list, lowered order and data edges agree.
type MergeInputs<'a> = BTreeMap<&'a str, Vec<Option<(&'a str, Option<&'a str>)>>>;

fn merge_edges<'a>(
    plan: &'a CompiledPlan,
    root: &PipelineView,
    mut incoming: MergeInputs<'a>,
    trusted: impl Fn(usize, &str) -> bool,
) -> Vec<(FieldEdge, Option<&'a str>)> {
    let mut result = Vec::new();
    let slots: BTreeMap<_, _> = root
        .stages
        .iter()
        .enumerate()
        .map(|(i, stage)| (stage.id.as_str(), i))
        .collect();
    let mut proven = BTreeSet::new();
    for &idx in &plan.dag().topo_order {
        let node = &plan.dag().graph[idx];
        let PlanNode::Merge {
            name, input_order, ..
        } = node
        else {
            continue;
        };
        let Some(&to) = slots.get(name.as_str()) else {
            continue;
        };
        let PipelineNode::Merge { header, .. } = &plan.config().nodes[to].value else {
            continue;
        };
        let Some(actual) = incoming.remove(name.as_str()) else {
            continue;
        };
        if actual.len() < 2
            || actual.len() != header.inputs.len()
            || actual.len() != input_order.len()
        {
            continue;
        }
        let Some(mut ports) = actual.into_iter().collect::<Option<BTreeSet<_>>>() else {
            continue;
        };
        if ports.len() != input_order.len() {
            continue;
        }
        let producers = header
            .inputs
            .iter()
            .zip(input_order)
            .map(|(input, ordered)| {
                let (stage, port) = match &input.value {
                    NodeInput::Single(stage) if stage == ordered => (stage, None),
                    NodeInput::Port { node, port } if format!("{node}.{port}") == *ordered => {
                        (node, Some(port.as_str()))
                    }
                    _ => return None,
                };
                let slot = *slots.get(stage.as_str())?;
                ports
                    .remove(&(stage.as_str(), port))
                    .then_some((slot, port))
            })
            .collect::<Option<Vec<_>>>();
        let Some(producers) = producers else { continue };
        for field in &root.stages[to].fields {
            let Some(ty) = field.ty.as_deref() else {
                continue;
            };
            if unique_row(&root.stages[to], &field.name).is_none()
                || field.lineage_precision == Precision::Unknown
                || !producers.iter().all(|&(from, _)| {
                    (trusted(from, &field.name) || proven.contains(&(from, field.name.as_str())))
                        && unique_row(&root.stages[from], &field.name)
                            .is_some_and(|row| row.ty.as_deref() == Some(ty))
                })
            {
                continue;
            }
            proven.insert((to, field.name.as_str()));
            for &(from, port) in &producers {
                result.push((
                    FieldEdge::carry(
                        from,
                        field.name.clone(),
                        to,
                        field.name.clone(),
                        FieldEdgeKind::Passthrough,
                    ),
                    port,
                ));
            }
        }
    }
    result
}

/// A field edge alone does not prove which consumer input it represents.
/// Unary links require both graphs. Join links require explicit typed reads.
pub(super) fn routes<'a>(plan: &'a CompiledPlan, root: &'a PipelineView) -> Routes<'a> {
    let graph = &plan.dag().graph;
    let mut inputs = BTreeMap::new();
    let mut merge_inputs = MergeInputs::new();
    for index in graph.edge_indices() {
        let Some((from, to)) = graph.edge_endpoints(index) else {
            continue;
        };
        let edge = &graph[index];
        if matches!(graph[to], PlanNode::Envelope { .. }) && envelope_body(graph, to) != Some(from)
        {
            continue;
        }
        // Route branches carry the same row. Accept only a declared port
        // matching the authored input, never a bare or guessed branch.
        let port = edge.producer_port.as_deref();
        let producer = match (&graph[from], port) {
            (
                PlanNode::Source { .. }
                | PlanNode::Composition { .. }
                | PlanNode::Reshape { .. }
                | PlanNode::Envelope { .. }
                | PlanNode::Merge { .. }
                | PlanNode::Aggregation { .. }
                | PlanNode::Combine { typed: Some(_), .. }
                | PlanNode::Transform {
                    resolved: Some(_), ..
                },
                None,
            ) => true,
            (node @ PlanNode::Route { .. }, Some(branch)) => node
                .output_ports()
                .is_some_and(|ports| ports.contains(&branch)),
            (node @ PlanNode::Cull { config, .. }, branch) => {
                valid_cull(node)
                    && branch.is_none_or(|port| port == "main" || port == config.removed_to)
            }
            _ => false,
        };
        if let PlanNode::Merge { name, .. } = &graph[to] {
            let valid = producer
                && edge.port.is_none()
                && matches!(edge.dependency_type, DependencyType::Data);
            merge_inputs
                .entry(name)
                .or_default()
                .push(valid.then(|| (graph[from].name(), port)));
            continue;
        }
        let simple = producer
            && valid_cull(&graph[to])
            && edge.port.is_none()
            && matches!(edge.dependency_type, DependencyType::Data)
            && matches!(
                graph[to],
                PlanNode::Route { .. }
                    | PlanNode::Reshape { .. }
                    | PlanNode::Envelope { .. }
                    | PlanNode::Aggregation { .. }
                    | PlanNode::Cull { .. }
                    | PlanNode::Transform {
                        resolved: Some(_),
                        ..
                    }
                    | PlanNode::Sink {
                        resolved: Some(_),
                        ..
                    }
            );
        inputs
            .entry(graph[to].name())
            .and_modify(|v| *v = None)
            .or_insert(simple.then(|| {
                let name = match &graph[from] {
                    PlanNode::Combine {
                        decomposed_from: Some(name),
                        ..
                    } => name.as_str(),
                    node => node.name(),
                };
                (name, port)
            }));
    }
    let mut routes = Routes::default();
    // Route and Cull row precision includes indirect predicate influences.
    // Only a typed identity carry can reach either stage. Keep
    // that exact value path separate from the branch decision.
    let degraded: BTreeSet<_> = root
        .field_edges
        .iter()
        .filter(|edge| {
            edge.precision != Precision::Exact
                && !matches!(
                    (&root.stages[edge.to_node].kind, edge.kind),
                    (StageKind::Route, FieldEdgeKind::Conditional)
                        | (StageKind::Cull, FieldEdgeKind::Filter)
                )
        })
        .map(|edge| (edge.to_node, edge.to_field.as_str()))
        .collect();
    let mut joins = klinx_core::pipeline_view::checked_caller_joins(plan, root);
    let merges = merge_edges(plan, root, merge_inputs, |idx, name| {
        let stage = &root.stages[idx];
        stage.kind != StageKind::Merge
            && unique_row(stage, name).is_some_and(|r| {
                r.lineage_precision == Precision::Exact
                    || (matches!(stage.kind, StageKind::Route | StageKind::Cull)
                        && r.lineage_precision == Precision::Approximate
                        && !degraded.contains(&(idx, name)))
            })
    });
    joins.extend(merges);
    let joined: BTreeSet<_> = joins
        .iter()
        .map(|(edge, _)| (edge.to_node, edge.to_field.as_str()))
        .collect();
    // The generic caller view conservatively grades fan-in. Only authorize a
    // boundary field when all explicit contributors survived route validation.
    let mut needed = BTreeMap::<_, usize>::new();
    for (edge, _) in &joins {
        *needed
            .entry((edge.to_node, edge.to_field.as_str()))
            .or_default() += 1;
    }
    let value_row = |idx: usize, field: &str| {
        let stage = &root.stages[idx];
        if stage.kind == StageKind::Merge && !joined.contains(&(idx, field)) {
            return None;
        }
        unique_row(stage, field).filter(|r| {
            r.lineage_precision == Precision::Exact
                || (r.lineage_precision == Precision::Approximate && joined.contains(&(idx, field)))
                || (matches!(stage.kind, StageKind::Route | StageKind::Cull)
                    && r.lineage_precision == Precision::Approximate
                    && !degraded.contains(&(idx, field)))
        })
    };
    let unary = root
        .field_edges
        .iter()
        .filter(|edge| {
            !matches!(
                root.stages[edge.to_node].kind,
                StageKind::Combine | StageKind::Merge
            )
        })
        .map(|edge| (edge, None));
    for (edge, port) in unary.chain(joins.iter().map(|(edge, port)| (edge, *port))) {
        let from = &root.stages[edge.from_node];
        let to = &root.stages[edge.to_node];
        let from_port = if matches!(to.kind, StageKind::Combine | StageKind::Merge) {
            port
        } else {
            let input = match &plan.config().nodes[edge.to_node].value {
                PipelineNode::Envelope { header, .. } => &header.body.value,
                PipelineNode::Transform { header, .. }
                | PipelineNode::Aggregate { header, .. }
                | PipelineNode::Route { header, .. }
                | PipelineNode::Reshape { header, .. }
                | PipelineNode::Cull { header, .. }
                | PipelineNode::Sink { header, .. } => &header.input.value,
                _ => continue,
            };
            let (name, from_port) = match input {
                NodeInput::Single(name) => (name, None),
                NodeInput::Port { node, port } => (node, Some(port.as_str())),
            };
            if name != &from.id
                || inputs.get(to.id.as_str()) != Some(&Some((from.id.as_str(), from_port)))
            {
                continue;
            }
            from_port
        };
        let (source, target, kind) = if to.kind == StageKind::Reshape {
            // Only a direct, unqualified call output identifies the original
            // record here. A guard cannot supply a replacement value.
            if from.kind != StageKind::Composition || from_port.is_some() {
                continue;
            }
            let Some(link) = body_link(root, edge) else {
                continue;
            };
            link
        } else {
            if edge.precision != Precision::Exact {
                continue;
            }
            let Some(kind) = value_kind(edge) else {
                continue;
            };
            // Group keys describe row grain, not emitted values.
            if to.kind == StageKind::Aggregate {
                if kind != "derive" {
                    continue;
                }
            } else if !matches!(to.kind, StageKind::Transform | StageKind::Combine)
                && kind != "copy"
            {
                continue;
            }
            let source = if from.kind == StageKind::Reshape {
                link_source(root, edge)
            } else {
                value_row(edge.from_node, &edge.from_field)
            };
            let (Some(source), Some(target)) = (source, value_row(edge.to_node, &edge.to_field))
            else {
                continue;
            };
            (source, target, kind)
        };
        let (Some(from_type), Some(to_type)) = (source.ty.as_deref(), target.ty.as_deref()) else {
            continue;
        };
        if (matches!(
            to.kind,
            StageKind::Route | StageKind::Cull | StageKind::Envelope
        ) || (kind == "copy"
            && (to.kind == StageKind::Reshape || from.kind == StageKind::Reshape)))
            && from_type != to_type
        {
            continue;
        }
        let to_alias = if let PipelineNode::Combine { header, .. } =
            &plan.config().nodes[edge.to_node].value
        {
            let mut matched = header.input.iter().filter(|(_, entry)| match &entry.value {
                NodeInput::Single(node) => *node == from.id && port.is_none(),
                NodeInput::Port { node, port: branch } => {
                    *node == from.id && port == Some(branch.as_str())
                }
            });
            let Some((alias, _)) = matched.next() else {
                continue;
            };
            if matched.next().is_some() {
                continue;
            }
            Some(alias.as_str())
        } else {
            None
        };
        if let Some(count) = needed.get_mut(&(edge.to_node, edge.to_field.as_str())) {
            *count -= 1;
        }
        routes
            .forward
            .entry(&from.id)
            .or_default()
            .entry(&source.name)
            .or_default()
            .push(Link {
                from_stage: &from.id,
                // Normalize the unqualified kept output only after the
                // compiler and authored input agree on its spelling.
                from_port: if from.kind == StageKind::Cull {
                    Some(from_port.unwrap_or("main"))
                } else {
                    from_port
                },
                from_field: &source.name,
                from_type,
                to_stage: &to.id,
                to_alias,
                to_field: &target.name,
                to_type,
                kind,
            });
    }
    for ((node, field), remaining) in needed {
        if remaining == 0 {
            routes.joined.insert((node, field.to_owned()));
        }
    }
    routes
}

type ReverseRoutes<'a> = BTreeMap<(&'a str, &'a str), Vec<&'a Link<'a>>>;

// Index once per pipeline. Keep the original edge direction and branch tags
// for rendering, even though discovery starts at the receiving field.
pub(super) fn reverse_routes<'a>(root: &PipelineView, routes: &'a Routes<'a>) -> ReverseRoutes<'a> {
    let producers: BTreeSet<_> = root
        .stages
        .iter()
        .filter(|s| {
            matches!(
                s.kind,
                StageKind::Source
                    | StageKind::Transform
                    | StageKind::Aggregate
                    | StageKind::Merge
                    | StageKind::Combine
                    | StageKind::Route
                    | StageKind::Envelope
                    | StageKind::Cull
            )
        })
        .map(|s| s.id.as_str())
        .collect();
    let mut reverse = ReverseRoutes::new();
    for (stage, fields) in &routes.forward {
        if producers.contains(stage) {
            for edge in fields.values().flatten() {
                reverse
                    .entry((edge.to_stage, edge.to_field))
                    .or_default()
                    .push(edge);
            }
        }
    }
    reverse
}

pub(super) fn upstream<'a>(
    reverse: &ReverseRoutes<'a>,
    crossings: &[Crossing<'a>],
    remaining: &mut usize,
) -> Result<Vec<&'a Link<'a>>, Error> {
    let mut pending: Vec<_> = crossings
        .iter()
        .filter(|c| c.direction == "input")
        .map(|c| (c.outer_stage, c.outer_field))
        .collect();
    let mut seen = BTreeSet::new();
    let mut links = Vec::new();
    while let Some(endpoint) = pending.pop() {
        if seen.insert(endpoint)
            && let Some(edges) = reverse.get(&endpoint)
        {
            *remaining = remaining
                .checked_sub(edges.len())
                .ok_or(Error::InvalidRequest)?;
            for &edge in edges {
                pending.push((edge.from_stage, edge.from_field));
                links.push(edge);
            }
        }
    }
    links.sort_unstable();
    Ok(links)
}

pub(super) fn downstream<'a>(
    routes: &'a Routes<'_>,
    crossings: &[Crossing<'a>],
    remaining: &mut usize,
) -> Result<Vec<&'a Link<'a>>, Error> {
    let mut pending: Vec<_> = crossings
        .iter()
        .filter(|c| c.direction == "output")
        .map(|c| (c.outer_stage, c.outer_field))
        .collect();
    let mut seen = BTreeSet::new();
    let mut links = Vec::new();
    while let Some(endpoint @ (stage, field)) = pending.pop() {
        if !seen.insert(endpoint) {
            continue;
        }
        if let Some(edges) = routes
            .forward
            .get(stage)
            .and_then(|fields| fields.get(field))
        {
            *remaining = remaining
                .checked_sub(edges.len())
                .ok_or(Error::InvalidRequest)?;
            for edge in edges {
                pending.push((edge.to_stage, edge.to_field));
                links.push(edge);
            }
        }
    }
    links.sort_unstable();
    Ok(links)
}

pub(super) fn collect<'a>(
    root: &'a PipelineView,
    routes: &Routes<'a>,
    chain: &[String],
    body: &'a BoundBody,
    scope: &'a BodyScope,
) -> Vec<Crossing<'a>> {
    let [call] = chain else { return vec![] };
    let Some(slot) = root
        .stages
        .iter()
        .position(|stage| stage.kind == StageKind::Composition && stage.id == *call)
    else {
        return vec![];
    };
    let mut crossings = Vec::new();
    for edge in &root.field_edges {
        if edge.to_node != slot
            || edge.kind != FieldEdgeKind::Boundary
            || edge.precision != Precision::Exact
        {
            continue;
        }
        let Some((port, col)) = parse_composition_in_boundary_field(&edge.to_field) else {
            continue;
        };
        let declared = body
            .input_port_rows
            .get(port)
            .is_some_and(|r| r.field_names().any(|f| f.name.as_ref() == col));
        if col != edge.from_field
            || (!declared
                && !carried_input_fields(body, call, port).any(|(f, _)| f.name.as_ref() == col))
        {
            continue;
        }
        let outer = &root.stages[edge.from_node];
        let Some(inner) = scope
            .input_port_to_slot
            .get(port)
            .and_then(|&index| scope.view.stages.get(index))
        else {
            continue;
        };
        if outer.kind == StageKind::Composition || inner.kind == StageKind::Composition {
            continue;
        }
        let source = if matches!(outer.kind, StageKind::Combine | StageKind::Merge) {
            if !routes.joined.contains(&(edge.from_node, col.to_owned())) {
                continue;
            }
            unique_row(outer, col).filter(|r| {
                matches!(
                    r.lineage_precision,
                    Precision::Exact | Precision::Approximate
                )
            })
        } else {
            row(outer, col)
        };
        let (Some(from), Some(to)) = (source, row(inner, col)) else {
            continue;
        };
        if !compatible_input(from, to) || (!declared && from.ty != to.ty) {
            continue;
        }
        crossings.push(Crossing {
            direction: "input",
            kind: "copy",
            port,
            outer_stage: &outer.id,
            outer_field: &from.name,
            outer_type: from.ty.as_deref(),
            inner_stage: &inner.id,
            inner_field: &to.name,
            inner_type: to.ty.as_deref(),
        });
    }
    if let Some(port) = caller_port(body, scope)
        && let Some(fields) = body.output_port_rows.get(port)
        && let Some(&terminal) = scope.output_port_to_slot.get(port)
        && let inner = &scope.view.stages[terminal]
        && inner.kind != StageKind::Composition
        && let Some(exits) = routes.forward.get(call.as_str())
    {
        // A default port identifies the terminal, not the support for every
        // output. Require the same typed reads as nested and sibling calls.
        let output = terminal_rows(scope, terminal);
        for (&name, links) in exits {
            let Some(source) = output(name) else {
                continue;
            };
            if source.ty.is_none() || !fields.field_names().any(|f| f.name.as_ref() == name) {
                continue;
            }
            for link in links {
                // The bound terminal and the caller must agree on the
                // original record, even for a type-changing calculation.
                if source.ty.as_deref() != Some(link.from_type) {
                    continue;
                }
                crossings.push(Crossing {
                    direction: "output",
                    kind: link.kind,
                    port,
                    outer_stage: link.to_stage,
                    outer_field: link.to_field,
                    outer_type: Some(link.to_type),
                    inner_stage: &inner.id,
                    inner_field: name,
                    inner_type: source.ty.as_deref(),
                });
            }
        }
    }
    crossings.sort_unstable();
    crossings.dedup();
    crossings
}

// A call returns the resolved row, even when a rule could have produced
// it in different ways. Require evidence for that field in this instance
// before exporting it to a caller, enclosing contract or sibling call.
pub(super) fn terminal_rows<'a>(
    scope: &'a BodyScope,
    slot: usize,
) -> impl Fn(&str) -> Option<&'a FieldRow> {
    let stage = &scope.view.stages[slot];
    let reads = matches!(
        stage.kind,
        StageKind::Combine
            | StageKind::Aggregate
            | StageKind::Envelope
            | StageKind::Reshape
            | StageKind::Cull
    )
    .then(|| verified_values(scope));
    move |name| {
        if reads
            .as_ref()
            .is_some_and(|set| !set.contains(&(slot, name)))
        {
            return None;
        }
        readable_row(stage, name)
    }
}

// Only checked scopes reach this boundary. Their incoming Combine edges
// represent explicit typed emissions. Literal fields require independent AST evidence.
// Aggregate reads require a computed value. A grouping edge or a
// proven sibling output cannot authorize the whole stage.
fn verified_values(scope: &BodyScope) -> BTreeSet<(usize, &str)> {
    let view = &scope.view;
    view.field_edges
        .iter()
        .filter(|edge| {
            let value = match view.stages[edge.to_node].kind {
                StageKind::Reshape => {
                    return view.stages[edge.from_node].kind != StageKind::Composition
                        && body_link(view, edge).is_some_and(|(from, to, kind)| {
                            matches!(kind, "possible_copy" | "possible_derive")
                                || (kind == "copy" && from.ty.is_some() && from.ty == to.ty)
                        });
                }
                StageKind::Combine => value_kind(edge).is_some(),
                StageKind::Aggregate => edge.kind == FieldEdgeKind::Derive,
                StageKind::Envelope | StageKind::Cull => {
                    view.stages[edge.from_node].kind != StageKind::Composition
                        && value_kind(edge) == Some("copy")
                        && row(&view.stages[edge.to_node], &edge.to_field).is_some_and(|target| {
                            link_source(view, edge).is_some_and(|source| source.ty == target.ty)
                        })
                }
                _ => false,
            };
            value
                && edge.precision == Precision::Exact
                && link_source(view, edge).is_some_and(|r| r.ty.is_some())
        })
        .map(|edge| (edge.to_node, edge.to_field.as_str()))
        .chain(
            scope
                .nested_value_fields
                .iter()
                .map(|(slot, name)| (*slot, name.as_str())),
        )
        .chain(
            scope
                .literal_fields
                .iter()
                .chain(&scope.row_counts)
                .map(|&(slot, index)| (slot, view.stages[slot].fields[index].name.as_str())),
        )
        .collect()
}

// A call slot alone cannot prove an output. Record only the destinations
// reached by a checked child crossing in this particular parent instance.
pub(super) fn nested_value_destinations(
    parent: &BodyScope,
    crossings: &[Crossing<'_>],
) -> Vec<(usize, String)> {
    let slots: BTreeMap<_, _> = parent
        .view
        .stages
        .iter()
        .enumerate()
        .filter(|(_, stage)| {
            matches!(
                stage.kind,
                StageKind::Reshape | StageKind::Envelope | StageKind::Cull
            )
        })
        .map(|(slot, stage)| (stage.id.as_str(), slot))
        .collect();
    crossings
        .iter()
        .filter(|c| c.direction == "output")
        .filter_map(|c| Some((*slots.get(c.outer_stage)?, c.outer_field.to_owned())))
        .collect()
}

/// Body views discard edge port tags. Recover the authoritative named inputs
/// from the immediate parent's graph, using topo positions as view slots.
pub(super) fn nested<'a>(
    parent: &BoundBody,
    parent_scope: &'a BodyScope,
    call: &str,
    id: CompositionBodyId,
    child: &'a BoundBody,
    scope: &'a BodyScope,
) -> Vec<Crossing<'a>> {
    let graph = &parent.graph;
    let view = &parent_scope.view;
    let slot = |index| parent.topo_order.iter().position(|&node| node == index);
    let Some(call_idx) = graph.node_indices().find(|&idx| {
        matches!(
            &graph[idx], PlanNode::Composition {name, body, ..} if name == call && *body == id
        )
    }) else {
        return vec![];
    };
    let Some(call_slot) = slot(call_idx) else {
        return vec![];
    };
    let mut inputs = std::collections::BTreeMap::new();
    let mut consumers = std::collections::BTreeSet::new();
    for idx in graph.edge_indices() {
        let Some((from, to)) = graph.edge_endpoints(idx) else {
            continue;
        };
        let edge = &graph[idx];
        if to == call_idx
            && let Some(port) = edge.port.as_deref()
        {
            let producer = slot(from).filter(|_| {
                edge.producer_port.is_none()
                    && matches!(edge.dependency_type, DependencyType::Data)
                    && matches!(
                        graph[from],
                        PlanNode::Source { .. }
                            | PlanNode::Envelope { .. }
                            | PlanNode::Merge { .. }
                            | PlanNode::Aggregation { .. }
                            | PlanNode::Combine {
                                typed: Some(_),
                                combine_inputs: Some(_),
                                decomposed_from: None,
                                ..
                            }
                            | PlanNode::Transform {
                                resolved: Some(_),
                                ..
                            }
                    )
            });
            inputs
                .entry(port)
                .and_modify(|v| *v = None)
                .or_insert(producer);
        }
        if from == call_idx
            && edge.port.is_none()
            && edge.producer_port.is_none()
            && matches!(edge.dependency_type, DependencyType::Data)
            && valid_cull(&graph[to])
            && (!matches!(graph[to], PlanNode::Envelope { .. })
                || envelope_body(graph, to) == Some(from))
            && matches!(
                graph[to],
                PlanNode::Route { .. }
                    | PlanNode::Reshape { .. }
                    | PlanNode::Envelope { .. }
                    | PlanNode::Merge { .. }
                    | PlanNode::Aggregation { .. }
                    | PlanNode::Cull { .. }
                    | PlanNode::Transform {
                        resolved: Some(_),
                        ..
                    }
                    | PlanNode::Combine {
                        typed: Some(_),
                        combine_inputs: Some(_),
                        decomposed_from: None,
                        ..
                    }
            )
            && let Some(consumer) = slot(to)
        {
            consumers.insert(consumer);
        }
    }
    let parent_reads = verified_values(parent_scope);
    let mut crossings = Vec::new();
    for (port, fields) in &child.input_port_rows {
        let (Some(&Some(producer)), Some(&seed)) = (
            inputs.get(port.as_str()),
            scope.input_port_to_slot.get(port),
        ) else {
            continue;
        };
        let outer = &view.stages[producer];
        let inner = &scope.view.stages[seed];
        if inner.kind != StageKind::Source || inner.id != *port {
            continue;
        }
        for (field, _) in fields
            .fields()
            .chain(carried_input_fields(child, call, port))
        {
            if matches!(
                outer.kind,
                StageKind::Combine | StageKind::Aggregate | StageKind::Envelope
            ) && !parent_reads.contains(&(producer, field.name.as_ref()))
            {
                continue;
            }
            let (Some(from), Some(to)) = (row(outer, &field.name), row(inner, &field.name)) else {
                continue;
            };
            if !compatible_input(from, to)
                || (!fields.declared_map().contains_key(field) && from.ty != to.ty)
            {
                continue;
            }
            crossings.push(Crossing {
                direction: "input",
                kind: "copy",
                port,
                outer_stage: &outer.id,
                outer_field: &from.name,
                outer_type: from.ty.as_deref(),
                inner_stage: &inner.id,
                inner_field: &to.name,
                inner_type: to.ty.as_deref(),
            });
        }
    }
    if let Some(port) = caller_port(child, scope)
        && let Some(fields) = child.output_port_rows.get(port)
        && let Some(&terminal) = scope.output_port_to_slot.get(port)
        && let inner = &scope.view.stages[terminal]
        && matches!(
            inner.kind,
            StageKind::Source
                | StageKind::Cull
                | StageKind::Reshape
                | StageKind::Envelope
                | StageKind::Transform
                | StageKind::Combine
                | StageKind::Aggregate
                | StageKind::Merge
        )
    {
        let output = terminal_rows(scope, terminal);
        for edge in &view.field_edges {
            if edge.from_node != call_slot
                || !consumers.contains(&edge.to_node)
                || !fields
                    .field_names()
                    .any(|f| f.name.as_ref() == edge.from_field)
            {
                continue;
            }
            let outer = &view.stages[edge.to_node];
            let (Some(from), Some((original, to, kind))) =
                (output(&edge.from_field), body_link(view, edge))
            else {
                continue;
            };
            if from.ty.is_none()
                || from.ty != original.ty
                || to.ty.is_none()
                || (outer.kind == StageKind::Reshape
                    && !matches!(kind, "possible_copy" | "possible_derive")
                    && (kind != "copy" || from.ty != to.ty))
                || (outer.kind == StageKind::Aggregate && kind != "derive")
                || (matches!(
                    outer.kind,
                    StageKind::Route | StageKind::Cull | StageKind::Merge | StageKind::Envelope
                ) && (kind != "copy" || from.ty != to.ty))
            {
                continue;
            }
            crossings.push(Crossing {
                direction: "output",
                kind,
                port,
                outer_stage: &outer.id,
                outer_field: &to.name,
                outer_type: to.ty.as_deref(),
                inner_stage: &inner.id,
                inner_field: &from.name,
                inner_type: from.ty.as_deref(),
            });
        }
    }
    crossings.sort_unstable();
    crossings.dedup();
    crossings
}
