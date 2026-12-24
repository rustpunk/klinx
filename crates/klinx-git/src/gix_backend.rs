//! Git CLI backend — reliable git operations via the system `git` binary.
//!
//! Uses `git` CLI for all operations. This ensures credential helper
//! integration works out of the box. The `GitOps` trait is designed
//! so a future gix (gitoxide) backend can be swapped in for read
//! operations without changing callers.

#[cfg(target_os = "linux")]
mod hosted;
#[cfg(target_os = "linux")]
mod limited;
#[cfg(target_os = "linux")]
mod pipeline;

use std::path::{Path, PathBuf};
use std::process::Command;

use crate::ops::{GitError, GitOps};
use crate::types::*;

/// Git CLI-based operations.
pub struct GitCliOps {
    /// Path to the repository root (containing `.git`).
    repo_path: PathBuf,
    /// Path to the git binary.
    git_binary: String,
    private: bool,
}

impl GitCliOps {
    /// Discover a git repository from a path (walks ancestors via `git rev-parse`).
    pub fn discover(path: &Path) -> Result<Self, GitError> {
        Self::discover_with_binary(path, "git")
    }

    /// Discover with a custom git binary path.
    pub fn discover_with_binary(path: &Path, git_binary: &str) -> Result<Self, GitError> {
        let output = Command::new(git_binary)
            .args(["rev-parse", "--show-toplevel"])
            .current_dir(path)
            .output()
            .map_err(|e| GitError::Cli(format!("failed to run git: {e}")))?;

        if !output.status.success() {
            return Err(GitError::NoRepo(format!(
                "no git repository at {}",
                path.display()
            )));
        }

        let root = String::from_utf8_lossy(&output.stdout).trim().to_string();

        Ok(Self {
            repo_path: PathBuf::from(root),
            git_binary: git_binary.to_string(),
            private: false,
        })
    }

    /// Open a trusted, operator-provisioned standalone Linux checkout.
    /// The operator must control the local Git metadata and configuration and
    /// exclude concurrent external writers for the lifetime of this handle.
    #[cfg(target_os = "linux")]
    pub fn private_checkout(root: &Path) -> Result<Self, GitError> {
        let invalid = || GitError::NoRepo("expected a private standalone checkout".into());
        let root = root.canonicalize().map_err(|_| invalid())?;
        let git = root.join(".git");
        for dir in [git.clone(), git.join("objects"), git.join("refs")] {
            if !dir.symlink_metadata().is_ok_and(|m| m.is_dir()) {
                return Err(invalid());
            }
        }
        for link in [
            "commondir",
            "objects/info/alternates",
            "objects/info/http-alternates",
        ] {
            if !matches!(git.join(link).symlink_metadata(), Err(e) if e.kind() == std::io::ErrorKind::NotFound)
            {
                return Err(invalid());
            }
        }
        let ops = Self {
            repo_path: root,
            git_binary: "git".into(),
            private: true,
        };
        let top = ops.snapshot_bytes(&["rev-parse", "--show-toplevel"])?;
        if top.strip_suffix(b"\n") != Some(ops.root().as_os_str().as_encoded_bytes()) {
            return Err(invalid());
        }
        Ok(ops)
    }

    /// Get the repository root path.
    pub fn root(&self) -> &Path {
        &self.repo_path
    }

    /// Capture the local branch names and tips, including the current commit
    /// when HEAD is detached. An unborn branch has no commit yet.
    pub fn desktop_branch_revision(&self) -> Result<Vec<u8>, GitError> {
        if self.private {
            return Err(GitError::Operation(
                "Desktop branch list unavailable".into(),
            ));
        }
        let mut revision = self.snapshot_bytes(&["rev-parse", "--revs-only", "HEAD"])?;
        revision.push(0);
        revision.extend(self.snapshot_bytes(&[
            "for-each-ref",
            "--sort=refname",
            "--format=%(objectname) %(refname)",
            "refs/heads/",
        ])?);
        Ok(revision)
    }

    /// Native desktop metadata roots for observing an index, HEAD and shared refs.
    /// A linked worktree can have a different directory for each. Private
    /// server checkouts never expose their native paths through this helper.
    pub fn desktop_metadata_dirs(&self) -> Option<[PathBuf; 2]> {
        if self.private {
            return None;
        }
        let output = String::from_utf8(
            self.git_bytes(&[
                "rev-parse",
                "--path-format=absolute",
                "--git-dir",
                "--git-common-dir",
            ])
            .ok()?,
        )
        .ok()?;
        let mut lines = output.lines();
        let dirs = [PathBuf::from(lines.next()?), PathBuf::from(lines.next()?)];
        (lines.next().is_none() && dirs.iter().all(|dir| dir.is_absolute())).then_some(dirs)
    }

    /// Run a git command and return stdout.
    fn git(&self, args: &[&str]) -> Result<String, GitError> {
        self.git_bytes(args)
            .map(|bytes| String::from_utf8_lossy(&bytes).into_owned())
    }

    fn git_bytes(&self, args: &[&str]) -> Result<Vec<u8>, GitError> {
        self.run_git(args, false)
    }

    // A partial clone may otherwise fetch a missing object during a read.
    // Deny all transports as well for older Git without GIT_NO_LAZY_FETCH.
    fn snapshot_bytes(&self, args: &[&str]) -> Result<Vec<u8>, GitError> {
        self.run_git(args, true)
    }

    fn command(&self, snapshot: bool) -> Command {
        let mut command = Command::new(&self.git_binary);
        if self.private {
            // Never discover an enclosing repository, inherit object directories
            // or use the server account's Git configuration and credentials.
            command
                .env_clear()
                .env("PATH", "/usr/bin:/bin")
                .env("GIT_DIR", self.repo_path.join(".git"))
                .env("GIT_CONFIG_NOSYSTEM", "1")
                .env("GIT_CONFIG_GLOBAL", "/dev/null")
                .env("GIT_TERMINAL_PROMPT", "0")
                .args([
                    "-c",
                    "core.hooksPath=/dev/null",
                    "-c",
                    "core.fsmonitor=false",
                    "-c",
                    "core.untrackedCache=false",
                    "-c",
                    "maintenance.auto=false",
                    "-c",
                    "gc.auto=0",
                ]);
        }
        if snapshot {
            command
                .env("GIT_NO_LAZY_FETCH", "1")
                .env("GIT_ALLOW_PROTOCOL", "")
                .env("GIT_TERMINAL_PROMPT", "0");
        }
        command.current_dir(&self.repo_path);
        command
    }

    fn run_git(&self, args: &[&str], snapshot: bool) -> Result<Vec<u8>, GitError> {
        let mut command = self.command(snapshot);
        command.args(args);
        #[cfg(target_os = "linux")]
        if self.private {
            return limited::output(&mut command);
        }
        let output = command.output().map_err(|e| GitError::Cli(e.to_string()))?;

        if !output.status.success() {
            let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
            return Err(GitError::Operation(stderr));
        }

        Ok(output.stdout)
    }

    fn unmerged_paths(&self) -> Result<Vec<PathBuf>, GitError> {
        let bytes = self.git_bytes(&[
            "diff",
            "--no-relative",
            "--name-only",
            "--diff-filter=U",
            "-z",
        ])?;
        // Never open a different path through a lossy UTF-8 replacement.
        let paths = String::from_utf8(bytes)
            .map_err(|_| GitError::Operation("unmerged file path is not UTF-8".into()))?;
        Ok(paths.split_terminator('\0').map(PathBuf::from).collect())
    }

    fn read_unmerged(&self, path: &Path) -> Result<String, GitError> {
        let file = self.root().join(path);
        let regular = file
            .symlink_metadata()
            .is_ok_and(|metadata| metadata.is_file());
        let root = self
            .root()
            .canonicalize()
            .map_err(|e| GitError::Operation(e.to_string()))?;
        if !regular || !file.canonicalize().is_ok_and(|p| p.starts_with(root)) {
            return Err(GitError::Operation("unavailable conflict file".into()));
        }
        std::fs::read_to_string(file).map_err(|err| GitError::Operation(err.to_string()))
    }
}

