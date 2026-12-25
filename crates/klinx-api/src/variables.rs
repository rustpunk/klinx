//! Static authoring evidence scoped to a single compile response.
//! The envelope owns document, engine, channel, revision and content identity.

use serde::{Deserialize, Serialize};

/// Preserve the existing graph wire shape when the compiler has no read query.
/// Only a present, complete query can establish that a variable is unused.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct AuthoringView<Graph> {
    #[serde(flatten)]
    pub graph: Graph,
    /// Equality evidence for resolved rule slots within one document.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rule_expressions: Option<RuleExpressions>,
    /// The worker read a standalone contract without resolving a caller.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub authored_composition: bool,
    /// The graph describes the authored pipeline without plan validation.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub authored_pipeline: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub variable_lineage: Option<VariableLineage>,
    /// Only present after the selected overlay was applied successfully.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub channel_provenance: Option<ChannelProvenance>,
}

/// Compare opaque IDs only within the same scope. Stages follow the
/// compiled rule order. Expressions and their values stay in the worker.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RuleExpressions {
    pub scope: String,
    pub stages: std::collections::BTreeMap<String, Vec<RuleSlots>>,
}

/// Predicate and assignment IDs, separated by the row they affect.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RuleSlots {
    pub condition: String,
    pub mutate: std::collections::BTreeMap<String, String>,
    pub overrides: std::collections::BTreeMap<String, String>,
}

/// A value supplies a result. A control affects the choice or participation.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum VariableRole {
    Value,
    Control,
}

/// A direct occurrence in a decoded CXL slot. The half-open byte range
/// refers to UTF-8 in that slot, never to a position in the YAML file.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct VariableRead {
    pub key: String,
    pub node: String,
    pub slot: String,
    pub start: u32,
    pub end: u32,
    pub field: Option<String>,
    pub role: VariableRole,
    pub in_branch: bool,
}

/// A field or step dependent on a read from this graph. Its role may change
/// through a local binding. A named port is part of the destination identity.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct VariableImpact {
    pub node: String,
    pub port: Option<String>,
    pub field: Option<String>,
    pub read: usize,
    pub role: VariableRole,
    pub in_branch: bool,
}

/// Per-plan evidence without defaults, effective values or runtime state.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct VariableLineage {
    pub reads: Vec<VariableRead>,
    pub impacts: Vec<VariableImpact>,
    pub incomplete: Vec<String>,
}

impl VariableLineage {
    /// Check snapshot-local references and the browser's evidence budget.
    /// The consumer also checks declarations, node identities and source bytes.
    pub fn has_valid_references(&self) -> bool {
        self.reads.len() <= 4096
            && self.impacts.len() <= 16384
            && self.incomplete.len() <= 4096
            && self.reads.iter().all(|read| {
                !read.key.is_empty()
                    && read.end.checked_sub(read.start).map(|n| n as usize)
                        == Some("$vars.".len() + read.key.len())
            })
            && self
                .impacts
                .iter()
                .all(|usage| usage.read < self.reads.len())
    }
}

/// Accepted winning layers for declared static variables, never their values.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ChannelProvenance {
    pub channel: String,
    /// The groups that apply to it, from the lowest precedence.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub groups: Vec<String>,
    pub overrides: Vec<VariableOverride>,
    /// Variables that the channel sets for this pipeline alone, though the
    /// pipeline has none of that name. The engine passes over them.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub unknown: Vec<String>,
}

/// Origin of one accepted override. Source is the group name or channel ID.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct VariableOverride {
    pub key: String,
    pub layer: OverrideLayer,
    pub source: String,
}

/// Resolution layers supported by the channel-aware authoring query.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum OverrideLayer {
    Group,
    Channel,
    Target,
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn channel_origins_are_explicit_and_value_free() {
        let mut view = AuthoringView {
            graph: json!({"nodes":[]}),
            rule_expressions: None,
            authored_composition: false,
            authored_pipeline: false,
            variable_lineage: None,
            channel_provenance: None,
        };
        assert_eq!(serde_json::to_value(&view).unwrap(), view.graph);
        let mut report = json!({"channel":"west","overrides":[
            {"key":"threshold","layer":"group","source":"priority"}
        ]});
        view.channel_provenance = Some(serde_json::from_value(report.clone()).unwrap());
        assert_eq!(
            serde_json::to_value(&view).unwrap()["channel_provenance"],
            report
        );
        report["overrides"][0]["value"] = json!(123);
        assert!(serde_json::from_value::<ChannelProvenance>(report).is_err());
    }
}
