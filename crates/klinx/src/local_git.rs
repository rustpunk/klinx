//! Convert the desktop CLI backend's repository-relative results to workspace messages.

use std::path::Path;

use klinx_api::{self as api, GitOperation, GitResponse, WorkspaceError, WorkspacePath};
use klinx_git::{self as git, GitCliOps, GitOps};

/// The caller must authorize the entire repository before invoking this adapter.
/// Opening a local checkout reads its current status. Remote acquisition and
/// credential handling belong to the hosted backend.
pub(crate) fn execute(
    ops: &GitCliOps,
    request: &GitOperation,
) -> Result<GitResponse, WorkspaceError> {
    match request {
        GitOperation::Open | GitOperation::Status => {
            return status(local(ops.status())?).map(GitResponse::Status);
        }
        GitOperation::Branches => {
            let branches = local(ops.branches())?
                .into_iter()
                .map(|b| branch(b.name, b.is_current, b.ahead, b.behind))
                .collect::<Result<_, _>>()?;
            return Ok(GitResponse::Branches(branches));
        }
        GitOperation::Switch { branch } => local(ops.switch_branch(branch_name(branch)?))?,
        GitOperation::CreateBranch { name } => local(ops.create_and_switch(branch_name(name)?))?,
        GitOperation::Log { limit } => {
            if *limit == 0 {
                return Err(WorkspaceError::InvalidRequest);
            }
            let log = local(ops.log(*limit as usize))?;
            return Ok(GitResponse::Log(log.into_iter().map(commit).collect()));
        }
        GitOperation::YamlAtCommit { commit, path } => {
            return local(ops.yaml_at_commit(commit, Path::new(path.as_str()), 1024 * 1024))
                .map(GitResponse::YamlAtCommit);
        }
        GitOperation::Blame { path } => {
            let lines = local(ops.blame(Path::new(path.as_str())))?
                .into_iter()
                .map(|entry| {
                    Ok(api::BlameLine {
                        line: count(entry.line)?,
                        commit_id: entry.commit_id,
                        author: entry.author,
                        email: entry.email,
                        timestamp: entry.timestamp,
                        summary: entry.summary,
                    })
                })
                .collect::<Result<_, WorkspaceError>>()?;
            return Ok(GitResponse::Blame(lines));
        }
        GitOperation::Diff { path } => {
            return local(ops.diff_file(Path::new(path.as_str()))).map(GitResponse::Diff);
        }
        GitOperation::Stage { paths } => local(ops.stage(&selection(paths)?))?,
        GitOperation::Unstage { paths } => local(ops.unstage(&selection(paths)?))?,
        GitOperation::StageAll => local(ops.stage_all())?,
        GitOperation::Commit { message } => {
            return local(ops.commit(commit_message(message)?))
                .map(|info| GitResponse::Committed(commit(info)));
        }
        GitOperation::Fetch => {
            local(ops.fetch())?;
        }
        GitOperation::Pull => {
            local(ops.pull())?;
        }
        GitOperation::Push => {
            local(ops.push())?;
        }
        GitOperation::Conflicts => {
            let paths = local(ops.conflicts())?
                .into_iter()
                .map(|entry| {
                    Ok(api::Conflict {
                        path: relative(&entry.path)?,
                        conflict_count: count(entry.conflict_count)?,
                    })
                })
                .collect::<Result<_, _>>()?;
            return Ok(GitResponse::Conflicts(paths));
        }
        GitOperation::ConflictText { path } => {
            return local(ops.conflict_text(Path::new(path.as_str())))
                .map(GitResponse::ConflictText);
        }
        GitOperation::Stashes => {
            let entries = local(ops.stashes())?
                .into_iter()
                .map(|entry| {
                    Ok(api::Stash {
                        id: entry.id,
                        index: count(entry.index)?,
                        message: entry.message,
                    })
                })
                .collect::<Result<_, WorkspaceError>>()?;
            return Ok(GitResponse::Stashes(entries));
        }
        GitOperation::Stash {
            expected_id,
            index,
            action,
        } => {
            if local(ops.stashes())?
                .get(*index as usize)
                .is_none_or(|entry| &entry.id != expected_id)
            {
                return Err(WorkspaceError::InvalidRequest);
            }
            let action = match action {
                api::StashAction::Apply => git::StashAction::Apply,
                api::StashAction::Pop => git::StashAction::Pop,
                api::StashAction::Drop => git::StashAction::Drop,
            };
            local(ops.run_stash(*index as usize, action))?;
        }
    }
    Ok(GitResponse::Completed)
}

fn selection(paths: &[WorkspacePath]) -> Result<Vec<&Path>, WorkspaceError> {
    if paths.is_empty() {
        return Err(WorkspaceError::InvalidRequest);
    }
    Ok(paths.iter().map(|path| Path::new(path.as_str())).collect())
}

