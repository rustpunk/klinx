//! Resolve a call by its path through one compiled pipeline. A body ID is local
//! to that plan, and a signature can be used by several different calls.

use clinker_plan::plan::{BoundBody, CompiledPlan, CompositionBodyId, execution::PlanNode};

/// Resolve a nonempty root-to-leaf path using only the selected instance's
/// direct children. Never look up a missing call in a sibling body. The
/// returned ID must not be reused after recompilation.
pub fn resolve<'plan>(
    plan: &'plan CompiledPlan,
    path: &[&str],
) -> Option<(CompositionBodyId, &'plan BoundBody)> {
    let mut graph = &plan.dag().graph;
    let mut selected = None;
    for &segment in path {
        let mut matches = graph.node_weights().filter(|node| node.name() == segment);
        let PlanNode::Composition { body: id, .. } = matches.next()? else {
            return None;
        };
        if matches.next().is_some() || *id == CompositionBodyId::SENTINEL {
            return None;
        }
        let body = plan.body_of(*id)?;
        if body.body_scope != (*id).into() {
            return None;
        }
        selected = Some((*id, body));
        graph = &body.graph;
    }
    selected
}
