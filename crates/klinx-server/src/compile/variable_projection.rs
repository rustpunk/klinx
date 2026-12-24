//! Convert a single compiled plan into the value-free browser contract.
use clinker_lineage::{VariableRole, variable_lineage};
use clinker_plan::plan::{CompiledPlan, execution::PlanNode};
use klinx_api::{VariableImpact, VariableLineage, VariableRead};
use std::collections::BTreeSet;

fn role(value: VariableRole) -> klinx_api::VariableRole {
    match value {
        VariableRole::Value => klinx_api::VariableRole::Value,
        VariableRole::Control => klinx_api::VariableRole::Control,
    }
}

// Match the lineage query's escaped, invocation-qualified node names. Only
// planner metadata can identify a generated join step, never its spelling.
fn coverage(plan: &CompiledPlan, mut missing: BTreeSet<String>) -> Vec<String> {
    fn qualified(prefix: &str, name: &str) -> String {
        format!("{prefix}{}", name.replace('\\', "\\\\").replace('.', "\\."))
    }
    if !missing.is_empty() {
        let mut pending: Vec<_> = plan
            .dag()
            .graph
            .node_weights()
            .map(|n| (String::new(), n))
            .collect();
        while let Some((prefix, node)) = pending.pop() {
            match node {
                PlanNode::Combine {
                    decomposed_from: Some(parent),
                    ..
                } => {
                    if missing.remove(&qualified(&prefix, node.name())) {
                        missing.insert(qualified(&prefix, parent));
                    }
                }
                PlanNode::Composition { body, .. } => {
                    if let Some(inner) = plan.body_of(*body) {
                        let scope = qualified(&prefix, node.name()) + ".";
                        pending.extend(inner.graph.node_weights().map(|n| (scope.clone(), n)));
                    }
                }
                _ => {}
            }
        }
    }
    missing.into_iter().collect()
}

/// Preserve read order. Never truncate a snapshot and imply complete coverage.
pub fn project(plan: &CompiledPlan) -> Option<VariableLineage> {
    let evidence = variable_lineage(plan);
    let mut impacts = Vec::new();
    for (target, uses) in evidence.impacts {
        for usage in uses {
            impacts.push(VariableImpact {
                node: target.node.clone(),
                port: target.port.clone(),
                field: target.field.clone(),
                read: usage.read,
                role: role(usage.role),
                in_branch: usage.in_branch,
            });
        }
    }
    let lineage = VariableLineage {
        reads: evidence
            .reads
            .into_iter()
            .map(|read| VariableRead {
                key: read.key,
                node: read.node,
                slot: read.slot,
                start: read.span.start,
                end: read.span.end,
                field: read.field,
                role: role(read.role),
                in_branch: read.in_branch,
            })
            .collect(),
        impacts,
        incomplete: coverage(plan, evidence.incomplete),
    };
    lineage.has_valid_references().then_some(lineage)
}
