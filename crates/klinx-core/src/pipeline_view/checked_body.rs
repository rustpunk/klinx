//! Checked draft traces must never present a same-name fallback as a join read.
use super::{BodyScope, FieldEdge, FieldEdgeKind, StageKind, derive_body_scope, field_lineage};
use clinker_plan::plan::{
    BoundBody, CompiledPlan,
    combine::CombineInput,
    execution::{DependencyType, PlanNode},
};
use std::collections::{BTreeSet, HashMap};

/// Identify the single body producer in a lowered Envelope. A wired header
/// must be a distinct, resolved input. Neither edge order nor column names
/// distinguish document metadata from record data.
pub fn envelope_body(
    graph: &petgraph::graph::DiGraph<PlanNode, clinker_plan::plan::execution::PlanEdge>,
    node: petgraph::graph::NodeIndex,
) -> Option<petgraph::graph::NodeIndex> {
    use petgraph::visit::EdgeRef;
    let PlanNode::Envelope {
        header_input,
        header_upstream,
        ..
    } = graph.node_weight(node)?
    else {
        return None;
    };
    if header_input.is_empty() != header_upstream.is_none() {
        return None;
    }
    let mut body = None;
    let mut header = None;
    for edge in graph.edges_directed(node, petgraph::Incoming) {
        if edge.weight().port.is_some()
            || !matches!(edge.weight().dependency_type, DependencyType::Data)
        {
            return None;
        }
        let slot = if Some(edge.source()) == *header_upstream {
            &mut header
        } else {
            &mut body
        };
        if slot.replace(edge.source()).is_some() {
            return None;
        }
    }
    if header != *header_upstream {
        return None;
    }
    body
}

/// Check that a Cull has distinct, unambiguous kept and removed port names.
pub fn valid_cull(node: &PlanNode) -> bool {
    let PlanNode::Cull { config, name, .. } = node else {
        return true;
    };
    let side = config.removed_to.as_str();
    !name.contains('.')
        && !side.is_empty()
        && side != "main"
        && !side.contains('.')
        && !side.chars().any(|c| c.is_whitespace() || c.is_control())
}

// A bare Cull edge denotes kept rows. Route always requires a named port.
fn branch_port<'a>(node: &PlanNode, port: Option<&'a str>) -> Option<&'a str> {
    match node {
        PlanNode::Cull { config, .. } if valid_cull(node) => {
            let port = port.unwrap_or("main");
            (port == "main" || port == config.removed_to).then_some(port)
        }
        PlanNode::Route { .. } => {
            port.filter(|p| node.output_ports().is_some_and(|names| names.contains(p)))
        }
        _ => None,
    }
}

/// The verified endpoints of one branch link in a checked composition.
pub struct BranchLink {
    /// Named producer output, including the implicit kept output of Cull.
    pub port: String,
    /// The unique receiving Combine input for this branch, if applicable.
    pub alias: Option<String>,
}