fn commit_message(message: &str) -> Result<&str, WorkspaceError> {
    if message.trim().is_empty() || message.contains('\0') {
        return Err(WorkspaceError::InvalidRequest);
    }
    Ok(message)
}

fn branch_name(name: &str) -> Result<&str, WorkspaceError> {
    if name.trim().is_empty() || name.starts_with('-') || name.contains('\0') {
        return Err(WorkspaceError::InvalidRequest);
    }
    Ok(name)
}

// Error payloads can include credentials, remote addresses or host paths.
fn local<T>(result: Result<T, git::GitError>) -> Result<T, WorkspaceError> {
    result.map_err(|error| match error {
        git::GitError::NoRepo(_) => WorkspaceError::NotFound,
        git::GitError::Cli(_) | git::GitError::Operation(_) => WorkspaceError::Unavailable,
    })
}

fn relative(path: &Path) -> Result<WorkspacePath, WorkspaceError> {
    WorkspacePath::try_from(path.to_str().ok_or(WorkspaceError::InvalidPath)?)
}

fn count(n: usize) -> Result<u32, WorkspaceError> {
    u32::try_from(n).map_err(|_| WorkspaceError::Unavailable)
}

fn branch(
    name: String,
    is_current: bool,
    ahead: usize,
    behind: usize,
) -> Result<api::Branch, WorkspaceError> {
    Ok(api::Branch {
        name,
        is_current,
        ahead: count(ahead)?,
        behind: count(behind)?,
    })
}

fn status(repo: git::RepoStatus) -> Result<api::RepoStatus, WorkspaceError> {
    let current = branch(repo.branch, true, repo.ahead, repo.behind)?;
    let files = repo
        .files
        .into_iter()
        .map(|file| {
            let status = match file.status {
                git::StatusKind::Added => api::FileStatus::Added,
                git::StatusKind::Modified => api::FileStatus::Modified,
                git::StatusKind::Deleted => api::FileStatus::Deleted,
                git::StatusKind::Renamed => api::FileStatus::Renamed,
                git::StatusKind::Untracked => api::FileStatus::Untracked,
            };
            Ok(api::ChangedFile {
                path: relative(&file.path)?,
                status,
            })
        })
        .collect::<Result<_, WorkspaceError>>()?;
    Ok(api::RepoStatus { current, files })
}

fn commit(info: git::CommitInfo) -> api::Commit {
    api::Commit {
        id: info.id,
        author: info.author,
        email: info.email,
        timestamp: info.timestamp,
        subject: info.subject,
        body: info.body,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preserves_repository_relative_paths_and_counts() {
        let repo = git::RepoStatus::from_files(
            "main".into(),
            2,
            3,
            vec![git::FileStatus {
                path: "nested/new name.yaml".into(),
                status: git::StatusKind::Renamed,
            }],
        );
        let wire = status(repo).unwrap();
        assert_eq!(wire.current.name, "main");
        assert!(wire.current.is_current);
        assert_eq!((wire.current.ahead, wire.current.behind), (2, 3));
        assert_eq!(
            wire.files,
            vec![api::ChangedFile {
                path: WorkspacePath::try_from("nested/new name.yaml").unwrap(),
                status: api::FileStatus::Renamed,
            }]
        );
        assert_eq!(
            relative(Path::new("../other")),
            Err(WorkspaceError::InvalidPath)
        );
    }

    #[test]
    fn native_errors_do_not_disclose_command_output() {
        for err in [
            git::GitError::Operation("private".into()),
            git::GitError::Cli("private".into()),
        ] {
            assert_eq!(local::<()>(Err(err)), Err(WorkspaceError::Unavailable));
        }
        assert_eq!(
            local::<()>(Err(git::GitError::NoRepo("private".into()))),
            Err(WorkspaceError::NotFound)
        );
    }

    #[test]
    fn validates_intent_before_running_a_mutation() {
        for name in ["--help", "-", " ", "bad\0name"] {
            assert_eq!(branch_name(name), Err(WorkspaceError::InvalidRequest));
        }
        assert_eq!(commit_message("   "), Err(WorkspaceError::InvalidRequest));
        assert_eq!(selection(&[]), Err(WorkspaceError::InvalidRequest));
    }

    #[test]
    fn log_dispatches_only_for_positive_limits() {
        let ops = GitCliOps::discover(Path::new(".")).unwrap();
        assert_eq!(
            execute(&ops, &GitOperation::Log { limit: 0 }),
            Err(WorkspaceError::InvalidRequest)
        );
        assert!(
            matches!(execute(&ops, &GitOperation::Log { limit: 1 }), Ok(GitResponse::Log(entries)) if entries.len() == 1)
        );
    }
}
