//! Equality within an authorized document. A fresh server or export gets a
//! different scope, so unrelated snapshots cannot masquerade as rule edits.
use clinker_plan::plan::{CompiledPlan, execution::PlanNode};
use klinx_api::{DocumentId, RuleExpressions, RuleSlots, WorkspaceError};
use std::sync::OnceLock;

pub(super) fn document_key(document: &DocumentId) -> Result<[u8; 32], WorkspaceError> {
    static ROOT: OnceLock<Option<[u8; 32]>> = OnceLock::new();
    let key = ROOT
        .get_or_init(|| {
            let mut bytes = [0; 32];
            crate::crypto::random(&mut bytes)?;
            Some(bytes)
        })
        .as_ref()
        .ok_or(WorkspaceError::Unavailable)?;
    let id = serde_json::to_vec(document).map_err(|_| WorkspaceError::Unavailable)?;
    Ok(*blake3::keyed_hash(key, &id).as_bytes())
}

pub(super) fn project(plan: &CompiledPlan, key: &[u8; 32]) -> Option<RuleExpressions> {
    project_nodes(plan.dag().graph.node_weights(), key)
}

// A reused definition can have different bindings in each invocation.
// Never correlate expressions across caller paths, contracts or aliases.
pub(super) fn imported(
    body: &clinker_plan::plan::composition_body::BoundBody,
    document: &DocumentId,
    chain: &[String],
    root_key: &[u8; 32],
) -> Result<RuleExpressions, WorkspaceError> {
    let identity = serde_json::to_vec(&("import-v1", document, chain))
        .map_err(|_| WorkspaceError::Unavailable)?;
    let key = blake3::keyed_hash(root_key, &identity);
    project_nodes(body.graph.node_weights(), key.as_bytes()).ok_or(WorkspaceError::InvalidRequest)
}

fn project_nodes<'a>(
    nodes: impl Iterator<Item = &'a PlanNode>,
    key: &[u8; 32],
) -> Option<RuleExpressions> {
    let mut stages = std::collections::BTreeMap::new();
    for node in nodes {
        let slot = |rule: &str, action: &str, field: &str, source: &str| {
            let mut hash = blake3::Hasher::new_keyed(key);
            for part in [node.name(), rule, action, field, source.trim()] {
                hash.update(&(part.len() as u64).to_le_bytes());
                hash.update(part.as_bytes());
            }
            hash.finalize().to_hex().to_string()
        };
        let rules = match node {
            PlanNode::Cull { config, .. } => config
                .rules
                .iter()
                .map(|r| RuleSlots {
                    condition: slot(&r.name, "drop", "", &r.drop_group_when.source),
                    mutate: Default::default(),
                    overrides: Default::default(),
                })
                .collect(),
            PlanNode::Reshape { config, .. } => config
                .rules
                .iter()
                .map(|r| RuleSlots {
                    condition: slot(&r.name, "when", "", &r.when.source),
                    mutate: r
                        .mutate
                        .iter()
                        .flat_map(|m| &m.set)
                        .map(|(field, expr)| {
                            (field.clone(), slot(&r.name, "mutate", field, &expr.source))
                        })
                        .collect(),
                    overrides: r
                        .synthesize
                        .iter()
                        .flat_map(|s| &s.overrides)
                        .map(|(field, expr)| {
                            (
                                field.clone(),
                                slot(&r.name, "override", field, &expr.source),
                            )
                        })
                        .collect(),
                })
                .collect(),
            _ => continue,
        };
        stages.insert(node.name().to_owned(), rules);
    }
    (!stages.is_empty()).then(|| RuleExpressions {
        scope: blake3::keyed_hash(key, b"rule-expression-scope-v1")
            .to_hex()
            .to_string(),
        stages,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use klinx_api::{WorkspaceId, WorkspacePath};

    #[test]
    fn scope_tracks_the_authorized_workspace_and_path() {
        let mut doc = DocumentId {
            workspace: WorkspaceId("one".into()),
            path: WorkspacePath::try_from("orders.yaml").unwrap(),
        };
        let original = document_key(&doc).unwrap();
        assert!(original == document_key(&doc).unwrap());
        doc.workspace = WorkspaceId("two".into());
        assert!(original != document_key(&doc).unwrap());
        doc.workspace = WorkspaceId("one".into());
        doc.path = WorkspacePath::try_from("invoices.yaml").unwrap();
        assert!(original != document_key(&doc).unwrap());
    }
}
