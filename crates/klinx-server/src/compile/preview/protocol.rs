//! Version tuple understood by the Klinx worker. Keep it explicit so a
//! Clinker upgrade cannot silently opt the host into a new artifact format.
use super::comparison::Problem;
use clinker_exec::preview::{BatchCapability, Versions};

pub(crate) const HOST: Versions = Versions {
    protocol: 1,
    display: 1,
    capsule: 3,
    frame: 3,
};

// A missing extension disables just the operation that needs it. Never
// downgrade a requested pause to an ordinary output-only run.
pub(super) fn require(
    available: &[BatchCapability],
    required: impl IntoIterator<Item = BatchCapability>,
) -> Result<(), Problem> {
    if required.into_iter().all(|class| available.contains(&class)) {
        Ok(())
    } else {
        Err(Problem::Unsupported)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use clinker_exec::preview::{BATCH_CAPABILITIES, BatchCapability::*, VERSIONS};

    #[test]
    fn worker_understands_the_linked_artifact_versions() {
        assert_eq!(HOST, VERSIONS);
    }

    #[test]
    fn a_missing_extension_refuses_only_the_dependent_workflow() {
        let read = [VirtualInputs, ConcatMerge, Outcomes];
        assert_eq!(require(&read, read), Ok(()));
        for extra in [
            BinaryHashCombine,
            ScopedCalls,
            CompletePartition,
            Replay,
            RetainedIngress,
            Downstream,
            DriverDestinations,
            JoinStops,
            FilteredJoinPairs,
            RetainedJoinMisses,
        ] {
            assert_eq!(
                require(&read, read.into_iter().chain([extra])),
                Err(Problem::Unsupported)
            );
            assert_eq!(
                require(BATCH_CAPABILITIES, read.into_iter().chain([extra])),
                Ok(())
            );
        }
    }
}