fn yaml_path(path: &Path) -> Result<&str, GitError> {
    let bad_path = || GitError::Operation("expected a repository-relative YAML path".into());
    let path = path.to_str().ok_or_else(bad_path)?;
    if path.contains(['\\', ':', '\0'])
        || path
            .split('/')
            .any(|part| matches!(part, "" | "." | "..") || part.eq_ignore_ascii_case(".git"))
        || !(path.ends_with(".yaml") || path.ends_with(".yml"))
    {
        return Err(bad_path());
    }

    Ok(path)
}

fn history_subject(bytes: &[u8]) -> Option<String> {
    // Preserve text boundaries without letting newlines or direction
    // overrides affect the adjacent revision and timestamp in the picker.
    let label: String = String::from_utf8_lossy(bytes)
        .chars()
        .map(|c| {
            if c.is_control() || matches!(c, '\u{061c}' | '\u{200e}' | '\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2066}'..='\u{2069}') {
                ' '
            } else {
                c
            }
        })
        .take(120)
        .collect();
    let label = label.trim();
    (!label.is_empty()).then(|| label.to_owned())
}

impl GitOps for GitCliOps {
    #[cfg(target_os = "linux")]
    fn clone_hosted(
        repository: HostedRepository<'_>,
        destination: &Path,
        basic: &str,
    ) -> Result<Self, GitError> {
        hosted::clone(repository, destination, basic)
    }

    #[cfg(target_os = "linux")]
    fn verify_hosted_origin(&self, repository: HostedRepository<'_>) -> Result<(), GitError> {
        hosted::verify(self, repository)
    }

    #[cfg(target_os = "linux")]
    fn tracked_yaml_paths_in(&self, folder: Option<&str>) -> Result<Vec<String>, GitError> {
        pipeline::tracked_yaml_paths(self, folder)
    }

    #[cfg(target_os = "linux")]
    fn modified_yaml_paths_in(&self, folder: Option<&str>) -> Result<Vec<String>, GitError> {
        pipeline::modified_yaml_paths(self, folder)
    }

    #[cfg(target_os = "linux")]
    fn unmerged_yaml_in(
        &self,
        folder: Option<&str>,
        active: &Path,
    ) -> Result<Option<crate::UnmergedYaml>, GitError> {
        pipeline::unmerged_yaml(self, folder, active)
    }

    #[cfg(target_os = "linux")]
    fn is_tracked_yaml(&self, path: &Path) -> Result<bool, GitError> {
        pipeline::is_tracked_yaml(self, path)
    }

    #[cfg(target_os = "linux")]
    fn pipeline_ref(&self) -> Result<(String, String), GitError> {
        pipeline::reference(self)
    }
    #[cfg(target_os = "linux")]
    fn pipeline_status(&self, path: &Path) -> Result<PipelineStatus, GitError> {
        pipeline::status(self, path)
    }
    #[cfg(target_os = "linux")]
    fn yaml_at_index(&self, path: &Path, entry: &str) -> Result<String, GitError> {
        pipeline::yaml_at_index(self, path, entry)
    }

    #[cfg(target_os = "linux")]
    fn pipeline_branch(&self, name: &str) -> Result<(), GitError> {
        pipeline::branch(self, name)
    }
    #[cfg(target_os = "linux")]
    fn pipeline_commit(
        &self,
        path: &Path,
        message: &str,
        login: &str,
        user_id: u64,
    ) -> Result<(), GitError> {
        pipeline::commit(self, path, message, login, user_id)
    }
    #[cfg(target_os = "linux")]
    fn pipeline_commit_tangled(
        &self,
        path: &Path,
        message: &str,
        account_did: &str,
    ) -> Result<(), GitError> {
        pipeline::commit_tangled(self, path, message, account_did)
    }
    #[cfg(target_os = "linux")]
    fn pipeline_branches(&self) -> Result<Vec<BranchTarget>, GitError> {
        pipeline::switch::branches(self)
    }

    #[cfg(target_os = "linux")]
    fn review_switch(&self, path: &Path, destination: &BranchTarget) -> Result<Incoming, GitError> {
        pipeline::switch::review(self, path, destination)
    }

    #[cfg(target_os = "linux")]
    fn switch_pipeline(
        &self,
        path: &Path,
        branch: &str,
        head: &str,
        destination: &BranchTarget,
    ) -> Result<(), GitError> {
        pipeline::switch::apply(self, path, branch, head, destination, None)
    }

    #[cfg(target_os = "linux")]
    fn branch_pipeline_from(
        &self,
        path: &Path,
        branch: &str,
        head: &str,
        destination: &BranchTarget,
        name: &str,
    ) -> Result<(), GitError> {
        pipeline::switch::apply(self, path, branch, head, destination, Some(name))
    }

    #[cfg(target_os = "linux")]
    fn fetch_pipeline(
        &self,
        repository: HostedRepository<'_>,
        basic: &str,
        branch: &str,
    ) -> Result<(), GitError> {
        hosted::fetch(self, repository, basic, branch)
    }

    #[cfg(target_os = "linux")]
    fn pipeline_incoming(&self, path: &Path) -> Result<Incoming, GitError> {
        pipeline::sync::incoming(self, path)
    }

    #[cfg(target_os = "linux")]
    fn pull_pipeline(
        &self,
        path: &Path,
        branch: &str,
        head: &str,
        target: &str,
    ) -> Result<(), GitError> {
        pipeline::sync::pull(self, path, branch, head, target)
    }

    #[cfg(target_os = "linux")]
    fn push_pipeline(
        &self,
        repository: HostedRepository<'_>,
        basic: &str,
        path: &Path,
        branch: &str,
        head: &str,
    ) -> Result<(), GitError> {
        let state = self.pipeline_status(path)?;
        if !state.can_publish || branch != state.branch || head != state.head {
            return Err(GitError::Operation(
                "review this pipeline before pushing".into(),
            ));
        }
        hosted::push(self, repository, basic, &state)
    }

    fn status(&self) -> Result<RepoStatus, GitError> {
        let branch = self.current_branch()?;

        // Get ahead/behind counts
        let (ahead, behind) = self.ahead_behind()?;

        // Get file statuses
        let porcelain = self.git(&["status", "--porcelain=v1", "-z", "--untracked-files=all"])?;
        let files = parse_porcelain_status(&porcelain);

        Ok(RepoStatus::from_files(branch, ahead, behind, files))
    }

    fn branches(&self) -> Result<Vec<BranchInfo>, GitError> {
        let _current = self.current_branch().unwrap_or_default();

        let output = self.git(&["branch", "--list", "--no-color"])?;
        let mut branches = Vec::new();

        for line in output.lines() {
            let is_current = line.starts_with('*');
            let name = line.trim_start_matches(['*', ' ']).trim().to_string();
            if name.is_empty() {
                continue;
            }

            branches.push(BranchInfo {
                is_current,
                name,
                ahead: 0,
                behind: 0,
            });
        }

        // Fill in ahead/behind for current branch
        if let Some(current_branch) = branches.iter_mut().find(|b| b.is_current) {
            let (ahead, behind) = self.ahead_behind().unwrap_or((0, 0));
            current_branch.ahead = ahead;
            current_branch.behind = behind;
        }

        Ok(branches)
    }

    fn current_branch(&self) -> Result<String, GitError> {
        let output = self.git(&["branch", "--show-current"])?;
        let branch = output.trim().to_string();
        if branch.is_empty() {
            Ok("HEAD (detached)".to_string())
        } else {
            Ok(branch)
        }
    }

    fn switch_branch(&self, name: &str) -> Result<(), GitError> {
        if self.status()?.has_changes() {
            return Err(GitError::Operation(
                "Stash or commit changes before switching branches".into(),
            ));
        }
        self.git(&["switch", "--", name])?;
        Ok(())
    }