/// Project a checked contract, replacing incoming Combine links with explicit
/// typed emission reads. Predicate support does not supply a field's value.
/// The second result maps field edge indices to verified producer ports.
/// Parallel arms can read the same field on different branches.
pub fn derive_checked_body_scope(body: &BoundBody) -> (BodyScope, HashMap<usize, BranchLink>) {
    let mut ports = HashMap::new();
    let mut scope = derive_body_scope(body);
    let view = &mut scope.view;
    // The ordinary view collapses Route and Cull branches onto a single stage.
    // Restore the actual producer port before exposing a unary value link.
    // Combine can have parallel edges and is rebuilt per alias below.
    let mut kept = 0;
    view.field_edges.retain(|edge| {
        if matches!(
            view.stages[edge.to_node].kind,
            StageKind::Combine | StageKind::Merge
        ) {
            return false;
        }
        let from = body.topo_order[edge.from_node];
        let to = body.topo_order[edge.to_node];
        if let node @ (PlanNode::Route { .. } | PlanNode::Cull { .. }) = &body.graph[from] {
            let mut data = body
                .graph
                .edges_connecting(from, to)
                .filter(|e| matches!(e.weight().dependency_type, DependencyType::Data));
            let Some(port) = data
                .next()
                .and_then(|e| branch_port(node, e.weight().producer_port.as_deref()))
            else {
                return false;
            };
            if data.next().is_some() {
                return false;
            }
            ports.insert(
                kept,
                BranchLink {
                    port: port.to_owned(),
                    alias: None,
                },
            );
        }
        kept += 1;
        true
    });
    let slots: HashMap<_, _> = body
        .topo_order
        .iter()
        .enumerate()
        .map(|(slot, &idx)| (idx, slot))
        .collect();
    for (to, &idx) in body.topo_order.iter().enumerate() {
        let PlanNode::Combine {
            typed: Some(typed),
            combine_inputs: Some(inputs),
            decomposed_from: None,
            ..
        } = &body.graph[idx]
        else {
            continue;
        };
        let mut aliases = HashMap::new();

        for (alias, input) in inputs {
            let Some(&source) = body.name_to_idx.get(input.upstream_name.as_ref()) else {
                continue;
            };
            let Some(&slot) = slots.get(&source) else {
                continue;
            };
            let port = input.producer_port.as_deref();
            match &body.graph[source] {
                node @ (PlanNode::Route { .. } | PlanNode::Cull { .. }) => {
                    if branch_port(node, port).is_none() {
                        continue;
                    }
                }
                _ if port.is_some() => continue,
                _ => {}
            }
            // A nested call may supply an alias. Its field edges stay private
            // until the crossing check resolves the unique child output.
            if !body.graph.edges_connecting(source, idx).any(|edge| {
                edge.weight().producer_port.as_deref() == port
                    && matches!(edge.weight().dependency_type, DependencyType::Data)
            }) {
                continue;
            }
            aliases.insert(alias.as_str(), (slot, input));
        }

        for (edge, port) in emissions(view, to, &typed.program, &aliases) {
            let node = &body.graph[body.topo_order[edge.from_node]];
            if let Some(branch) = branch_port(node, port) {
                // Preserve the input name so the browser can check each arm
                // against the authored mapping, even for identical field names.
                let mut matching = aliases.iter().filter(|(_, (slot, input))| {
                    *slot == edge.from_node
                        && branch_port(node, input.producer_port.as_deref()) == Some(branch)
                });
                let Some((&alias, _)) = matching.next() else {
                    continue;
                };
                if matching.next().is_some() {
                    continue;
                }
                ports.insert(
                    view.field_edges.len(),
                    BranchLink {
                        port: branch.to_owned(),
                        alias: Some(alias.to_owned()),
                    },
                );
            }
            view.field_edges.push(edge);
        }
    }
    if view.stages.iter().any(|s| s.kind == StageKind::Merge) {
        checked_merges(body, view, &mut ports);
    }
    record_origins(body, &mut scope);
    (scope, ports)
}

// Absence of an incoming edge can also mean incomplete analysis. Only a
// unique typed assignment can establish an origin without a column input.
fn record_origins(body: &BoundBody, scope: &mut BodyScope) {
    use cxl::ast::{EmitTarget, Expr, Statement};
    let view = &scope.view;
    let incoming: BTreeSet<_> = view
        .field_edges
        .iter()
        // A filter selects rows. It supplies no operand to count(*) or a
        // literal assignment. Keep the edge for indirect lineage.
        .filter(|edge| edge.kind != FieldEdgeKind::Filter)
        .map(|edge| (edge.to_node, edge.to_field.as_str()))
        .collect();
    for (slot, &idx) in body.topo_order.iter().enumerate() {
        let (program, aggregate) = match &body.graph[idx] {
            PlanNode::Transform {
                resolved: Some(payload),
                ..
            } => (&payload.typed.program, false),
            PlanNode::Combine {
                typed: Some(typed),
                combine_inputs: Some(_),
                decomposed_from: None,
                ..
            } => (&typed.program, false),
            PlanNode::Aggregation { typed, .. } => (&typed.program, true),
            _ => continue,
        };
        let mut writes = HashMap::new();
        for statement in &program.statements {
            if let Statement::Emit {
                name,
                expr,
                target: EmitTarget::Field,
                ..
            } = statement
            {
                let origin = if aggregate {
                    matches!(expr, Expr::AggCall { name, args, .. }
                        if name.as_ref() == "count" && matches!(args.as_slice(), [Expr::Wildcard { .. }]))
                } else {
                    matches!(expr, Expr::Literal { .. })
                };
                writes
                    .entry(name.as_ref())
                    .and_modify(|unique| *unique = false)
                    .or_insert(origin);
            }
        }
        let fanned = field_lineage::emit_each_fanned_targets(program);
        let stage = &view.stages[slot];
        let types = unique_types(stage);
        for (index, field) in stage.fields.iter().enumerate() {
            let name = field.name.as_str();
            if writes.get(name) == Some(&true)
                && !name.starts_with(['$', '@'])
                && !name.is_empty()
                && !fanned.contains(name)
                && !incoming.contains(&(slot, name))
                && types.get(name).is_some_and(Option::is_some)
            {
                if aggregate {
                    scope.row_counts.insert((slot, index));
                } else {
                    scope.literal_fields.insert((slot, index));
                }
            }
        }
    }
}

