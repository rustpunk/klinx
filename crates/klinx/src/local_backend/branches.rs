//! Trusted desktop branch selection. Only the desktop can discover an
//! enclosing repository. A workspace protocol request cannot widen its root.

use super::LocalBackend;
use klinx_api::{Branch, GitOperation, GitRequest, GitResponse, WorkspaceBackend, WorkspaceId};
use klinx_git::{GitCliOps, GitOps};
use std::path::Path;
use std::sync::Arc;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct BranchSource {
    workspace: WorkspaceId,
    repository: WorkspaceId,
    current: String,
    revision: Arc<[u8]>,
}

pub(crate) struct BranchMenu {
    pub source: BranchSource,
    pub branches: Vec<Branch>,
}

fn discover(root: &Path) -> Result<(LocalBackend, BranchSource), String> {
    let workspace = LocalBackend::open(root).map_err(|e| e.to_string())?;
    let ops = GitCliOps::discover(&workspace.root).map_err(|e| e.to_string())?;
    let repository = LocalBackend::open(ops.root()).map_err(|e| e.to_string())?;
    let source = BranchSource {
        workspace: workspace.id,
        revision: ops
            .desktop_branch_revision()
            .map_err(|e| e.to_string())?
            .into(),
        repository: repository.id.clone(),
        current: ops.current_branch().map_err(|e| e.to_string())?,
    };
    Ok((repository, source))
}

fn list(repository: &LocalBackend) -> Result<Vec<Branch>, String> {
    match repository.git(&GitRequest {
        workspace: repository.id.clone(),
        operation: GitOperation::Branches,
    }) {
        Ok(GitResponse::Branches(branches)) => Ok(branches),
        _ => Err("Could not load local branches.".into()),
    }
}

impl BranchMenu {
    pub fn load(root: &Path) -> Result<Self, String> {
        let (repository, source) = discover(root)?;
        let branches = list(&repository)?;
        Ok(Self { source, branches })
    }
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub(crate) enum RemoteAction {
    Fetch,
    Pull,
    Push,
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub(crate) enum GitActivity {
    Checkout,
    PullRequest,
    Stash(klinx_api::StashAction),
    Commit { push: bool },
    Remote(RemoteAction),
}

impl GitActivity {
    pub fn label(self) -> &'static str {
        match self {
            Self::Commit { push: false } => "Committing…",
            Self::Commit { push: true } => "Committing and pushing…",
            Self::Stash(klinx_api::StashAction::Apply) => "Applying stash…",
            Self::Stash(klinx_api::StashAction::Pop) => "Popping stash…",
            Self::Stash(klinx_api::StashAction::Drop) => "Dropping stash…",
            Self::PullRequest => "Creating pull request…",
            Self::Checkout => "Changing branch…",
            Self::Remote(RemoteAction::Fetch) => "Fetching…",
            Self::Remote(RemoteAction::Pull) => "Pulling…",
            Self::Remote(RemoteAction::Push) => "Pushing…",
        }
    }

    pub fn changes_files(self) -> bool {
        matches!(
            self,
            Self::Stash(klinx_api::StashAction::Apply | klinx_api::StashAction::Pop)
                | Self::Commit { .. }
                | Self::Checkout
                | Self::Remote(RemoteAction::Pull)
        )
    }
}

/// A successful local commit must never be retried to recover a failed push.
#[derive(Debug)]
pub(crate) struct CommitResult {
    pub id: String,
    pub push_failed: bool,
}

impl BranchSource {
    fn read(&self, root: &Path, operation: GitOperation) -> Result<GitResponse, String> {
        let (repository, current) = discover(root)?;
        let changed = "Checkout changed. Refresh Git status.";
        if self != &current {
            return Err(changed.into());
        }
        let response = repository.git(&GitRequest {
            workspace: self.repository.clone(),
            operation,
        });
        if self != &discover(root)?.1 {
            return Err(changed.into());
        }
        response.map_err(|_| "Could not load Git data. Refresh status to retry.".into())
    }

    /// Only attribute lines when the editor and the working file agree.
    pub fn blame(
        &self,
        root: &Path,
        file: &Path,
        expected: [u8; 32],
    ) -> Result<Vec<klinx_api::BlameLine>, String> {
        let unavailable = "Blame unavailable";
        let workspace = LocalBackend::open(root).map_err(|_| unavailable)?;
        let document = workspace.document_id(file).map_err(|_| unavailable)?;
        let check = || -> Result<(), String> {
            let saved = workspace.read(&document).map_err(|_| unavailable)?;
            if crate::file_ops::compute_hash(&saved.text) != expected {
                return Err("File changed".into());
            }
            Ok(())
        };
        check()?;
        let (repository, source) = discover(root)?;
        if &source != self {
            return Err(unavailable.into());
        }
        let absolute = workspace.root.join(document.path.as_str());
        let path = repository
            .document_id(&absolute)
            .map_err(|_| unavailable)?
            .path;
        let GitResponse::Blame(lines) = self
            .read(root, GitOperation::Blame { path })
            .map_err(|_| unavailable)?
        else {
            return Err(unavailable.into());
        };
        check()?;
        Ok(lines)
    }

