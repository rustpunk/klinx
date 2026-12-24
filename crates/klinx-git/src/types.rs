//! Core types for git operations.
//!
//! Shared by the CLI backend and its callers.

use std::path::{Path, PathBuf};

/// A server-authorized repository identity. The service selects the origin
/// and rechecks access before each operation. Browser URLs are never accepted.
#[cfg(target_os = "linux")]
#[derive(Clone, Copy, Debug)]
pub enum HostedRepository<'a> {
    /// Fixed GitHub origin and verified owner/repository name.
    GitHub {
        /// Configured HTTPS origin, or the local provider fixture.
        origin: &'a str,
        /// Provider-confirmed repository name.
        full_name: &'a str,
    },
    /// Tangled uses the repository DID form for repository-scoped authorization.
    Tangled {
        /// Verified repository knot origin, subject to the transport allowlist.
        knot: &'a str,
        /// Repository identity, distinct from the account DID.
        repository_did: &'a str,
    },
}

/// Exact local branch or cached origin branch that can be opened locally.
#[cfg(target_os = "linux")]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BranchTarget {
    /// Branch name without the Git namespace or remote prefix.
    pub name: String,
    /// Full object ID at the time of discovery.
    pub target: String,
    /// True when the destination has no local branch and is cached under origin.
    pub remote: bool,
}

/// Review of the active pipeline and checkout-wide changes at a target commit.
#[cfg(target_os = "linux")]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Incoming {
    /// Full target commit ID.
    pub target: String,
    /// Commits reachable from local HEAD but absent from this specific target.
    pub ahead: usize,
    /// Commits reachable from the target but absent locally.
    pub behind: usize,
    /// Number of paths changed by a fast-forward, counting renames as two.
    pub files: usize,
    /// Patch for the selected YAML path only.
    pub diff: String,
    /// Unstaged modifications in the checkout. Filter through the authorized
    /// workspace catalog before displaying any of these paths.
    pub modified_yaml: Vec<String>,
    /// The review also found changes that cannot be opened as modified YAML.
    pub other_changes: bool,
    /// One of current, ahead, diverged, dirty, unavailable or ready.
    pub state: String,
}

/// Changes on either side of the index for the selected regular YAML only.
#[cfg(target_os = "linux")]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IndexReview {
    /// Exact regular stage-zero record, including mode, object ID and literal path.
    pub entry: String,
    /// HEAD to the selected index entry.
    pub staged: String,
    /// The selected index entry to the saved working file.
    pub unstaged: String,
}

/// Review state for a single tracked YAML in a private GitHub working copy.
#[cfg(target_os = "linux")]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PipelineStatus {
    /// Current local branch name.
    pub branch: String,
    /// Branch advertised as HEAD when cloning.
    pub default_branch: String,
    /// Full object ID reviewed by the user.
    pub head: String,
    /// Text patch for the exact selected path relative to HEAD.
    pub diff: String,
    /// Combined patch of publishable local commits relative to their first parent.
    pub pending_diff: String,
    /// Exact parent of the oldest publishable commit, used for the same patch and canvas.
    pub pending_base: Option<String>,
    /// Whether any path is staged in the shared index.
    pub staged: bool,
    /// Absent when the checkout index is clean or the entry cannot be reviewed.
    pub index_review: Option<IndexReview>,
    /// Exact selected entry eligible for staging when clean or safe unstaging
    /// when staged. The record stays inside the service.
    pub index_edit_entry: Option<String>,
    /// Number of commits not yet reachable via local origin tracking refs.
    pub ahead: usize,
    /// The reviewed changes can be committed without staging another file.
    pub can_commit: bool,
    /// All unpublished commits belong to this path and the selected YAML is clean.
    pub can_publish: bool,
}

/// One stash in the order returned by Git (newest first).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StashEntry {
    /// Full stash commit id. Reflog positions can change.
    pub id: String,
    pub index: usize,
    pub message: String,
}