    fn create_and_switch(&self, name: &str) -> Result<(), GitError> {
        self.git(&["switch", "-c", name])?;
        Ok(())
    }

    fn stashes(&self) -> Result<Vec<StashEntry>, GitError> {
        self.git(&["stash", "list", "--format=%H%x00%gs"])?
            .lines()
            .enumerate()
            .map(|(index, line)| {
                let (id, message) = line
                    .split_once('\0')
                    .filter(|(id, _)| {
                        matches!(id.len(), 40 | 64) && id.bytes().all(|b| b.is_ascii_hexdigit())
                    })
                    .ok_or_else(|| GitError::Operation("Invalid stash record".into()))?;
                Ok(StashEntry {
                    id: id.to_owned(),
                    index,
                    message: message.to_owned(),
                })
            })
            .collect()
    }

    fn yaml_stashes(&self, path: &Path) -> Result<Vec<YamlRevision>, GitError> {
        let invalid = || GitError::Operation("invalid private stash review".into());
        if !self.private {
            return Err(invalid());
        }
        let name = yaml_path(path)?;
        let list = self.snapshot_bytes(&[
            "--no-replace-objects",
            "stash",
            "list",
            "-n",
            "12",
            "--format=%H%x09%ct",
        ])?;
        let mut entries = Vec::new();
        for line in std::str::from_utf8(&list)
            .map_err(|_| invalid())?
            .lines()
            .take(12)
        {
            let (oid, date) = line.split_once('\t').ok_or_else(invalid)?;
            if !matches!(oid.len(), 40 | 64) || !oid.bytes().all(|c| c.is_ascii_hexdigit()) {
                return Err(invalid());
            }
            // The first parent is the base. The stash tree includes saved
            // edits, even when the second (index) parent matches it exactly.
            let delta = self.snapshot_bytes(&[
                "--no-replace-objects",
                "--literal-pathspecs",
                "diff-tree",
                "--no-renames",
                "-r",
                "--no-ext-diff",
                "--no-textconv",
                "--raw",
                "-z",
                &format!("{oid}^1"),
                oid,
                "--",
                name,
            ])?;
            if delta.is_empty() {
                continue;
            }
            let mut fields = delta.split(|&b| b == 0);
            let header = fields.next().ok_or_else(invalid)?;
            let mode = header.split(|&b| b == b' ').nth(1);
            if fields.next() != Some(name.as_bytes())
                || fields.next() != Some(&[][..])
                || fields.next().is_some()
                || !matches!(mode, Some(b"100644" | b"100755"))
                || entries.iter().any(|entry: &YamlRevision| entry.oid == oid)
            {
                continue;
            }
            entries.push(YamlRevision {
                oid: oid.to_owned(),
                committed_at: date.parse().map_err(|_| invalid())?,
                subject: None,
            });
        }
        Ok(entries)
    }

    fn run_stash(&self, index: usize, action: StashAction) -> Result<(), GitError> {
        self.git(&["stash", action.as_str(), &format!("stash@{{{index}}}")])?;
        Ok(())
    }

    fn conflicts(&self) -> Result<Vec<ConflictEntry>, GitError> {
        Ok(self
            .unmerged_paths()?
            .into_iter()
            .map(|path| {
                let conflict_count = self
                    .read_unmerged(&path)
                    .map(|s| s.lines().filter(|line| line.starts_with("<<<<<<<")).count())
                    .unwrap_or_default();
                ConflictEntry {
                    path,
                    conflict_count,
                    resolved: false,
                }
            })
            .collect())
    }

    fn conflict_text(&self, path: &Path) -> Result<String, GitError> {
        if !self.unmerged_paths()?.iter().any(|p| p == path) {
            return Err(GitError::Operation("file is not currently unmerged".into()));
        }
        self.read_unmerged(path)
    }

    fn log(&self, max: usize) -> Result<Vec<CommitInfo>, GitError> {
        let max_str = format!("-{max}");
        let output = self.git(&["log", &max_str, "--format=%H%n%an%n%ae%n%at%n%s%n---END---"])?;

        let mut commits = Vec::new();
        let mut lines = output.lines().peekable();

        while lines.peek().is_some() {
            let id = match lines.next() {
                Some(s) if !s.is_empty() => s.to_string(),
                _ => break,
            };
            let author = lines.next().unwrap_or("").to_string();
            let email = lines.next().unwrap_or("").to_string();
            let timestamp: i64 = lines.next().unwrap_or("0").parse().unwrap_or(0);
            let subject = lines.next().unwrap_or("").to_string();

            // Skip until ---END---
            for line in lines.by_ref() {
                if line == "---END---" {
                    break;
                }
            }

            commits.push(CommitInfo {
                id,
                author,
                email,
                timestamp,
                subject,
                body: None,
            });
        }

        Ok(commits)
    }

    fn stage(&self, paths: &[&Path]) -> Result<(), GitError> {
        let mut args = vec!["--literal-pathspecs", "add", "--"];
        let path_strs: Vec<String> = paths
            .iter()
            .map(|p| p.to_string_lossy().to_string())
            .collect();
        for p in &path_strs {
            args.push(p);
        }
        if self.private {
            self.snapshot_bytes(&args)?;
        } else {
            self.git(&args)?;
        }
        Ok(())
    }

    fn unstage(&self, paths: &[&Path]) -> Result<(), GitError> {
        let mut args = vec!["--literal-pathspecs", "restore", "--staged", "--"];
        let path_strs: Vec<String> = paths
            .iter()
            .map(|p| p.to_string_lossy().to_string())
            .collect();
        for p in &path_strs {
            args.push(p);
        }
        if self.private {
            self.snapshot_bytes(&args)?;
        } else {
            self.git(&args)?;
        }
        Ok(())
    }

    fn commit(&self, message: &str) -> Result<CommitInfo, GitError> {
        self.git(&["commit", "-m", message])?;
        // Get the just-created commit info
        let log = self.log(1)?;
        log.into_iter()
            .next()
            .ok_or_else(|| GitError::Operation("commit created but log empty".to_string()))
    }

    fn push(&self) -> Result<String, GitError> {
        self.git(&["push"])
    }

    fn pull(&self) -> Result<String, GitError> {
        self.git(&["pull"])
    }

    fn fetch(&self) -> Result<String, GitError> {
        self.git(&["fetch"])
    }

    fn diff_file(&self, path: &Path) -> Result<String, GitError> {
        let path_str = path.to_string_lossy();
        self.git(&["--literal-pathspecs", "diff", "--", &path_str])
    }

    fn stage_all(&self) -> Result<(), GitError> {
        self.git(&["add", "-A"])?;
        Ok(())
    }

    fn yaml_revisions(
        &self,
        path: &Path,
        max: usize,
        include_subjects: bool,
    ) -> Result<Vec<YamlRevision>, GitError> {
        let path = yaml_path(path)?;
        let head =
            self.snapshot_bytes(&["--no-replace-objects", "rev-parse", "--revs-only", "HEAD"])?;
        if head.is_empty() {
            return Ok(Vec::new()); // Unborn branch.
        }
        let invalid = || GitError::Operation("invalid Git history response".into());
        let head = std::str::from_utf8(&head)
            .map_err(|_| invalid())?
            .trim_end();
        self.revisions_at(head, path, max, include_subjects)
    }