    pub fn conflicts(&self, root: &Path) -> Result<Vec<klinx_api::Conflict>, String> {
        match self.read(root, GitOperation::Conflicts)? {
            GitResponse::Conflicts(entries) => Ok(entries),
            _ => Err("Could not load conflicts.".into()),
        }
    }

    pub fn conflict_text(
        &self,
        root: &Path,
        path: klinx_api::WorkspacePath,
    ) -> Result<String, String> {
        match self.read(root, GitOperation::ConflictText { path }) {
            Ok(GitResponse::ConflictText(text)) => Ok(text),
            _ => Err("Conflict text unavailable. Check the current file and Git status.".into()),
        }
    }

    pub fn stashes(&self, root: &Path) -> Result<Vec<klinx_api::Stash>, String> {
        match self.read(root, GitOperation::Stashes)? {
            GitResponse::Stashes(entries) => Ok(entries),
            _ => Err("Could not load stashes.".into()),
        }
    }

    pub fn stash(
        &self,
        root: &Path,
        entry: klinx_api::Stash,
        action: klinx_api::StashAction,
    ) -> Result<String, String> {
        let (repository, current) = discover(root)?;
        if self != &current {
            return Err("Checkout changed. Review stashes again.".into());
        }
        match repository.git(&GitRequest {
            workspace: self.repository.clone(),
            operation: GitOperation::Stash {
                expected_id: entry.id,
                index: entry.index,
                action,
            },
        }) {
            Ok(GitResponse::Completed) => Ok(match action {
                klinx_api::StashAction::Apply => "Applied stash",
                klinx_api::StashAction::Pop => "Popped stash",
                klinx_api::StashAction::Drop => "Dropped stash",
            }
            .into()),
            Err(klinx_api::WorkspaceError::InvalidRequest) => {
                Err("Stash changed. Review the refreshed list.".into())
            }
            _ => {
                Err("Stash action not confirmed. Check files and conflicts before retrying.".into())
            }
        }
    }

    pub fn history(&self, root: &Path) -> Result<Vec<klinx_api::Commit>, String> {
        // The first record of the branch snapshot is empty for unborn HEAD.
        if self.revision.first() == Some(&0) && self == &discover(root)?.1 {
            return Ok(Vec::new());
        }
        match self.read(root, GitOperation::Log { limit: 30 })? {
            GitResponse::Log(entries) => Ok(entries),
            _ => Err("Could not load commit history.".into()),
        }
    }

    pub fn diff(&self, root: &Path, path: &Path) -> Result<String, String> {
        let path = super::workspace_path(path).map_err(|_| "Unsupported repository path.")?;
        match self.read(root, GitOperation::Diff { path })? {
            GitResponse::Diff(text) => Ok(text),
            _ => Err("Could not load the file diff.".into()),
        }
    }

    pub fn commit(
        &self,
        root: &Path,
        files: &[klinx_git::FileStatus],
        message: String,
        push: bool,
    ) -> Result<CommitResult, String> {
        if message.trim().is_empty() || message.contains('\0') {
            return Err("Enter a commit message.".into());
        }
        let (repository, current) = discover(root)?;
        if self != &current
            || files.is_empty()
            || repository
                .desktop_status()
                .is_none_or(|status| status.files != files)
        {
            return Err("The checkout changed. Review the file list before committing.".into());
        }
        let run = |operation| {
            repository.git(&GitRequest {
                workspace: self.repository.clone(),
                operation,
            })
        };
        // Staging everything would mark a conflicted file as resolved.
        match run(GitOperation::Conflicts) {
            Ok(GitResponse::Conflicts(entries))
                if entries.iter().all(|entry| entry.conflict_count == 0) => {}
            Ok(GitResponse::Conflicts(_)) => {
                return Err("Resolve the conflict markers before committing.".into());
            }
            _ => return Err("Could not check for conflicts. Check Git status.".into()),
        }
        if !matches!(run(GitOperation::StageAll), Ok(GitResponse::Completed)) {
            return Err("Could not stage changes. Check Git status.".into());
        }
        let Ok(GitResponse::Committed(info)) = run(GitOperation::Commit { message }) else {
            return Err(
                "Commit not confirmed. Check history and staged files before retrying.".into(),
            );
        };
        // Never push a different branch or a newer commit if the checkout
        // moved between the two explicit parts of Commit & Push.
        let push_failed = push
            && !(repository
                .desktop_status()
                .is_some_and(|s| s.branch == self.current)
                && matches!(run(GitOperation::Log{limit:1}),Ok(GitResponse::Log(log)) if log.first().is_some_and(|head|head.id==info.id))
                && matches!(run(GitOperation::Push), Ok(GitResponse::Completed)));
        Ok(CommitResult {
            id: info.id,
            push_failed,
        })
    }