/// Actions exposed by the stash controls.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StashAction {
    Apply,
    Pop,
    Drop,
}

impl StashAction {
    /// Git subcommand and display label.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Apply => "apply",
            Self::Pop => "pop",
            Self::Drop => "drop",
        }
    }
}

/// Bounded path-only review of an unmerged private checkout.
#[cfg(target_os = "linux")]
#[derive(Debug, PartialEq, Eq)]
pub struct UnmergedYaml {
    /// Up to twelve scoped, regular YAML paths, prioritizing the active file.
    pub paths: Vec<String>,
    /// At least one additional conflict is hidden or outside the listing limit.
    pub other: bool,
}

/// An unmerged index entry, including deleted or binary files with no visible markers.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConflictEntry {
    /// Relative to the repository root, even when the workspace is nested.
    pub path: PathBuf,
    /// Visible start markers. Zero does not establish resolution.
    pub conflict_count: usize,
    pub resolved: bool,
}

/// Git file status relative to HEAD.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FileStatus {
    /// Path relative to repo root.
    pub path: PathBuf,
    /// Status kind.
    pub status: StatusKind,
}

/// File status categories.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum StatusKind {
    Added,
    Modified,
    Deleted,
    Renamed,
    Untracked,
}

impl StatusKind {
    /// Single-letter indicator for tab badges.
    pub fn letter(self) -> &'static str {
        match self {
            Self::Added => "A",
            Self::Modified => "M",
            Self::Deleted => "D",
            Self::Renamed => "R",
            Self::Untracked => "U",
        }
    }

    /// CSS modifier suffix shared by UI surfaces that render git statuses.
    pub fn css_modifier(self) -> &'static str {
        match self {
            Self::Added => "added",
            Self::Modified => "modified",
            Self::Deleted => "deleted",
            Self::Renamed => "renamed",
            Self::Untracked => "untracked",
        }
    }
}

/// Find the git status for a file path in a changed-file list.
///
/// `git_files` contains paths relative to the git repository root. UI call
/// sites often have absolute workspace paths, and the workspace may be nested
/// below the repository root, so matching uses [`Path::ends_with`] to compare
/// whole path components without changing the git backend path semantics.
pub fn git_status_for_path(path: &Path, git_files: &[FileStatus]) -> Option<StatusKind> {
    git_files
        .iter()
        .find(|file| path.ends_with(&file.path))
        .map(|file| file.status)
}

/// Branch information.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BranchInfo {
    /// Branch name (e.g., "main", "feat/normalize").
    pub name: String,
    /// Whether this is the currently checked-out branch.
    pub is_current: bool,
    /// Commits ahead of upstream (0 if no upstream).
    pub ahead: usize,
    /// Commits behind upstream (0 if no upstream).
    pub behind: usize,
}

/// A single line of blame output.
#[derive(Clone, Debug)]
pub struct BlameLine {
    /// 1-based line number.
    pub line: usize,
    /// Author name.
    pub author: String,
    /// Author email.
    pub email: String,
    /// Commit hash (short).
    pub commit_id: String,
    /// Unix timestamp.
    pub timestamp: i64,
    /// Commit subject line.
    pub summary: String,
}

/// A path-scoped history entry. The object ID is the only revision selector.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct YamlRevision {
    /// Full commit object ID.
    pub oid: String,
    /// Committer timestamp in Unix seconds.
    pub committed_at: i64,
    /// Optional display label, limited to 120 characters.
    pub subject: Option<String>,
}

/// Committed line labels and their authorized history from one Git snapshot.
#[derive(Debug)]
pub struct YamlAttribution {
    /// Regular file revisions newest first.
    pub revisions: Vec<YamlRevision>,
    /// Index in revisions for each source line, absent outside the window.
    pub lines: Vec<Option<usize>>,
}