    fn yaml_at_commit(
        &self,
        commit: &str,
        path: &Path,
        max_bytes: usize,
    ) -> Result<String, GitError> {
        let path = yaml_path(path)?;

        // Reject refs, abbreviated SHA-256 IDs, and tags that peel to a commit.
        if !matches!(commit.len(), 40 | 64)
            || !commit.bytes().all(|b| b.is_ascii_hexdigit())
            || !self
                .snapshot_bytes(&[
                    "--no-replace-objects",
                    "rev-parse",
                    "--verify",
                    &format!("{commit}^{{commit}}"),
                ])?
                .trim_ascii()
                .eq_ignore_ascii_case(commit.as_bytes())
        {
            return Err(GitError::Operation("expected a full commit ID".into()));
        }

        // Check the mode and size before allocating the blob. Read the exact
        // object without filters, checkout, or replacement refs on either step.
        let listing = self.snapshot_bytes(&[
            "--no-replace-objects",
            "--literal-pathspecs",
            "ls-tree",
            "-lz",
            commit,
            "--",
            path,
        ])?;
        let missing = || GitError::Operation("expected one tracked regular YAML file".into());
        let (header, name) = std::str::from_utf8(&listing)
            .ok()
            .and_then(|row| row.strip_suffix('\0'))
            .and_then(|row| row.split_once('\t'))
            .ok_or_else(missing)?;
        let mut fields = header.split_ascii_whitespace();
        if name != path
            || !matches!(fields.next(), Some("100644" | "100755"))
            || fields.next() != Some("blob")
        {
            return Err(missing());
        }
        let blob = fields.next().ok_or_else(missing)?;
        let size = fields
            .next()
            .and_then(|s| s.parse::<usize>().ok())
            .ok_or_else(missing)?;
        if size > max_bytes {
            return Err(GitError::Operation(
                "YAML blob exceeds the size limit".into(),
            ));
        }
        let bytes = self.snapshot_bytes(&["--no-replace-objects", "cat-file", "blob", blob])?;
        if bytes.len() != size || bytes.contains(&0) {
            return Err(GitError::Operation("invalid YAML blob".into()));
        }
        String::from_utf8(bytes).map_err(|_| GitError::Operation("YAML blob is not UTF-8".into()))
    }

    fn yaml_attribution(
        &self,
        path: &Path,
        expected: &str,
        max: usize,
        include_subjects: bool,
    ) -> Result<YamlAttribution, GitError> {
        const MAX_BYTES: usize = 1024 * 1024;
        let literal = yaml_path(path)?;
        if expected.len() > MAX_BYTES || expected.lines().count() > 20_000 {
            return Err(GitError::Operation(
                "YAML exceeds attribution limits".into(),
            ));
        }
        let head =
            self.snapshot_bytes(&["--no-replace-objects", "rev-parse", "--verify", "HEAD"])?;
        let head = std::str::from_utf8(head.trim_ascii())
            .map_err(|_| GitError::Operation("invalid HEAD".into()))?;
        if self.yaml_at_commit(head, path, MAX_BYTES)? != expected {
            return Err(GitError::Operation("YAML differs from HEAD".into()));
        }
        // Pin the same blob, omit identities and keep renamed paths out of scope.
        let output = self.snapshot_bytes(&[
            "--no-replace-objects",
            "--literal-pathspecs",
            "blame",
            "-l",
            "-s",
            "--root",
            "--no-follow",
            "--no-textconv",
            "--no-progress",
            head,
            "--",
            literal,
        ])?;
        let revisions = self.revisions_at(head, literal, max, include_subjects)?;
        let lines = attribution_indices(&output, expected, head.len(), &revisions)?;
        Ok(YamlAttribution { revisions, lines })
    }

    fn blame(&self, path: &Path) -> Result<Vec<BlameLine>, GitError> {
        let path_str = path.to_string_lossy();
        let output = self.git(&[
            "--literal-pathspecs",
            "blame",
            "--line-porcelain",
            "--",
            &path_str,
        ])?;

        Ok(parse_blame_porcelain(&output))
    }
}

impl GitCliOps {
    fn revisions_at(
        &self,
        head: &str,
        path: &str,
        max: usize,
        include_subjects: bool,
    ) -> Result<Vec<YamlRevision>, GitError> {
        let invalid = || GitError::Operation("invalid Git history response".into());
        if max == 0 {
            return Ok(Vec::new());
        }
        const WINDOW: usize = 128;
        if max > WINDOW {
            return Err(GitError::Operation("invalid history limit".into()));
        }
        // A literal path can still name a directory. Exclude descendants at
        // source so a former directory cannot expand the raw log arbitrarily.
        // Inspect a bounded window even when all postimages are links.
        let output = self.snapshot_bytes(&[
            "--no-replace-objects",
            "log",
            // A commit can touch other paths. Standalone file grants never
            // ask Git for messages. Limit display columns at the source, then
            // bound Unicode scalar count independently for combining marks.
            if include_subjects {
                "--format=%H %ct %<(240,trunc)%s"
            } else {
                "--format=%H %ct"
            },
            "--raw",
            "-z",
            "--no-show-signature",
            "--no-notes",
            "--no-decorate",
            "--no-color",
            "--no-ext-diff",
            "--no-textconv",
            "--no-renames",
            "--date-order",
            "--diff-merges=first-parent",
            "--diff-filter=AMT",
            &format!("--max-count={WINDOW}"),
            head,
            "--",
            &format!(":(literal){path}"),
            &format!(":(exclude,literal){path}/"),
        ])?;
        if output.is_empty() {
            return Ok(Vec::new());
        }
        let mut records = output
            .strip_suffix(&[0])
            .ok_or_else(invalid)?
            .split(|b| *b == 0);
        let mut result = Vec::new();
        while let Some(header) = records.next() {
            let mut parts = header.splitn(3, |b| *b == b' ');
            let id =
                std::str::from_utf8(parts.next().ok_or_else(invalid)?).map_err(|_| invalid())?;
            let committed_at = std::str::from_utf8(parts.next().ok_or_else(invalid)?)
                .map_err(|_| invalid())?
                .parse::<i64>()
                .map_err(|_| invalid())?;
            if !matches!(id.len(), 40 | 64)
                || !id
                    .bytes()
                    .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
            {
                return Err(invalid());
            }
            // With rename detection off each raw entry has exactly one name.
            let mode = records
                .next()
                .and_then(|line| std::str::from_utf8(line).ok())
                .and_then(|line| line.strip_prefix("\n:"))
                .and_then(|line| line.split_ascii_whitespace().nth(1))
                .ok_or_else(invalid)?;
            if records.next() != Some(path.as_bytes()) {
                return Err(invalid());
            }
            match mode {
                "100644" | "100755" => result.push(YamlRevision {
                    oid: id.to_owned(),
                    committed_at,
                    subject: if include_subjects {
                        parts.next().and_then(history_subject)
                    } else {
                        None
                    },
                }),
                "120000" | "160000" => continue,
                _ => return Err(invalid()),
            }
            if result.len() == max {
                break;
            }
        }
        Ok(result)
    }

    /// Get ahead/behind counts relative to upstream.
    fn ahead_behind(&self) -> Result<(usize, usize), GitError> {
        let output = self.git(&["rev-list", "--left-right", "--count", "HEAD...@{upstream}"]);

        match output {
            Ok(s) => {
                let parts: Vec<&str> = s.trim().split('\t').collect();
                if parts.len() == 2 {
                    let ahead = parts[0].parse().unwrap_or(0);
                    let behind = parts[1].parse().unwrap_or(0);
                    Ok((ahead, behind))
                } else {
                    Ok((0, 0))
                }
            }
            Err(_) => Ok((0, 0)), // No upstream configured
        }
    }
}

// ── Parsing helpers ─────────────────────────────────────────────────────

/// Parse `git status --porcelain=v1` output.
fn parse_porcelain_status(output: &str) -> Vec<FileStatus> {
    if output.contains('\0') {
        return parse_porcelain_status_z(output);
    }

    let mut files = Vec::new();

    for line in output.lines() {
        if line.len() < 4 {
            continue;
        }

        let index_status = line.as_bytes()[0];
        let worktree_status = line.as_bytes()[1];
        let raw_path = &line[3..];

        let status = status_kind(index_status, worktree_status);

        let path = if status == StatusKind::Renamed {
            raw_path
                .split_once(" -> ")
                .map_or(raw_path, |(_, destination)| destination)
        } else {
            raw_path
        };

        files.push(FileStatus {
            path: PathBuf::from(path),
            status,
        });
    }

    files
}