    pub fn capture(root: &Path, branch: &str) -> Result<Self, String> {
        let (_, source) = discover(root)?;
        if source.current != branch {
            return Err("The branch changed. Refresh Git status.".into());
        }
        Ok(source)
    }

    pub fn remote(&self, root: &Path, action: RemoteAction) -> Result<String, String> {
        let (repository, current) = discover(root)?;
        if self != &current {
            return Err("The checkout changed. Review Git status before retrying.".into());
        }
        let (operation, label, hint) = match action {
            RemoteAction::Fetch => (
                GitOperation::Fetch,
                "Fetch",
                "Check remote access and connectivity.",
            ),
            RemoteAction::Pull => (
                GitOperation::Pull,
                "Pull",
                "Check the working tree, conflicts and upstream branch.",
            ),
            RemoteAction::Push => (
                GitOperation::Push,
                "Push",
                "Check the upstream branch and write access.",
            ),
        };
        match repository.git(&GitRequest {
            workspace: self.repository.clone(),
            operation,
        }) {
            Ok(GitResponse::Completed) => Ok(format!("{label} completed")),
            _ => Err(format!("{label} failed. {hint}")),
        }
    }

    /// Run one explicit action against the checkout from the displayed menu.
    pub fn apply(&self, root: &Path, name: String, create: bool) -> Result<(), String> {
        let (repository, current) = discover(root)?;
        if self != &current {
            return Err("The checkout changed. Reopen the branch list.".into());
        }
        let operation = if create {
            GitOperation::CreateBranch { name }
        } else {
            if !list(&repository)?
                .iter()
                .any(|b| b.name == name && !b.is_current)
            {
                return Err("The branch is no longer available. Reopen the branch list.".into());
            }
            if repository.desktop_status().is_some_and(|s| s.has_changes()) {
                return Err("Stash or commit changes before switching branches.".into());
            }
            GitOperation::Switch { branch: name }
        };
        match repository.git(&GitRequest {
            workspace: self.repository.clone(),
            operation,
        }) {
            Ok(GitResponse::Completed) => Ok(()),
            _ => Err("Branch change failed. Check the branch name and working tree.".into()),
        }
    }
}

/// A desktop-only review of origin. Never pass a remote URL to presentation
/// code because local Git configuration can include account information.
#[derive(Clone, PartialEq, Eq)]
pub(crate) struct PullRequestSource {
    source: BranchSource,
    origin: Option<blake3::Hash>,
    pub provider: klinx_git::ProviderKind,
    pub target: String,
}

impl BranchSource {
    pub fn branch_name(&self) -> &str {
        &self.current
    }

    pub fn pull_request_source(&self, root: &Path) -> Result<PullRequestSource, String> {
        let (repo, current) = discover(root)?;
        if self != &current {
            return Err("Checkout changed. Reopen Create PR.".into());
        }
        let remote = klinx_git::get_remote_url(&repo.root).ok();
        let provider = remote
            .as_deref()
            .map(klinx_git::detect_provider)
            .unwrap_or(klinx_git::ProviderKind::Unknown);
        let target = klinx_git::get_default_branch(&repo.root)
            .map_err(|_| "Could not determine the target branch.")?;
        Ok(PullRequestSource {
            source: current,
            origin: remote.map(|url| blake3::hash(url.as_bytes())),
            provider,
            target,
        })
    }
}

impl PullRequestSource {
    pub(super) fn validate(&self, root: &Path, params: &klinx_git::PrParams) -> Result<(), String> {
        if self.provider != klinx_git::ProviderKind::GitHub
            || params.source_branch != self.source.current
            || params.target_branch.trim().is_empty()
            || params.target_branch == params.source_branch
            || params.title.trim().is_empty()
        {
            return Err("Check the pull request title and branches.".into());
        }
        if self.source.pull_request_source(root)? != *self {
            return Err("Remote changed. Reopen Create PR.".into());
        }
        Ok(())
    }

    pub fn submit(
        &self,
        root: &Path,
        params: klinx_git::PrParams,
    ) -> Result<klinx_git::PrResult, String> {
        self.validate(root, &params)?;
        klinx_git::create_pr(root, &params, self.provider)
            .map_err(|_| "Pull request not confirmed. Check GitHub before retrying.".into())
    }
}