// The ordinary view collapses parallel inputs and grades same-name fan-in
// approximate. Check each compiled Merge against its ordered body references,
// retaining a row only if every actual input can supply that exact type.
fn checked_merges(
    body: &BoundBody,
    view: &mut super::PipelineView,
    ports: &mut HashMap<usize, BranchLink>,
) {
    use super::Precision;
    let slots: HashMap<_, _> = body
        .topo_order
        .iter()
        .enumerate()
        .map(|(i, &idx)| (idx, i))
        .collect();
    let mut incoming = HashMap::<_, Vec<_>>::new();
    for index in body.graph.edge_indices() {
        let Some((from, to)) = body.graph.edge_endpoints(index) else {
            continue;
        };
        if matches!(body.graph[to], PlanNode::Merge { .. }) {
            incoming
                .entry(to)
                .or_default()
                .push((from, &body.graph[index]));
        }
    }
    for (to, &idx) in body.topo_order.iter().enumerate() {
        let PlanNode::Merge {
            name, input_order, ..
        } = &body.graph[idx]
        else {
            continue;
        };
        let (before, rest) = view.stages.split_at_mut(to);
        let target = &mut rest[0];
        let edges = incoming.remove(&idx).unwrap_or_default();
        let mut expected: BTreeSet<_> = input_order.iter().cloned().collect();
        let mut seen = BTreeSet::new();
        let producers = (edges.len() >= 2
            && edges.len() == input_order.len()
            && expected.len() == edges.len()
            && body.node_input_refs.get(name) == Some(input_order))
        .then(|| {
            edges
                .into_iter()
                .map(|(from, edge)| {
                    let slot = *slots.get(&from)?;
                    let source = before.get(slot)?;
                    if edge.port.is_some() || !matches!(edge.dependency_type, DependencyType::Data)
                    {
                        return None;
                    }
                    let raw = edge.producer_port.as_deref();
                    let node = &body.graph[from];
                    let port = match node {
                        PlanNode::Route { .. } | PlanNode::Cull { .. } => {
                            Some(branch_port(node, raw)?)
                        }
                        PlanNode::Source { .. }
                        | PlanNode::Composition { .. }
                        | PlanNode::Merge { .. }
                        | PlanNode::Transform {
                            resolved: Some(_), ..
                        }
                        | PlanNode::Aggregation { .. }
                        | PlanNode::Combine {
                            typed: Some(_),
                            decomposed_from: None,
                            ..
                        } if raw.is_none() => None,
                        _ => return None,
                    };
                    let key =
                        raw.map_or_else(|| source.id.clone(), |p| format!("{}.{p}", source.id));
                    (expected.remove(&key) && seen.insert((slot, port))).then_some((slot, port))
                })
                .collect::<Option<Vec<_>>>()
        })
        .flatten();
        // Intersect indexed rows once per input. A duplicate field is
        // ambiguous even if both occurrences carry the same type.
        let mut eligible = unique_types(target);
        if let Some(inputs) = &producers {
            for &(slot, _) in inputs {
                let types = unique_types(&before[slot]);
                eligible.retain(|field, ty| ty.is_some() && types.get(field) == Some(ty));
            }
        }
        for field in &mut target.fields {
            let exact = field.lineage_precision != Precision::Unknown;
            field.lineage_precision = Precision::Unknown;
            let Some(inputs) = &producers else { continue };
            if !exact || !eligible.contains_key(&field.name) || field.name.starts_with('$') {
                continue;
            }
            field.lineage_precision = Precision::Exact;
            for &(from, port) in inputs {
                if let Some(p) = port {
                    ports.insert(
                        view.field_edges.len(),
                        BranchLink {
                            port: p.to_owned(),
                            alias: None,
                        },
                    );
                }
                view.field_edges.push(FieldEdge::carry(
                    from,
                    field.name.clone(),
                    to,
                    field.name.clone(),
                    FieldEdgeKind::Passthrough,
                ));
            }
        }
    }
}

fn unique_types(stage: &super::StageView) -> HashMap<String, Option<String>> {
    let mut types = HashMap::new();
    for row in &stage.fields {
        let ty = row
            .ty
            .clone()
            .filter(|_| row.lineage_precision == super::Precision::Exact);
        types
            .entry(row.name.clone())
            .and_modify(|t| *t = None)
            .or_insert(ty);
    }
    types
}

