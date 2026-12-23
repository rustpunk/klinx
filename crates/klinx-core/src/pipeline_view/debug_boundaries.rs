//! Plan-local debugger metadata. A descriptor never grants access to inputs.
use clinker_plan::plan::{
    CompiledPlan,
    debugger::{ReplayEligibility, ReplayRequirement},
};
use serde::{Deserialize, Serialize};

/// A canonical authored selector and ordered ports. An unnamed port is distinct
/// from a stage with no ports. No values, expressions or plan-local IDs cross IPC.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DebugBoundary {
    pub calls: Vec<String>,
    pub stage: String,
    pub kind: String,
    pub inputs: Vec<Option<String>>,
    pub outputs: Vec<Option<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    batch_sources: Option<Vec<String>>,
    replay: Eligibility,
}

// Clinker supplies Serialize only. Mirror its closed vocabulary for the
// isolated worker reader so unsupported variants cannot become a grant.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", tag = "kind")]
enum Eligibility {
    ExactRecord,
    PreviewOnly {
        #[serde(with = "Requirement")]
        requirement: ReplayRequirement,
    },
    Unsupported {
        #[serde(with = "Requirement")]
        requirement: ReplayRequirement,
    },
}

#[derive(Serialize, Deserialize)]
#[serde(remote = "ReplayRequirement", rename_all = "snake_case")]
enum Requirement {
    VirtualInput,
    ExternalRead,
    IsolatedOutput,
    CompleteGroup,
    CompletePartition,
    FullInput,
    AllArms,
    NestedScope,
    Document,
    RunContext,
    Effect,
    UnverifiedFunction,
    Internal,
    IncompletePlan,
}

/// Project the complete invocation tree once, bounded independently of graph size.
/// An over-budget projection is unavailable as a whole, never a partial index.
pub fn project(plan: &CompiledPlan) -> Option<Vec<DebugBoundary>> {
    let boundaries = plan.debug_boundaries();
    let mut remaining = 8192usize;
    // Bound the extra ancestry walks, including unsuccessful attempts.
    let mut walks = 8192usize / boundaries.len().max(1);
    let mut result = Vec::new();
    for boundary in boundaries {
        let calls = boundary.address.call_path();
        remaining = remaining
            .checked_sub(1 + calls.len() + boundary.inputs.len() + boundary.outputs.len())?;
        let batch_sources =
            if walks > 0 && !calls.is_empty() && matches!(boundary.kind, "combine" | "merge") {
                walks -= 1;
                batch_sources(plan, &boundary.address)
            } else {
                None
            };
        remaining = remaining.checked_sub(batch_sources.as_ref().map_or(0, Vec::len))?;
        result.push(DebugBoundary {
            batch_sources,
            calls: calls.to_vec(),
            stage: boundary.address.node_name().to_owned(),
            kind: boundary.kind.to_owned(),
            inputs: boundary
                .inputs
                .iter()
                .map(|p| p.name.map(str::to_owned))
                .collect(),
            outputs: boundary
                .outputs
                .iter()
                .map(|p| p.name.map(str::to_owned))
                .collect(),
            replay: match boundary.replay {
                ReplayEligibility::ExactRecord => Eligibility::ExactRecord,
                ReplayEligibility::PreviewOnly(requirement) => {
                    Eligibility::PreviewOnly { requirement }
                }
                ReplayEligibility::Unsupported(requirement) => {
                    Eligibility::Unsupported { requirement }
                }
            },
        });
    }
    Some(result)
}

// These names permit setup only. The worker checks the exact source set,
// expression locality, call chain and actual assignments on every request.
fn batch_sources(
    plan: &CompiledPlan,
    address: &clinker_plan::config::composition::AuthoredNodeAddress,
) -> Option<Vec<String>> {
    let setup = plan.debug_batch_setup(address).ok()?;
    if setup.requires_partition() {
        return None;
    }
    let names = setup
        .sources()
        .take(9)
        .map(|source| source.node_name().to_owned())
        .collect::<Vec<_>>();
    (1..=8).contains(&names.len()).then_some(names)
}