/// Parse `git status --porcelain=v1 -z` output.
///
/// In `-z` mode Git does not quote paths, and rename entries are emitted as
/// `XY new-path\0old-path\0`, so keeping the first path records the destination.
fn parse_porcelain_status_z(output: &str) -> Vec<FileStatus> {
    let mut files = Vec::new();
    let mut records = output.split_terminator('\0');

    while let Some(record) = records.next() {
        if record.len() < 4 {
            continue;
        }

        let index_status = record.as_bytes()[0];
        let worktree_status = record.as_bytes()[1];
        let path = &record[3..];

        let status = status_kind(index_status, worktree_status);
        if status == StatusKind::Renamed {
            let _source_path = records.next();
        }

        files.push(FileStatus {
            path: PathBuf::from(path),
            status,
        });
    }

    files
}

fn status_kind(index_status: u8, worktree_status: u8) -> StatusKind {
    match (index_status, worktree_status) {
        (b'?', b'?') => StatusKind::Untracked,
        (b'A', _) | (_, b'A') => StatusKind::Added,
        (b'D', _) | (_, b'D') => StatusKind::Deleted,
        (b'R', _) | (_, b'R') => StatusKind::Renamed,
        (b'M', _) | (_, b'M') => StatusKind::Modified,
        _ => StatusKind::Modified,
    }
}

fn attribution_indices(
    output: &[u8],
    expected: &str,
    oid_len: usize,
    allowed: &[YamlRevision],
) -> Result<Vec<Option<usize>>, GitError> {
    let invalid = || GitError::Operation("invalid YAML attribution".into());
    let mut records = std::str::from_utf8(output)
        .map_err(|_| invalid())?
        .split_terminator('\n');
    let mut indices = Vec::new();
    for (i, line) in expected.split_terminator('\n').enumerate() {
        let record = records.next().ok_or_else(invalid)?;
        let (oid, rest) = record.split_once(' ').ok_or_else(invalid)?;
        let (number, text) = rest.split_once(") ").ok_or_else(invalid)?;
        if oid.len() != oid_len
            || !oid
                .bytes()
                .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
            || number.trim_start().parse::<usize>() != Ok(i + 1)
            || text != line
        {
            return Err(invalid());
        }
        indices.push(allowed.iter().position(|r| r.oid == oid));
    }
    if records.next().is_some() {
        return Err(invalid());
    }
    Ok(indices)
}

/// Parse `git blame --line-porcelain` output into BlameLine entries.
fn parse_blame_porcelain(output: &str) -> Vec<BlameLine> {
    let mut lines = Vec::new();
    let mut current_commit = String::new();
    let mut current_author = String::new();
    let mut current_email = String::new();
    let mut current_timestamp: i64 = 0;
    let mut current_summary = String::new();
    let mut line_number: usize = 0;

    for line in output.lines() {
        // Commit header: starts with hex hash (40 chars) followed by line numbers
        let first_word = line.split_whitespace().next().unwrap_or("");
        if !line.starts_with('\t')
            && first_word.len() >= 40
            && first_word.chars().all(|c| c.is_ascii_hexdigit())
        {
            // Commit header line: <hash> <orig-line> <final-line> [<num-lines>]
            let parts: Vec<&str> = line.split_whitespace().collect();
            if parts.len() >= 3 {
                current_commit = parts[0].to_string();
                line_number = parts[2].parse().unwrap_or(0);
            }
        } else if let Some(val) = line.strip_prefix("author ") {
            current_author = val.to_string();
        } else if let Some(val) = line.strip_prefix("author-mail ") {
            current_email = val.trim_matches(|c| c == '<' || c == '>').to_string();
        } else if let Some(val) = line.strip_prefix("author-time ") {
            current_timestamp = val.parse().unwrap_or(0);
        } else if let Some(val) = line.strip_prefix("summary ") {
            current_summary = val.to_string();
        } else if line.starts_with('\t') {
            // Content line — marks end of this blame entry
            lines.push(BlameLine {
                line: line_number,
                author: current_author.clone(),
                email: current_email.clone(),
                commit_id: if current_commit.len() > 8 {
                    current_commit[..8].to_string()
                } else {
                    current_commit.clone()
                },
                timestamp: current_timestamp,
                summary: current_summary.clone(),
            });
        }
    }

    lines
}

#[cfg(test)]
mod tests {
    use super::*;

    const FILE: &str = "nested/with spaces.yaml";

    pub(super) struct TestRepo(pub(super) PathBuf);

    impl Drop for TestRepo {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    pub(super) fn fixture() -> (TestRepo, GitCliOps) {
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = std::env::temp_dir().join(format!("klinx-git-{}-{stamp}", std::process::id()));
        std::fs::create_dir(&root).unwrap();
        let repo = TestRepo(root);
        let ops = GitCliOps {
            repo_path: repo.0.clone(),
            git_binary: "git".to_owned(),
            private: false,
        };
        ops.git(&["init", "-b", "main"]).unwrap();
        for (key, value) in [
            ("user.email", "test@example.com"),
            ("user.name", "Test"),
            ("commit.gpgSign", "false"),
            ("core.hooksPath", ".git/no-hooks"),
            ("core.autocrlf", "false"),
        ] {
            ops.git(&["config", key, value]).unwrap();
        }
        std::fs::create_dir(repo.0.join("nested")).unwrap();
        std::fs::write(repo.0.join(FILE), "base\n").unwrap();
        ops.stage_all().unwrap();
        ops.commit("Initial file").unwrap();
        let nested = GitCliOps::discover(&repo.0.join("nested")).unwrap();
        (repo, nested)
    }

    #[test]
    fn explicit_paths_never_expand_to_matching_siblings() {
        let (_repo, ops) = fixture();
        let first = Path::new("nested/[a].yaml");
        let second = Path::new("nested/a.yaml");
        for path in [first, second] {
            std::fs::write(ops.root().join(path), "base\n").unwrap();
        }
        ops.stage_all().unwrap();
        ops.commit("Track both paths").unwrap();
        std::fs::write(ops.root().join(first), "first\n").unwrap();
        std::fs::write(ops.root().join(second), "second\n").unwrap();
        let diff = ops.diff_file(first).unwrap();
        assert!(diff.contains("+first"));
        assert!(!diff.contains("+second"));
        ops.stage(&[first]).unwrap();
        assert_eq!(
            ops.git(&["diff", "--cached", "--name-only"]).unwrap(),
            "nested/[a].yaml\n"
        );
        ops.stage_all().unwrap();
        ops.unstage(&[first]).unwrap();
        assert_eq!(
            ops.git(&["diff", "--cached", "--name-only"]).unwrap(),
            "nested/a.yaml\n"
        );
    }

    #[test]
    fn yaml_attribution_only_labels_authorized_lines_of_exact_head() {
        let (repo, ops) = fixture();
        let path = Path::new(FILE);
        let text = "base\n\r\n  value: ) café";
        std::fs::write(repo.0.join(path), text).unwrap();
        ops.stage_all().unwrap();
        ops.commit("Add lines").unwrap();
        let allowed = ops.yaml_revisions(path, 64, false).unwrap();
        assert_eq!(allowed.len(), 2);
        assert_eq!(
            ops.yaml_attribution(path, text, 64, false).unwrap().lines,
            [Some(1), Some(0), Some(0)]
        );
        assert_eq!(
            ops.yaml_attribution(path, text, 1, false).unwrap().lines,
            [None, Some(0), Some(0)]
        );
        std::fs::write(repo.0.join(path), "draft\n").unwrap();
        ops.stage_all().unwrap();
        assert!(ops.yaml_attribution(path, "draft\n", 64, false).is_err());
        assert!(ops.yaml_attribution(path, "base\n", 64, false).is_err());
        assert_eq!(
            ops.yaml_attribution(path, text, 0, false).unwrap().lines,
            [None, None, None]
        );
    }