/// Project only explicit reads of caller joins. A decomposed join retains
/// the original aliases in the terminal program, distributed across steps.
pub fn checked_caller_joins<'a>(
    plan: &'a CompiledPlan,
    view: &super::PipelineView,
) -> Vec<(FieldEdge, Option<&'a str>)> {
    use clinker_plan::config::{PipelineNode, node_header::NodeInput};
    let graph = &plan.dag().graph;
    let nodes: HashMap<_, _> = graph.node_indices().map(|i| (graph[i].name(), i)).collect();
    let slots: HashMap<_, _> = view
        .stages
        .iter()
        .enumerate()
        .map(|(i, s)| (s.id.as_str(), i))
        .collect();
    let mut result = Vec::new();
    'join: for idx in graph.node_indices() {
        let PlanNode::Combine {
            typed: Some(typed),
            decomposed_from,
            ..
        } = &graph[idx]
        else {
            continue;
        };
        let name = decomposed_from.as_deref().unwrap_or(graph[idx].name());
        let Some(&to) = slots.get(name) else { continue };
        let PipelineNode::Combine { header, .. } = &plan.config().nodes[to].value else {
            continue;
        };
        let mut aliases = HashMap::new();
        let mut pending = vec![idx];
        let mut seen = BTreeSet::new();
        while let Some(step) = pending.pop() {
            if !seen.insert(step) {
                continue 'join;
            }
            let PlanNode::Combine {
                combine_inputs: Some(inputs),
                ..
            } = &graph[step]
            else {
                continue 'join;
            };
            for (alias, input) in inputs {
                let upstream: &str = &input.upstream_name;
                let Some(&source) = nodes.get(upstream) else {
                    continue 'join;
                };
                let port = input.producer_port.as_deref();
                if !graph.edges_connecting(source, step).any(|edge| {
                    edge.weight().producer_port.as_deref() == port
                        && matches!(edge.weight().dependency_type, DependencyType::Data)
                }) {
                    continue 'join;
                }
                if let PlanNode::Combine {
                    decomposed_from: Some(parent),
                    typed: None,
                    ..
                } = &graph[source]
                    && parent == name
                    && port.is_none()
                {
                    pending.push(source);
                    continue;
                }
                let Some(written) = header.input.get(alias) else {
                    continue 'join;
                };
                let expected = match &written.value {
                    NodeInput::Single(n) => (n.as_str(), None),
                    NodeInput::Port { node, port } => (node.as_str(), Some(port.as_str())),
                };
                let Some(&slot) = slots.get(upstream) else {
                    continue 'join;
                };
                if expected != (upstream, port)
                    || aliases.insert(alias.as_str(), (slot, input)).is_some()
                {
                    continue 'join;
                }
            }
        }
        if aliases.len() == header.input.len() {
            result.extend(emissions(view, to, &typed.program, &aliases));
        }
    }
    result
}

fn emissions<'a>(
    view: &super::PipelineView,
    to: usize,
    program: &cxl::ast::Program,
    aliases: &HashMap<&str, (usize, &'a CombineInput)>,
) -> Vec<(FieldEdge, Option<&'a str>)> {
    let mut result = Vec::new();
    let columns: Vec<_> = aliases
        .values()
        .flat_map(|(slot, _)| view.stages[*slot].fields.iter().map(|row| row.name.clone()))
        .collect();

    let copies = field_lineage::emit_copy_targets(program, &columns);
    let fanned = field_lineage::emit_each_fanned_targets(program);
    // A carry remains visible when this same input is also calculated
    // with. A matching name on the other side of a join is unrelated.
    let mut carries = BTreeSet::new();
    let mut accessed = BTreeSet::new();
    for (target, reads) in field_lineage::emit_supports(program) {
        if fanned.contains(&target)
            || !view.stages[to]
                .fields
                .iter()
                .any(|r| r.name == target && r.ty.is_some())
        {
            continue;
        }
        // Reject a whole expression if any contributor cannot be anchored.
        let Some(sources) = reads
            .iter()
            .map(|read| {
                let (alias, field) = read.split_once('.')?;
                let &(slot, input) = aliases.get(alias)?;
                if field.contains('.')
                    || !input
                        .row
                        .field_names()
                        .any(|name| name.name.as_ref() == field)
                    || !view.stages[slot]
                        .fields
                        .iter()
                        .any(|r| r.name == field && r.ty.is_some())
                {
                    return None;
                }
                Some((slot, input.producer_port.as_deref(), field))
            })
            .collect::<Option<BTreeSet<_>>>()
        else {
            continue;
        };
        for (from, port, field) in sources {
            if copies.contains(&target) && field == target {
                carries.insert((from, port, target.clone()));
            } else {
                accessed.insert((from, port, field.to_owned()));
                result.push((
                    FieldEdge::derive(from, field.into(), to, target.clone(), false),
                    port,
                ));
            }
        }
    }
    for input in carries {
        let kind = if accessed.contains(&input) {
            FieldEdgeKind::Access
        } else {
            FieldEdgeKind::Passthrough
        };
        let (from, port, field) = input;
        result.push((FieldEdge::carry(from, field.clone(), to, field, kind), port));
    }
    result
}
