//! `GitOps` trait — unified interface for git operations.
//!
//! The CLI implementation uses the configured Git binary for all operations.

use std::path::Path;

use crate::types::*;

/// Error type for git operations.
#[derive(Debug, Clone)]
pub enum GitError {
    /// Repository not found at the given path.
    NoRepo(String),
    /// Git operation failed.
    Operation(String),
    /// CLI command failed.
    Cli(String),
}

impl std::fmt::Display for GitError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NoRepo(msg) => write!(f, "no git repository: {msg}"),
            Self::Operation(msg) => write!(f, "git error: {msg}"),
            Self::Cli(msg) => write!(f, "git cli error: {msg}"),
        }
    }
}

impl std::error::Error for GitError {}

/// Unified git operations trait.
pub trait GitOps: Send + Sync {
    /// Clone a previously authorized repository into a fresh absolute path
    /// below an operator-owned staging directory. The caller removes the staging
    /// directory on errors. Supply only the base64 portion of Basic authorization.
    #[cfg(target_os = "linux")]
    fn clone_hosted(
        repository: HostedRepository<'_>,
        destination: &Path,
        basic: &str,
    ) -> Result<Self, GitError>
    where
        Self: Sized;

    /// Verify a private repository's raw and effective fetch and push URLs
    /// against the authorized provider identity, without contacting the remote.
    #[cfg(target_os = "linux")]
    fn verify_hosted_origin(&self, repository: HostedRepository<'_>) -> Result<(), GitError>;

    /// List up to 1024 regular YAML paths from an unconflicted private index.
    /// The caller must still confine and validate each working file on read.
    #[cfg(target_os = "linux")]
    fn tracked_yaml_paths(&self) -> Result<Vec<String>, GitError> {
        self.tracked_yaml_paths_in(None)
    }

    /// Apply the optional literal repository folder before the catalog size limit.
    /// Files of channels and groups are left out, as a workspace can have
    /// thousands of them.
    #[cfg(target_os = "linux")]
    fn tracked_yaml_paths_in(&self, folder: Option<&str>) -> Result<Vec<String>, GitError>;

    /// Find tracked YAML modifications in a private checkout, including staged
    /// changes. Intersect with the authorized regular file catalog before display.
    #[cfg(target_os = "linux")]
    fn modified_yaml_paths_in(&self, folder: Option<&str>) -> Result<Vec<String>, GitError>;

    /// Detect unmerged entries checkout-wide. Only disclose regular YAML
    /// names under the authorized folder, without opening working files.
    #[cfg(target_os = "linux")]
    fn unmerged_yaml_in(
        &self,
        folder: Option<&str>,
        active: &Path,
    ) -> Result<Option<UnmergedYaml>, GitError>;

    /// Check one literal regular YAML entry without loading the entire index listing.
    #[cfg(target_os = "linux")]
    fn is_tracked_yaml(&self, path: &Path) -> Result<bool, GitError>;

    /// Read the attached branch and commit without generating a review patch.
    #[cfg(target_os = "linux")]
    fn pipeline_ref(&self) -> Result<(String, String), GitError>;

    /// Review one tracked YAML against HEAD on an exclusively held private checkout.
    #[cfg(target_os = "linux")]
    fn pipeline_status(&self, path: &Path) -> Result<PipelineStatus, GitError>;

    /// Read the selected private index YAML only if its stage-zero entry still
    /// matches the locked status review. Never resolve an object supplied by a client.
    #[cfg(target_os = "linux")]
    fn yaml_at_index(&self, path: &Path, entry: &str) -> Result<String, GitError>;

    /// Create a new local branch pointing at HEAD without replacing working files.
    #[cfg(target_os = "linux")]
    fn pipeline_branch(&self, name: &str) -> Result<(), GitError>;

    /// Commit one tracked YAML using the authenticated GitHub account identity.
    #[cfg(target_os = "linux")]
    fn pipeline_commit(
        &self,
        path: &Path,
        message: &str,
        login: &str,
        user_id: u64,
    ) -> Result<(), GitError>;

    /// Commit the selected YAML using the verified Tangled account DID for
    /// author and committer attribution. The caller must bind it to the session.
    #[cfg(target_os = "linux")]
    fn pipeline_commit_tangled(
        &self,
        path: &Path,
        message: &str,
        account_did: &str,
    ) -> Result<(), GitError>;

    /// Discover local and cached origin-only branches, including the active branch.
    #[cfg(target_os = "linux")]
    fn pipeline_branches(&self) -> Result<Vec<BranchTarget>, GitError>;

    /// Inspect the exact switch target and check checkout-wide eligibility.
    #[cfg(target_os = "linux")]
    fn review_switch(&self, path: &Path, destination: &BranchTarget) -> Result<Incoming, GitError>;

    /// Switch a clean private checkout after revalidating both branch identities.
    #[cfg(target_os = "linux")]
    fn switch_pipeline(
        &self,
        path: &Path,
        branch: &str,
        head: &str,
        destination: &BranchTarget,
    ) -> Result<(), GitError>;

    /// Create a new local branch directly at a reviewed tip in a clean checkout.
    #[cfg(target_os = "linux")]
    fn branch_pipeline_from(
        &self,
        path: &Path,
        branch: &str,
        head: &str,
        destination: &BranchTarget,
        name: &str,
    ) -> Result<(), GitError>;

    /// Fetch just the current branch into its private origin tracking ref.
    #[cfg(target_os = "linux")]
    fn fetch_pipeline(
        &self,
        repository: HostedRepository<'_>,
        basic: &str,
        branch: &str,
    ) -> Result<(), GitError>;

    /// Review the last fetched tip without changing the working copy.
    #[cfg(target_os = "linux")]
    fn pipeline_incoming(&self, path: &Path) -> Result<Incoming, GitError>;

    /// Fast-forward a clean checkout to the exact reviewed tracking revision.
    #[cfg(target_os = "linux")]
    fn pull_pipeline(
        &self,
        path: &Path,
        branch: &str,
        head: &str,
        target: &str,
    ) -> Result<(), GitError>;

    /// Publish the reviewed feature branch tip using a fresh authorized Basic credential.
    #[cfg(target_os = "linux")]
    fn push_pipeline(
        &self,
        repository: HostedRepository<'_>,
        basic: &str,
        path: &Path,
        branch: &str,
        head: &str,
    ) -> Result<(), GitError>;

    /// Compute repository status (branch, ahead/behind, file statuses).
    fn status(&self) -> Result<RepoStatus, GitError>;

    /// List all branches.
    fn branches(&self) -> Result<Vec<BranchInfo>, GitError>;

    /// Get the current branch name.
    fn current_branch(&self) -> Result<String, GitError>;

    /// Switch an existing branch only if the working tree is clean.
    fn switch_branch(&self, name: &str) -> Result<(), GitError>;

    /// Create and switch from HEAD, carrying current edits to the new branch.
    fn create_and_switch(&self, name: &str) -> Result<(), GitError>;

    /// List saved stashes in newest-first order.
    fn stashes(&self) -> Result<Vec<StashEntry>, GitError>;

    /// List regular working snapshots that changed this literal YAML in
    /// the twelve newest private checkout stashes. Never expose subjects.
    fn yaml_stashes(&self, path: &Path) -> Result<Vec<YamlRevision>, GitError>;

    /// Apply a supported action to the indexed stash.
    fn run_stash(&self, index: usize, action: StashAction) -> Result<(), GitError>;

    /// Enumerate unmerged files with repository-relative paths.
    fn conflicts(&self) -> Result<Vec<ConflictEntry>, GitError>;

    /// Read the current working copy of an unmerged text file.
    fn conflict_text(&self, path: &Path) -> Result<String, GitError>;

    /// Get commit log (most recent first).
    fn log(&self, max: usize) -> Result<Vec<CommitInfo>, GitError>;

    /// List up to `max` full commit IDs newest first on HEAD for a literal
    /// repository-relative YAML path. Return regular file postimages only,
    /// skipping deletions and never following renames. Inspect at most 128
    /// candidate changes and reject larger requested limits.
    fn yaml_history(&self, path: &Path, max: usize) -> Result<Vec<String>, GitError> {
        Ok(self
            .yaml_revisions(path, max, false)?
            .into_iter()
            .map(|r| r.oid)
            .collect())
    }

    /// Read the same bounded path history with committer times. Only request
    /// subjects for callers authorized to read repository-wide commit messages.
    fn yaml_revisions(
        &self,
        path: &Path,
        max: usize,
        include_subjects: bool,
    ) -> Result<Vec<YamlRevision>, GitError>;

    /// Read a regular UTF-8 YAML blob from a full commit ID without checkout.
    /// The path is literal and repo-relative. Reject blobs larger than `max_bytes`.
    fn yaml_at_commit(
        &self,
        commit: &str,
        path: &Path,
        max_bytes: usize,
    ) -> Result<String, GitError>;

    /// Map committed YAML lines to zero-based indices in the caller's permitted
    /// path history. Older lines have no label. Require exact HEAD bytes, at
    /// most 1 MiB and 20,000 lines, excluding the empty line after a final LF.
    fn yaml_attribution(
        &self,
        path: &Path,
        expected: &str,
        max: usize,
        include_subjects: bool,
    ) -> Result<YamlAttribution, GitError>;

    /// Get blame for a file.
    fn blame(&self, path: &Path) -> Result<Vec<BlameLine>, GitError>;

    // ── Write operations ────────────────────────────────────────────

    /// Stage files for commit.
    fn stage(&self, paths: &[&Path]) -> Result<(), GitError>;

    /// Unstage files.
    fn unstage(&self, paths: &[&Path]) -> Result<(), GitError>;

    /// Commit staged changes.
    fn commit(&self, message: &str) -> Result<CommitInfo, GitError>;

    /// Push to remote.
    fn push(&self) -> Result<String, GitError>;

    /// Pull from remote.
    fn pull(&self) -> Result<String, GitError>;

    /// Fetch from remote.
    fn fetch(&self) -> Result<String, GitError>;

    /// Get diff for a specific file.
    fn diff_file(&self, path: &Path) -> Result<String, GitError>;

    /// Stage all changed files.
    fn stage_all(&self) -> Result<(), GitError>;
}