    #[test]
    fn yaml_attribution_stops_at_rename_and_caps_committed_input() {
        let (repo, ops) = fixture();
        let path = Path::new("--[a].yaml");
        std::fs::rename(repo.0.join(FILE), repo.0.join(path)).unwrap();
        ops.stage_all().unwrap();
        ops.commit("Rename YAML").unwrap();

        assert_eq!(
            ops.yaml_attribution(path, "base\n", 64, true)
                .unwrap()
                .lines,
            [Some(0)]
        );
        for text in ["\n".repeat(20_001), "a".repeat(1024 * 1024 + 1)] {
            std::fs::write(repo.0.join(path), &text).unwrap();
            ops.stage_all().unwrap();
            ops.commit("Exceed attribution limit").unwrap();
            assert!(ops.yaml_attribution(path, &text, 64, true).is_err());
        }
    }

    #[test]
    fn yaml_attribution_rejects_misaligned_or_malformed_records() {
        let oid = "a".repeat(64);
        let record = format!("{oid}  1) x\n");
        assert_eq!(
            attribution_indices(record.as_bytes(), "x\n", 64, &[]).unwrap(),
            [None]
        );
        for invalid in [
            String::new(),
            record.repeat(2),
            format!("{oid} 2) x\n"),
            format!("{oid} 1) y\n"),
            "abc 1) x\n".into(),
        ] {
            assert!(attribution_indices(invalid.as_bytes(), "x\n", 64, &[]).is_err());
        }
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn yaml_stashes_scope_to_a_regular_changed_file_and_keep_full_ids() {
        let (repo, ops) = fixture();
        let private = GitCliOps::private_checkout(&repo.0).unwrap();
        let path = Path::new(FILE);
        assert!(ops.yaml_stashes(path).is_err());
        assert!(private.yaml_stashes(path).unwrap().is_empty());
        std::fs::write(repo.0.join(path), "first\r\n").unwrap();
        ops.stage_all().unwrap();
        ops.git(&["stash", "push", "-m", "private subject"])
            .unwrap();
        let first = ops.stashes().unwrap()[0].id.clone();
        std::fs::write(repo.0.join(path), "second\n").unwrap();
        ops.git(&["stash", "push"]).unwrap();
        let second = ops.stashes().unwrap()[0].id.clone();
        std::fs::write(repo.0.join("other.yaml"), "another file").unwrap();
        ops.stage_all().unwrap();
        ops.git(&["stash", "push"]).unwrap();
        std::fs::remove_file(repo.0.join(path)).unwrap();
        ops.git(&["stash", "push"]).unwrap();
        let entries = private.yaml_stashes(path).unwrap();
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0].oid, second);
        assert_eq!(entries[1].oid, first);
        assert!(entries.iter().all(|r| r.subject.is_none()));
        assert_eq!(
            private.yaml_at_commit(&first, path, 32).unwrap(),
            "first\r\n"
        );
        assert_eq!(ops.stashes().unwrap().len(), 4);
        assert!(private.yaml_stashes(Path::new("../outside.yaml")).is_err());
    }

    #[test]
    fn yaml_history_labels_respect_scope_and_omit_body_and_author() {
        let (repo, ops) = fixture();
        std::fs::write(repo.0.join(FILE), "updated").unwrap();
        ops.stage_all().unwrap();
        let subject = format!("One | two\tthree\u{202e}four {}", "é".repeat(500));
        ops.git(&["commit", "-m", &subject, "-m", "private body"])
            .unwrap();
        let path = Path::new(FILE);
        let expected_time: i64 = ops
            .git(&["log", "-1", "--format=%ct"])
            .unwrap()
            .trim()
            .parse()
            .unwrap();
        let labeled = ops.yaml_revisions(path, 1, true).unwrap();
        let private = ops.yaml_revisions(path, 1, false).unwrap();
        assert_eq!(private.len(), 1);
        assert_eq!(private[0].subject, None);
        assert_eq!(private[0].oid, labeled[0].oid);
        assert_eq!(private[0].committed_at, expected_time);
        assert_eq!(labeled[0].committed_at, expected_time);
        let label = labeled[0].subject.as_deref().unwrap();
        assert!(label.starts_with("One | two three four "));
        assert_eq!(label.chars().count(), 120);
        assert!(!label.contains("private body"));

        std::fs::write(repo.0.join(FILE), "after").unwrap();
        ops.stage_all().unwrap();
        ops.git(&["commit", "-m", "Subject", "-m", "private body"])
            .unwrap();
        assert_eq!(
            ops.yaml_revisions(path, 1, true).unwrap()[0]
                .subject
                .as_deref(),
            Some("Subject")
        );
    }

    #[test]
    fn yaml_history_labels_sanitize_direction_and_controls() {
        assert_eq!(
            history_subject("\u{061c}\u{2028}\u{2029}\u{2066}\u{202d}\t\r\n".as_bytes()),
            None
        );
        assert_eq!(
            history_subject(b"space | \xff name").as_deref(),
            Some("space | � name")
        );
    }

    #[test]
    fn yaml_history_only_lists_edits_to_the_literal_path_on_head() {
        let (repo, ops) = fixture();
        let path = Path::new("nested/[a].yaml");
        let edit = |file: &Path, text: &str| {
            std::fs::write(repo.0.join(file), text).unwrap();
            ops.stage_all().unwrap();
            ops.commit(text).unwrap().id
        };
        let first = edit(path, "first");
        edit(Path::new("nested/a.yaml"), "sibling");
        let second = edit(path, "second");
        std::fs::remove_file(repo.0.join(path)).unwrap();
        ops.stage_all().unwrap();
        ops.commit("Delete").unwrap();
        let third = edit(path, "third");
        ops.create_and_switch("other").unwrap();
        edit(path, "branch");
        ops.switch_branch("main").unwrap();
        ops.git(&["replace", &third, &first]).unwrap();
        assert_eq!(
            ops.yaml_history(path, 1).unwrap(),
            std::slice::from_ref(&third)
        );
        let entries = ops.yaml_revisions(path, 8, true).unwrap();
        assert_eq!(
            entries
                .iter()
                .map(|r| r.subject.as_deref())
                .collect::<Vec<_>>(),
            [Some("third"), Some("second"), Some("first")]
        );
        assert_eq!(
            entries.iter().map(|r| &r.oid).collect::<Vec<_>>(),
            [&third, &second, &first]
        );
        assert_eq!(ops.yaml_history(path, 8).unwrap(), [third, second, first]);
        assert!(ops.yaml_history(path, 0).unwrap().is_empty());
        assert!(ops.yaml_history(path, usize::MAX).is_err());
        for invalid in ["../file.yml", ".git/config.yaml", "/file.yml", "file.txt"] {
            assert!(ops.yaml_history(Path::new(invalid), 2).is_err());
        }
    }