/// Commit metadata for log display.
#[derive(Clone, Debug)]
pub struct CommitInfo {
    /// Full commit hash.
    pub id: String,
    /// Author name.
    pub author: String,
    /// Author email.
    pub email: String,
    /// Unix timestamp.
    pub timestamp: i64,
    /// First line of commit message.
    pub subject: String,
    /// Remaining commit message body.
    pub body: Option<String>,
}

/// Summary of repository status for UI display.
#[derive(Clone, Debug, Default)]
pub struct RepoStatus {
    /// Current branch name.
    pub branch: String,
    /// Commits ahead of upstream.
    pub ahead: usize,
    /// Commits behind upstream.
    pub behind: usize,
    /// All file statuses.
    pub files: Vec<FileStatus>,
    /// Count of added files.
    pub added: usize,
    /// Count of modified files.
    pub modified: usize,
    /// Count of deleted files.
    pub deleted: usize,
    /// Count of untracked files.
    pub untracked: usize,
}

impl RepoStatus {
    /// Build summary counts from file list.
    pub fn from_files(branch: String, ahead: usize, behind: usize, files: Vec<FileStatus>) -> Self {
        let added = files
            .iter()
            .filter(|f| f.status == StatusKind::Added)
            .count();
        let modified = files
            .iter()
            .filter(|f| f.status == StatusKind::Modified)
            .count();
        let deleted = files
            .iter()
            .filter(|f| f.status == StatusKind::Deleted)
            .count();
        let untracked = files
            .iter()
            .filter(|f| f.status == StatusKind::Untracked)
            .count();

        Self {
            branch,
            ahead,
            behind,
            files,
            added,
            modified,
            deleted,
            untracked,
        }
    }

    /// Whether there are any changes (staged or unstaged).
    pub fn has_changes(&self) -> bool {
        !self.files.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn status_kind_css_modifier_matches_existing_selectors() {
        assert_eq!(StatusKind::Modified.css_modifier(), "modified");
        assert_eq!(StatusKind::Added.css_modifier(), "added");
        assert_eq!(StatusKind::Deleted.css_modifier(), "deleted");
        assert_eq!(StatusKind::Renamed.css_modifier(), "renamed");
        assert_eq!(StatusKind::Untracked.css_modifier(), "untracked");
    }

    #[test]
    fn git_status_for_path_matches_repo_relative_suffix() {
        let files = vec![
            FileStatus {
                path: PathBuf::from("examples/pipelines/customer_etl.yaml"),
                status: StatusKind::Modified,
            },
            FileStatus {
                path: PathBuf::from("examples/pipelines/new_pipe.yaml"),
                status: StatusKind::Untracked,
            },
        ];

        assert_eq!(
            git_status_for_path(
                Path::new("/home/me/repo/examples/pipelines/customer_etl.yaml"),
                &files,
            ),
            Some(StatusKind::Modified)
        );
        assert_eq!(
            git_status_for_path(
                Path::new("/home/me/repo/examples/pipelines/new_pipe.yaml"),
                &files
            ),
            Some(StatusKind::Untracked)
        );
        assert_eq!(
            git_status_for_path(
                Path::new("/home/me/repo/examples/pipelines/audit_join.yaml"),
                &files
            ),
            None
        );
    }

    #[test]
    fn git_status_for_path_compares_path_components() {
        let files = vec![FileStatus {
            path: PathBuf::from("examples/pipelines/customer_etl.yaml"),
            status: StatusKind::Modified,
        }];

        assert_eq!(
            git_status_for_path(
                Path::new("/home/me/repo/examples/other/customer_etl.yaml"),
                &files
            ),
            None
        );
    }

    #[test]
    fn git_status_for_path_matches_workspace_at_repo_root() {
        let files = vec![FileStatus {
            path: PathBuf::from("customer_etl.yaml"),
            status: StatusKind::Added,
        }];

        assert_eq!(
            git_status_for_path(Path::new("/ws/customer_etl.yaml"), &files),
            Some(StatusKind::Added)
        );
    }
}