    #[test]
    fn yaml_history_excludes_old_directories_symlinks_and_gitlinks() {
        let (repo, ops) = fixture();
        let path = Path::new(FILE);
        let first = ops.log(1).unwrap()[0].id.clone();
        let file = repo.0.join(path);
        std::fs::remove_file(&file).unwrap();
        std::fs::create_dir(&file).unwrap();
        std::fs::write(file.join("child"), "one").unwrap();
        ops.stage_all().unwrap();
        ops.commit("Replace with directory").unwrap();
        std::fs::write(file.join("child"), "two").unwrap();
        ops.stage_all().unwrap();
        ops.commit("Change descendant").unwrap();
        ops.git(&["rm", "-r", "--", FILE]).unwrap();
        let blob = ops.git(&["rev-parse", &format!("{first}:{FILE}")]).unwrap();
        for (mode, oid) in [("120000", blob.trim()), ("160000", &first)] {
            ops.git(&["update-index", "--add", "--cacheinfo", mode, oid, FILE])
                .unwrap();
            ops.commit(mode).unwrap();
        }
        assert_eq!(
            ops.yaml_history(path, 1).unwrap(),
            std::slice::from_ref(&first)
        );
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(&file, "restored").unwrap();
        ops.stage_all().unwrap();
        let last = ops.commit("Restore pipeline").unwrap().id;
        assert_eq!(ops.yaml_history(path, 64).unwrap(), [last, first]);
        ops.git(&["checkout", "--orphan", "empty"]).unwrap();
        assert!(ops.yaml_history(path, 64).unwrap().is_empty());
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn private_snapshots_reject_large_outputs_without_changing_desktop_git() {
        let (repo, desktop) = fixture();
        let private = GitCliOps::private_checkout(&repo.0).unwrap();
        let size = 8 * 1024 * 1024 + 1;
        std::fs::File::create(repo.0.join("large"))
            .unwrap()
            .set_len(size)
            .unwrap();
        let id = desktop.git(&["hash-object", "-w", "large"]).unwrap();
        let args = ["cat-file", "blob", id.trim()];
        assert!(private.snapshot_bytes(&args).is_err());
        assert_eq!(desktop.snapshot_bytes(&args).unwrap().len() as u64, size);
        assert_eq!(private.yaml_history(Path::new(FILE), 1).unwrap().len(), 1);
        let error = private
            .snapshot_bytes(&["rev-parse", "--verify", "private-test-ref"])
            .unwrap_err();
        assert!(!error.to_string().contains("private-test-ref"));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn private_checkout_requires_an_independent_repository_at_the_exact_root() {
        let (repo, ops) = fixture();
        let nested = repo.0.join("nested");
        let private = GitCliOps::private_checkout(&repo.0).unwrap();
        let path = Path::new(FILE);
        let ids = private.yaml_history(path, 3).unwrap();
        assert_eq!(ids, [ops.log(1).unwrap()[0].id.clone()]);
        assert_eq!(private.yaml_at_commit(&ids[0], path, 5).unwrap(), "base\n");
        assert!(GitCliOps::private_checkout(&nested).is_err());
        std::os::unix::fs::symlink(repo.0.join(".git"), nested.join(".git")).unwrap();
        assert!(GitCliOps::private_checkout(&nested).is_err());
        ops.git(&["config", "core.bare", "true"]).unwrap();
        assert!(GitCliOps::private_checkout(&repo.0).is_err());
        ops.git(&["config", "core.bare", "false"]).unwrap();
        ops.git(&["config", "core.worktree", "../nested"]).unwrap();
        assert!(GitCliOps::private_checkout(&repo.0).is_err());
        ops.git(&["config", "--unset", "core.worktree"]).unwrap();
        std::fs::write(repo.0.join(".git/objects/info/alternates"), "other\n").unwrap();
        assert!(GitCliOps::private_checkout(&repo.0).is_err());
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn private_snapshots_ignore_ambient_git_settings() {
        // Exercise real inherited environment variables without mutating this
        // multithreaded test process or affecting unrelated desktop tests.
        const ROOT: &str = "KLINX_TEST_PRIVATE_GIT_ROOT";
        if let Some(root) = std::env::var_os(ROOT) {
            let private = GitCliOps::private_checkout(Path::new(&root)).unwrap();
            let path = Path::new(FILE);
            let ids = private.yaml_history(path, 1).unwrap();
            assert_eq!(private.yaml_at_commit(&ids[0], path, 5).unwrap(), "base\n");
            return;
        }
        let (repo, _) = fixture();
        let config = repo.0.join("invalid-config");
        std::fs::write(&config, "[invalid").unwrap();
        let output = Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "gix_backend::tests::private_snapshots_ignore_ambient_git_settings",
            ])
            .env(ROOT, &repo.0)
            .env("GIT_DIR", "missing")
            .env("GIT_OBJECT_DIRECTORY", "missing")
            .env("GIT_CONFIG_GLOBAL", config)
            .output()
            .unwrap();
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(
            output.status.success() && stdout.contains("1 passed"),
            "{stdout}"
        );
    }

    #[test]
    fn yaml_snapshot_preserves_exact_bytes_and_does_not_touch_the_checkout() {
        let (repo, ops) = fixture();
        let text = "name: café\r\n";
        let file = Path::new("nested/[a].yaml");
        std::fs::write(repo.0.join(file), text).unwrap();
        std::fs::write(repo.0.join("nested/a.yaml"), "other\n").unwrap();
        std::fs::write(repo.0.join("--draft.yml"), "draft\n").unwrap();
        ops.stage_all().unwrap();
        let base = ops.commit("Add pipelines").unwrap().id;
        std::fs::write(repo.0.join(file), "next\n").unwrap();
        ops.stage_all().unwrap();
        let next = ops.commit("Edit pipeline").unwrap().id;
        ops.git(&["replace", &base, &next]).unwrap();
        std::fs::write(repo.0.join(file), "staged\n").unwrap();
        ops.stage_all().unwrap();
        std::fs::write(repo.0.join(file), "unsaved\n").unwrap();

        assert_eq!(ops.yaml_at_commit(&base, file, text.len()).unwrap(), text);
        assert!(ops.yaml_at_commit(&base, file, text.len() - 1).is_err());
        assert_eq!(ops.yaml_at_commit(&next, file, 5).unwrap(), "next\n");
        assert_eq!(
            ops.yaml_at_commit(&base, Path::new("--draft.yml"), 6)
                .unwrap(),
            "draft\n"
        );
        assert_eq!(ops.git(&["show", ":nested/[a].yaml"]).unwrap(), "staged\n");
        assert_eq!(
            std::fs::read_to_string(repo.0.join(file)).unwrap(),
            "unsaved\n"
        );
        assert_eq!(ops.log(1).unwrap()[0].id, next);
    }

    #[test]
    fn yaml_snapshot_rejects_non_commits_and_unsafe_or_unavailable_paths() {
        let (_repo, ops) = fixture();
        let base = ops.log(1).unwrap()[0].id.clone();
        let tree = ops.git(&["rev-parse", "HEAD^{tree}"]).unwrap();
        ops.git(&["tag", "-a", "release", "-m", "release"]).unwrap();
        let tag = ops.git(&["rev-parse", "release"]).unwrap();
        for revision in [
            "HEAD",
            "--help",
            &base[..10],
            tree.trim(),
            tag.trim(),
            &"0".repeat(40),
        ] {
            assert!(ops.yaml_at_commit(revision, Path::new(FILE), 100).is_err());
        }
        for path in [
            "../nested/with spaces.yaml",
            "nested/../nested/with spaces.yaml",
            "./nested/with spaces.yaml",
            "/nested/with spaces.yaml",
            "nested//with spaces.yaml",
            "nested/./with spaces.yaml",
            "nested\\with spaces.yaml",
            "nested/*.yaml",
            ".git/file.yaml",
            "missing.yaml",
            ":(glob)nested/*.yaml",
        ] {
            assert!(
                ops.yaml_at_commit(&base, Path::new(path), 100).is_err(),
                "{path}"
            );
        }
        assert_eq!(
            ops.yaml_at_commit(&base, Path::new(FILE), 5).unwrap(),
            "base\n"
        );
    }

    #[test]
    fn yaml_snapshot_rejects_links_non_yaml_and_invalid_text() {
        let (repo, ops) = fixture();
        let blob = ops.git(&["rev-parse", &format!("HEAD:{FILE}")]).unwrap();
        std::fs::write(repo.0.join("invalid.yaml"), [0xff]).unwrap();
        std::fs::write(repo.0.join("binary.yaml"), b"text\0").unwrap();
        std::fs::write(repo.0.join("other.txt"), "text").unwrap();
        ops.stage_all().unwrap();
        ops.git(&[
            "update-index",
            "--add",
            "--cacheinfo",
            "120000",
            blob.trim(),
            "link.yaml",
        ])
        .unwrap();
        let commit = ops.commit("Add unsupported entries").unwrap().id;
        for path in ["link.yaml", "invalid.yaml", "binary.yaml", "other.txt"] {
            assert!(
                ops.yaml_at_commit(&commit, Path::new(path), 100).is_err(),
                "{path}"
            );
        }
    }

    #[test]
    fn blame_treats_leading_dashes_as_a_filename() {
        let (_repo, ops) = fixture();
        let file = Path::new("--draft.yaml");
        std::fs::write(ops.root().join(file), "draft\n").unwrap();
        ops.stage(&[file]).unwrap();
        ops.commit("Track the draft").unwrap();
        assert_eq!(ops.blame(file).unwrap().len(), 1);
    }

    #[test]
    fn create_carries_edits_but_switch_requires_clean_status() {
        let (_repo, ops) = fixture();
        std::fs::write(ops.root().join(FILE), "draft\n").unwrap();
        ops.create_and_switch("draft").unwrap();
        assert!(ops.switch_branch("main").is_err());
        assert_eq!(ops.current_branch().unwrap(), "draft");
        assert_eq!(
            std::fs::read_to_string(ops.root().join(FILE)).unwrap(),
            "draft\n"
        );
        ops.stage_all().unwrap();
        ops.commit("Save draft").unwrap();
        ops.switch_branch("main").unwrap();
        assert_eq!(ops.current_branch().unwrap(), "main");
        assert!(ops.switch_branch("--orphan").is_err());
    }

    #[test]
    fn stash_actions_keep_messages_and_report_invalid_indices() {
        let (_repo, ops) = fixture();
        std::fs::write(ops.root().join(FILE), "draft\n").unwrap();
        ops.git(&["stash", "push", "-m", "draft: local"]).unwrap();
        let saved = ops.stashes().unwrap();
        assert_eq!(saved.len(), 1);
        assert_eq!(saved[0].index, 0);
        assert!(saved[0].message.ends_with("draft: local"));
        assert!(ops.run_stash(1, StashAction::Drop).is_err());
        assert_eq!(ops.stashes().unwrap(), saved);
        ops.run_stash(0, StashAction::Apply).unwrap();
        assert!(ops.status().unwrap().has_changes());
        ops.git(&["stash", "push", "-m", "newest"]).unwrap();
        assert_eq!(ops.stashes().unwrap()[1].index, 1);
        ops.run_stash(1, StashAction::Drop).unwrap();
        ops.run_stash(0, StashAction::Pop).unwrap();
        assert!(ops.stashes().unwrap().is_empty());
        assert_eq!(
            std::fs::read_to_string(ops.root().join(FILE)).unwrap(),
            "draft\n"
        );
    }

    #[test]
    fn conflicts_use_repository_paths_and_reject_stale_selections() {
        let (_repo, ops) = fixture();
        let path = Path::new(FILE);
        ops.create_and_switch("other").unwrap();
        std::fs::write(ops.root().join(path), "other\n").unwrap();
        ops.stage_all().unwrap();
        ops.commit("Edit on branch").unwrap();
        ops.switch_branch("main").unwrap();
        std::fs::write(ops.root().join(path), "main\n").unwrap();
        ops.stage_all().unwrap();
        ops.commit("Edit on main").unwrap();
        assert!(ops.git(&["merge", "other"]).is_err());
        assert_eq!(
            ops.conflicts().unwrap(),
            vec![ConflictEntry {
                path: path.into(),
                conflict_count: 1,
                resolved: false,
            }]
        );
        let text = ops.conflict_text(path).unwrap();
        assert!(text.contains("<<<<<<<") && text.contains(">>>>>>>"));
        assert!(ops.conflict_text(Path::new("../outside")).is_err());
        std::fs::write(ops.root().join(path), "fixed\n").unwrap();
        ops.stage_all().unwrap();
        assert!(ops.conflicts().unwrap().is_empty());
        assert!(ops.conflict_text(path).is_err());
    }

    #[test]
    fn test_parse_porcelain_status() {
        let output = " M src/main.rs\n?? new_file.txt\nA  staged.rs\n D deleted.rs\n";
        let files = parse_porcelain_status(output);

        assert_eq!(files.len(), 4);
        assert_eq!(files[0].status, StatusKind::Modified);
        assert_eq!(files[0].path, PathBuf::from("src/main.rs"));
        assert_eq!(files[1].status, StatusKind::Untracked);
        assert_eq!(files[2].status, StatusKind::Added);
        assert_eq!(files[3].status, StatusKind::Deleted);
    }

    #[test]
    fn test_parse_porcelain_rename_uses_destination_path() {
        let output = "R  old/pipeline.yml -> new/pipeline.yml\n";
        let files = parse_porcelain_status(output);

        assert_eq!(files.len(), 1);
        assert_eq!(files[0].status, StatusKind::Renamed);
        assert_eq!(files[0].path, PathBuf::from("new/pipeline.yml"));
    }

    #[test]
    fn test_parse_porcelain_z_rename_uses_destination_path() {
        let output = "R  new/pipeline.yml\0old/pipeline.yml\0";
        let files = parse_porcelain_status(output);

        assert_eq!(files.len(), 1);
        assert_eq!(files[0].status, StatusKind::Renamed);
        assert_eq!(files[0].path, PathBuf::from("new/pipeline.yml"));
    }

    #[test]
    fn test_parse_porcelain_z_rename_keeps_unquoted_destination_path() {
        let output = "R  new -> name/pipeline file.yml\0old -> name/pipeline file.yml\0";
        let files = parse_porcelain_status(output);

        assert_eq!(files.len(), 1);
        assert_eq!(files[0].status, StatusKind::Renamed);
        assert_eq!(
            files[0].path,
            PathBuf::from("new -> name/pipeline file.yml")
        );
    }

    #[test]
    fn test_parse_porcelain_nested_untracked_files() {
        let output = "?? new-dir/pipeline.yml\n?? new-dir/nested/step.yml\n";
        let files = parse_porcelain_status(output);

        assert_eq!(files.len(), 2);
        assert_eq!(files[0].status, StatusKind::Untracked);
        assert_eq!(files[0].path, PathBuf::from("new-dir/pipeline.yml"));
        assert_eq!(files[1].status, StatusKind::Untracked);
        assert_eq!(files[1].path, PathBuf::from("new-dir/nested/step.yml"));
    }

    #[test]
    fn test_parse_porcelain_empty() {
        let files = parse_porcelain_status("");
        assert!(files.is_empty());
    }

    #[test]
    fn test_discover_current_repo() {
        let result = GitCliOps::discover(Path::new("."));
        assert!(result.is_ok(), "should discover git repo in workspace");

        let ops = result.unwrap();
        let branch = ops.current_branch();
        assert!(branch.is_ok(), "should get current branch");
        assert!(!branch.unwrap().is_empty());
    }

    #[test]
    fn test_discover_nonexistent() {
        let result = GitCliOps::discover(Path::new("/tmp/definitely-not-a-git-repo-abc123"));
        assert!(result.is_err());
    }

    #[test]
    fn test_status_in_current_repo() {
        let ops = GitCliOps::discover(Path::new(".")).unwrap();
        let status = ops.status();
        assert!(status.is_ok());
        assert!(!status.unwrap().branch.is_empty());
    }

    #[test]
    fn test_branches_in_current_repo() {
        let ops = GitCliOps::discover(Path::new(".")).unwrap();
        let branches = ops.branches();
        assert!(branches.is_ok());
        let branches = branches.unwrap();
        assert!(!branches.is_empty());
        assert!(branches.iter().any(|b| b.is_current));
    }

    #[test]
    fn test_log_in_current_repo() {
        let ops = GitCliOps::discover(Path::new(".")).unwrap();
        let log = ops.log(5);
        assert!(log.is_ok());
        let commits = log.unwrap();
        assert!(!commits.is_empty());
        assert!(!commits[0].id.is_empty());
        assert!(!commits[0].subject.is_empty());
    }

    #[test]
    fn test_parse_blame_porcelain() {
        let output = "abc123def4567890123456789012345678901234 1 1 1\nauthor John Doe\nauthor-mail <john@example.com>\nauthor-time 1700000000\nsummary Initial commit\n\tline content here\n";
        let lines = parse_blame_porcelain(output);
        assert_eq!(lines.len(), 1);
        assert_eq!(lines[0].author, "John Doe");
        assert_eq!(lines[0].line, 1);
        assert_eq!(lines[0].commit_id, "abc123de");
    }
}
