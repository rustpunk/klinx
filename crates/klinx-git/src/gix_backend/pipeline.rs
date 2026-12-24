//! Pipeline discovery and single-document operations on private checkouts. The server serializes
//! operations and rechecks branch, commit and document hash under one lock.
pub(super) mod switch;
pub(crate) mod sync;

use super::{GitCliOps, GitError, GitOps, PipelineStatus, limited, yaml_path};
use std::{fs, path::Path, process::Command};

const MAX_FILE: usize = 1024 * 1024;
type Result<T> = std::result::Result<T, GitError>;

fn denied() -> GitError {
    GitError::Operation("cannot safely operate on this pipeline".into())
}

fn command(ops: &GitCliOps, args: &[&str]) -> Result<Command> {
    if !ops.private {
        return Err(denied());
    }
    let mut cmd = ops.command(true);
    cmd.args(["--no-replace-objects", "--literal-pathspecs"])
        .args(args);
    Ok(cmd)
}

fn output_bytes(mut command: Command) -> Result<Vec<u8>> {
    limited::output(&mut command)
}

fn output(command: Command) -> Result<String> {
    String::from_utf8(output_bytes(command)?).map_err(|_| denied())
}

fn run(ops: &GitCliOps, args: &[&str]) -> Result<String> {
    output(command(ops, args)?)
}

fn clear(ops: &GitCliOps) -> Result<()> {
    for marker in [
        "MERGE_HEAD",
        "CHERRY_PICK_HEAD",
        "REVERT_HEAD",
        "REBASE_HEAD",
        "rebase-merge",
        "rebase-apply",
        "sequencer",
        "BISECT_LOG",
        "index.lock",
    ] {
        if !matches!(ops.root().join(".git").join(marker).symlink_metadata(),Err(err) if err.kind()==std::io::ErrorKind::NotFound)
        {
            return Err(denied());
        }
    }
    Ok(())
}

fn staged(ops: &GitCliOps) -> Result<bool> {
    let code = limited::quiet(&mut command(
        ops,
        &[
            "diff",
            "--cached",
            "--quiet",
            "--no-ext-diff",
            "--no-textconv",
            "--ignore-submodules=none",
            "HEAD",
            "--",
        ],
    )?)?
    .code();
    match code {
        Some(0) => Ok(false),
        Some(1) => Ok(true),
        _ => Err(denied()),
    }
}

fn branch_name(ops: &GitCliOps, reference: &str, prefix: &str) -> Result<String> {
    let value = run(ops, &["symbolic-ref", "--quiet", reference])?;
    let name = value
        .strip_suffix('\n')
        .and_then(|v| v.strip_prefix(prefix))
        .ok_or_else(denied)?;
    if name.is_empty() || name.starts_with('-') || name == "HEAD" {
        return Err(denied());
    }
    Ok(name.into())
}

fn default_branch(ops: &GitCliOps) -> Result<String> {
    branch_name(ops, "refs/remotes/origin/HEAD", "refs/remotes/origin/")
}

// Consider every intervening commit, including changes reverted in a later
// commit. A merge or an unexpected path invalidates the whole pending set.
fn only_pipeline(ops: &GitCliOps, path: &str, ahead: usize) -> Result<bool> {
    if ahead == 0 {
        return Ok(true);
    }
    let log = run(
        ops,
        &[
            "log",
            "--no-merges",
            "--format=%P",
            "--raw",
            "-z",
            "--no-renames",
            "--no-decorate",
            "--no-color",
            "--no-notes",
            "--no-show-signature",
            "--no-ext-diff",
            "--no-textconv",
            "HEAD",
            "--not",
            "--remotes=origin",
            "--",
        ],
    )?;
    let mut records = log.split_terminator('\0');
    for _ in 0..ahead {
        let parent = records.next().unwrap_or_default();
        if !matches!(parent.len(), 40 | 64) || !parent.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Ok(false);
        }
        let header = records.next().unwrap_or_default();
        if !(header.starts_with("\n:100644 100644 ") || header.starts_with("\n:100755 100755 "))
            || !header.ends_with(" M")
            || records.next() != Some(path)
        {
            return Ok(false);
        }
    }
    Ok(records.next().is_none())
}

pub(super) fn tracked_yaml_paths(ops: &GitCliOps, folder: Option<&str>) -> Result<Vec<String>> {
    // Stage metadata distinguishes symlinks and gitlinks without traversing
    // the working tree. Unrelated filenames may be arbitrary bytes on Linux.
    let index = output_bytes(command(ops, &["ls-files", "--stage", "-z", "--"])?)?;
    parse_index_in(&index, folder, |path| !for_channels(path))
}

/// A workspace can have thousands of channels with files of their own. None of
/// those is a pipeline.
fn for_channels(path: &str) -> bool {
    let name = path.rsplit('/').next().unwrap_or(path);
    name == "channel.cfg.yaml" || name.ends_with(".channel.yaml") || name.ends_with(".group.yaml")
}

pub(super) fn unmerged_yaml(
    ops: &GitCliOps,
    folder: Option<&str>,
    active: &Path,
) -> Result<Option<crate::UnmergedYaml>> {
    // Git operations affect the entire checkout. A pathspec here could
    // conceal a blocking conflict outside the authorized workspace.
    let index = output_bytes(command(
        ops,
        &["--no-optional-locks", "ls-files", "--unmerged", "-z", "--"],
    )?)?;
    parse_unmerged(&index, folder, yaml_path(active)?)
}

fn parse_unmerged(
    index: &[u8],
    folder: Option<&str>,
    active: &str,
) -> Result<Option<crate::UnmergedYaml>> {
    if index.is_empty() {
        return Ok(None);
    }
    let mut records = std::collections::BTreeMap::new();
    for record in index
        .strip_suffix(&[0])
        .ok_or_else(denied)?
        .split(|&b| b == 0)
    {
        let tab = record.iter().position(|&b| b == b'\t').ok_or_else(denied)?;
        let mut parts = record[..tab].split(|&b| b == b' ');
        let (Some(mode), Some(oid), Some(b"1" | b"2" | b"3"), None) =
            (parts.next(), parts.next(), parts.next(), parts.next())
        else {
            return Err(denied());
        };
        if !matches!(oid.len(), 40 | 64) || !oid.iter().all(u8::is_ascii_hexdigit) {
            return Err(denied());
        }
        // A type change can mix a regular file with a symlink. All
        // available stages must agree that this is a regular file.
        let regular = matches!(mode, b"100644" | b"100755");
        *records.entry(&record[tab + 1..]).or_insert(true) &= regular;
    }
    let mut paths = Vec::new();
    let mut other = false;
    for (raw, regular) in records {
        if regular
            && let Ok(name) = std::str::from_utf8(raw)
            && name.len() <= 1024
            && !name.chars().any(char::is_control)
            && yaml_path(Path::new(name)).is_ok()
            && folder.is_none_or(|prefix| {
                name.strip_prefix(prefix)
                    .is_some_and(|tail| tail.starts_with('/'))
            })
        {
            if name == active {
                paths.insert(0, name.to_owned());
                if paths.len() > 12 {
                    paths.pop();
                    other = true;
                }
                continue;
            }
            if paths.len() < 12 {
                paths.push(name.to_owned());
                continue;
            }
        }
        other = true;
    }
    Ok(Some(crate::UnmergedYaml { paths, other }))
}

pub(super) fn modified_yaml_paths(ops: &GitCliOps, folder: Option<&str>) -> Result<Vec<String>> {
    if filters_configured(&local_keys(ops)?) {
        return Err(denied());
    }
    // Inspect both sides of the index. A staged change and its working
    // reversal disappear from a combined HEAD diff.
    let mut cmd = command(
        ops,
        &[
            "--no-optional-locks",
            "status",
            "--porcelain=v1",
            "-z",
            "--no-renames",
            "--untracked-files=no",
            "--ignore-submodules=all",
            "--",
        ],
    )?;
    if let Some(folder) = folder {
        cmd.arg(folder);
    }
    let status = output_bytes(cmd)?;
    let mut paths = Vec::new();
    for record in status.split(|b| *b == 0) {
        if let [b' ' | b'M', b' ' | b'M', b' ', raw @ ..] = record
            && let Ok(name) = std::str::from_utf8(raw)
            && name.len() <= 1024
            && !name.chars().any(char::is_control)
            && yaml_path(Path::new(name)).is_ok()
            && folder.is_none_or(|prefix| {
                name.strip_prefix(prefix)
                    .is_some_and(|tail| tail.starts_with('/'))
            })
        {
            if paths.len() >= 1024 {
                return Err(denied());
            }
            paths.push(name.to_owned());
        }
    }
    Ok(paths)
}

pub(super) fn is_tracked_yaml(ops: &GitCliOps, path: &Path) -> Result<bool> {
    let file = yaml_path(path)?;
    let index = output_bytes(command(ops, &["ls-files", "--stage", "-z", "--", file])?)?;
    // A directory pathspec also matches its descendants.
    Ok(parse_index(&index)?.as_slice() == [file])
}

// Resolve only the exact regular entry in the current checkout. A directory
// pathspec could otherwise also select descendants.
fn review_entry(ops: &GitCliOps, file: &str) -> Result<Option<(String, String)>> {
    let index = output_bytes(command(ops, &["ls-files", "--stage", "-z", "--", file])?)?;
    if parse_index(&index)?.as_slice() != [file] {
        return Ok(None);
    }
    // Bind both size and content to the immutable object identified by Git.
    // Re-resolving :0:path could select a different entry between reads.
    let entry = String::from_utf8(index).map_err(|_| denied())?;
    let oid = entry
        .split(' ')
        .nth(1)
        .filter(|id| matches!(id.len(), 40 | 64) && id.bytes().all(|b| b.is_ascii_hexdigit()))
        .ok_or_else(denied)?;
    let size = run(ops, &["cat-file", "-s", oid])?;
    if size.trim().parse::<usize>().map_err(|_| denied())? > MAX_FILE {
        return Ok(None);
    }
    let blob = oid.to_owned();
    Ok(Some((entry, blob)))
}

pub(super) fn yaml_at_index(ops: &GitCliOps, path: &Path, entry: &str) -> Result<String> {
    let file = yaml_path(path)?;
    let (current, blob) = review_entry(ops, file)?.ok_or_else(denied)?;
    if current != entry {
        return Err(denied());
    }
    let text = run(ops, &["cat-file", "blob", &blob])?;
    if text.len() > MAX_FILE || text.contains('\0') {
        return Err(denied());
    }
    Ok(text)
}

fn parse_index(index: &[u8]) -> Result<Vec<String>> {
    parse_index_in(index, None, |_| true)
}

fn parse_index_in(
    mut index: &[u8],
    folder: Option<&str>,
    wanted: impl Fn(&str) -> bool,
) -> Result<Vec<String>> {
    let mut paths = Vec::new();
    while !index.is_empty() {
        let end = index.iter().position(|&b| b == 0).ok_or_else(denied)?;
        let entry = &index[..end];
        index = &index[end + 1..];
        let tab = entry.iter().position(|&b| b == b'\t').ok_or_else(denied)?;
        let header = &entry[..tab];
        if !header.ends_with(b" 0") {
            return Err(denied());
        }
        if !(header.starts_with(b"100644 ") || header.starts_with(b"100755 ")) {
            continue;
        }
        let Ok(path) = std::str::from_utf8(&entry[tab + 1..]) else {
            continue;
        };
        if let Some(folder) = folder
            && !path
                .strip_prefix(folder)
                .is_some_and(|rest| rest.starts_with('/'))
        {
            continue;
        }
        if path.chars().any(char::is_control)
            || yaml_path(Path::new(path)).is_err()
            || !wanted(path)
        {
            continue;
        }
        if path.len() > 1024 || paths.len() >= 1024 {
            return Err(denied());
        }
        paths.push(path.to_owned());
    }
    Ok(paths)
}

pub(super) fn reference(ops: &GitCliOps) -> Result<(String, String)> {
    let branch = branch_name(ops, "HEAD", "refs/heads/")?;
    let head = run(ops, &["rev-parse", "--verify", "HEAD^{commit}"])?
        .trim_end()
        .to_owned();
    Ok((branch, head))
}

fn local_keys(ops: &GitCliOps) -> Result<String> {
    run(ops, &["config", "--name-only", "--list", "-z"])
}

fn filters_configured(keys: &str) -> bool {
    keys.split_terminator('\0')
        .any(|key| key.starts_with("filter."))
}

pub(super) fn status(ops: &GitCliOps, path: &Path) -> Result<PipelineStatus> {
    let file = yaml_path(path)?;
    // Even a read-only diff or hash-object may invoke a configured clean driver.
    if filters_configured(&local_keys(ops)?) {
        return Err(denied());
    }
    let (branch, head) = reference(ops)?;
    let default_branch = default_branch(ops)?;
    let before = ops.yaml_at_commit(&head, path, MAX_FILE)?;
    let working = ops.root().join(path);
    if working.canonicalize().map_err(|_| denied())? != working {
        return Err(denied());
    }
    let meta = working.symlink_metadata().map_err(|_| denied())?;
    if !meta.is_file() || meta.len() > MAX_FILE as u64 {
        return Err(denied());
    }
    let after = fs::read_to_string(&working).map_err(|_| denied())?;
    if after.contains('\0') {
        return Err(denied());
    }
    let patch = |revisions: &[&str]| {
        // A timestamp-only change can make even a read-only diff rewrite
        // the index stat cache. Disable that refresh explicitly.
        let mut args = vec![
            "--no-optional-locks",
            "-c",
            "diff.autoRefreshIndex=false",
            "diff",
            "--no-color",
            "--text",
            "--no-ext-diff",
            "--no-textconv",
            "--no-renames",
        ];
        args.extend_from_slice(revisions);
        args.extend(["--", file]);
        run(ops, &args)
    };
    let diff = patch(&["HEAD"])?;
    let staged = staged(ops)?;
    let index_review = if staged && let Some((entry, _)) = review_entry(ops, file)? {
        Some(crate::IndexReview {
            entry,
            staged: patch(&["--cached", "HEAD"])?,
            unstaged: patch(&[])?,
        })
    } else {
        None
    };
    let ahead = run(
        ops,
        &[
            "rev-list",
            "--count",
            "HEAD",
            "--not",
            "--remotes=origin",
            "--",
        ],
    )?
    .trim()
    .parse()
    .map_err(|_| denied())?;
    let eligible = branch != default_branch
        && !staged
        && clear(ops).is_ok()
        && only_pipeline(ops, file, ahead)?;
    // .gitattributes can silently rewrite a file through clean filters, EOL
    // normalization or encodings. Never commit text different from the review.
    let can_commit = eligible
        && !diff.is_empty()
        && before != after
        && !diff.lines().any(|line| line.starts_with("old mode "))
        && run(ops, &["hash-object", "--no-filters", "--", file])?
            == run(ops, &["hash-object", "--", file])?;
    // A partial stage can be the only remaining copy of a user's edits.
    // Unstage only when the entire selected blob is also on disk.
    let index_edit_entry = if can_commit {
        review_entry(ops, file)?.map(|(entry, _)| entry)
    } else if let Some(review) = &index_review
        && branch != default_branch
        && !review.staged.is_empty()
        && review.unstaged.is_empty()
        && !review
            .staged
            .lines()
            .any(|line| line.starts_with("old mode "))
        && clear(ops).is_ok()
        && yaml_at_index(ops, path, &review.entry).is_ok_and(|text| text == after)
    {
        Some(review.entry.clone())
    } else {
        None
    };
    // Counting unpublished commits across origin does not establish whether
    // the same-named branch can fast-forward. Preserve that distinction after
    // the user refreshes status or opens another tab.
    let can_publish = eligible
        && ahead > 0
        && diff.is_empty()
        && before == after
        && run(
            ops,
            &[
                "for-each-ref",
                "--format=%(refname)",
                "--count=1",
                &format!("--no-merged={head}"),
                &format!("refs/remotes/origin/{branch}"),
            ],
        )?
        .is_empty();
    let pending_base = can_publish
        .then(|| {
            run(ops, &["rev-parse", "--verify", &format!("{head}~{ahead}")])
                .map(|oid| oid.trim_end().to_owned())
        })
        .transpose()?;
    let pending_diff = if let Some(base) = pending_base.as_deref() {
        patch(&[base, &head])?
    } else {
        String::new()
    };
    Ok(PipelineStatus {
        pending_diff,
        pending_base,
        branch,
        head,
        default_branch,
        diff,
        staged,
        index_review,
        index_edit_entry,
        ahead,
        can_commit,
        can_publish,
    })
}

fn vacant_branch(ops: &GitCliOps, name: &str) -> Result<String> {
    if name.is_empty()
        || name.len() > 240
        || name.starts_with('-')
        || name == "HEAD"
        || name == "@"
        || name == default_branch(ops)?
        || staged(ops)?
    {
        return Err(denied());
    }
    clear(ops)?;
    branch_name(ops, "HEAD", "refs/heads/")?;
    let local = format!("refs/heads/{name}");
    let remote = format!("refs/remotes/origin/{name}");
    run(ops, &["check-ref-format", &local])?;
    if !run(
        ops,
        &[
            "for-each-ref",
            "--format=%(refname)",
            "--count=1",
            &local,
            &remote,
        ],
    )?
    .is_empty()
    {
        return Err(denied());
    }
    Ok(local)
}

pub(super) fn branch(ops: &GitCliOps, name: &str) -> Result<()> {
    let local = vacant_branch(ops, name)?;
    // Both refs point to the same commit. Moving symbolic HEAD avoids writing
    // the working tree or running checkout filters on unrelated files.
    run(ops, &["branch", "--no-track", "--", name, "HEAD"])?;
    run(ops, &["symbolic-ref", "HEAD", &local])?;
    Ok(())
}

pub(super) fn commit(
    ops: &GitCliOps,
    path: &Path,
    message: &str,
    login: &str,
    user_id: u64,
) -> Result<()> {
    if user_id == 0
        || login.is_empty()
        || login.len() > 128
        || !login
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
    {
        return Err(denied());
    }
    let email = format!("{user_id}+{login}@users.noreply.github.com");
    commit_as(ops, path, message, login, &email)
}

pub(super) fn commit_tangled(
    ops: &GitCliOps,
    path: &Path,
    message: &str,
    account_did: &str,
) -> Result<()> {
    if !super::hosted::valid_plc_did(account_did) {
        return Err(denied());
    }
    // Tangled maps the literal DID in the email field to the linked account.
    commit_as(ops, path, message, account_did, account_did)
}

fn commit_as(ops: &GitCliOps, path: &Path, message: &str, name: &str, email: &str) -> Result<()> {
    if message.trim().is_empty()
        || message.len() > 4096
        || message.contains('\0')
        || !status(ops, path)?.can_commit
    {
        return Err(denied());
    }
    // Git's --only path commit uses a temporary index and rolls it back on error.
    let mut cmd = command(
        ops,
        &[
            "commit",
            "--only",
            "--no-gpg-sign",
            "--cleanup=verbatim",
            "-m",
            message,
            "--",
            yaml_path(path)?,
        ],
    )?;
    cmd.env("GIT_AUTHOR_NAME", name)
        .env("GIT_AUTHOR_EMAIL", email)
        .env("GIT_COMMITTER_NAME", name)
        .env("GIT_COMMITTER_EMAIL", email);
    output(cmd)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::super::tests::{TestRepo, fixture};
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    fn setup() -> (TestRepo, GitCliOps) {
        let (repo, ops) = fixture();
        for file in ["nested/[a].yaml", "nested/a.yaml"] {
            fs::write(repo.0.join(file), "original\n").unwrap();
        }
        ops.stage_all().unwrap();
        ops.commit("pipeline fixture").unwrap();
        ops.git(&["update-ref", "refs/remotes/origin/main", "HEAD"])
            .unwrap();
        ops.git(&[
            "symbolic-ref",
            "refs/remotes/origin/HEAD",
            "refs/remotes/origin/main",
        ])
        .unwrap();
        let private = GitCliOps::private_checkout(&repo.0).unwrap();
        (repo, private)
    }

    #[test]
    fn tangled_commit_uses_the_linked_did_and_only_the_selected_file() {
        let (repo, ops) = setup();
        let path = Path::new("nested/[a].yaml");
        let did = "did:plc:abcdefghijklmnopqrstuvwx";
        fs::write(repo.0.join(path), "edited\n").unwrap();
        fs::write(repo.0.join("nested/a.yaml"), "unrelated\n").unwrap();
        assert!(ops.pipeline_commit_tangled(path, "edit", did).is_err());
        ops.pipeline_branch("test/tangled").unwrap();
        let before = ops.pipeline_status(path).unwrap();
        for invalid in [
            "",
            "alice",
            "did:web:example.org",
            "did:plc:short",
            "did:plc:abcdefghijklmnopqrstuvw1",
            "did:plc:abcdefghijklmnopqrstuvwX",
            "did:plc:abcdefghijklmnopqrstuvw\n",
        ] {
            assert!(ops.pipeline_commit_tangled(path, "edit", invalid).is_err());
        }
        for message in [" ", "nul\0byte", &"x".repeat(4097)] {
            assert!(ops.pipeline_commit_tangled(path, message, did).is_err());
        }
        assert_eq!(ops.pipeline_status(path).unwrap().head, before.head);
        ops.pipeline_commit_tangled(path, "edit", did).unwrap();
        assert_eq!(
            run(&ops, &["log", "-1", "--format=%an <%ae>%n%cn <%ce>"]).unwrap(),
            format!("{did} <{did}>\n").repeat(2)
        );
        let committed = ops.pipeline_status(path).unwrap();
        assert!(committed.can_publish);
        assert_eq!(committed.pending_diff, before.diff);
        assert_eq!(
            ops.yaml_at_commit(&committed.head, Path::new("nested/a.yaml"), 100)
                .unwrap(),
            "original\n"
        );
    }

    #[test]
    fn catalog_reads_only_regular_indexed_yaml_in_a_private_checkout() {
        let (repo, ops) = setup();
        assert!(
            GitCliOps::discover(&repo.0)
                .unwrap()
                .tracked_yaml_paths()
                .is_err()
        );
        for name in [
            "--file.yml",
            "not-yaml.txt",
            "nested/é.yaml",
            "bad\nname.yaml",
        ] {
            fs::write(repo.0.join(name), "file\n").unwrap();
        }
        std::os::unix::fs::symlink("nested/a.yaml", repo.0.join("link.yaml")).unwrap();
        ops.stage_all().unwrap();
        fs::write(repo.0.join("untracked.yaml"), "file\n").unwrap();
        let index = repo.0.join(".git/index");
        let before = fs::read(&index).unwrap();
        assert_eq!(
            ops.tracked_yaml_paths().unwrap(),
            [
                "--file.yml",
                "nested/[a].yaml",
                "nested/a.yaml",
                "nested/with spaces.yaml",
                "nested/é.yaml",
            ]
        );
        for file in ["nested/[a].yaml", "--file.yml", "nested/é.yaml"] {
            assert!(ops.is_tracked_yaml(Path::new(file)).unwrap());
        }
        for file in ["link.yaml", "untracked.yaml", "nested/*.yaml"] {
            assert!(!ops.is_tracked_yaml(Path::new(file)).unwrap());
        }
        assert_eq!(fs::read(index).unwrap(), before);
    }

    #[test]
    fn catalog_rejects_partial_conflicted_and_oversized_indexes() {
        let entry = |path: &str| format!("100755 {} 0\t{path}\0", "a".repeat(40));
        let one = entry("a.yaml");
        assert!(parse_index(&one.as_bytes()[..one.len() - 1]).is_err());
        assert!(parse_index(one.replace(" 0\t", " 2\t").as_bytes()).is_err());
        assert!(parse_index(one.repeat(1025).as_bytes()).is_err());
        let index = one.repeat(1025) + &entry("nested-other/a.yml") + &entry("nested/a.yml");
        assert_eq!(
            parse_index_in(index.as_bytes(), Some("nested"), |_| true).unwrap(),
            ["nested/a.yml"]
        );
        assert!(
            parse_index_in(
                index.replacen(" 0\t", " 2\t", 1).as_bytes(),
                Some("nested"),
                |_| true
            )
            .is_err()
        );
        assert!(parse_index(entry(&format!("{}.yml", "é".repeat(511))).as_bytes()).is_err());
        assert_eq!(
            parse_index(one.repeat(1024).as_bytes()).unwrap().len(),
            1024
        );
        assert_eq!(
            parse_index(b"160000 abc 0\tsub.yaml\x00100644 abc 0\t\xff.yaml\0").unwrap(),
            Vec::<String>::new()
        );
    }

    #[test]
    fn thousands_of_channels_do_not_crowd_out_the_pipelines() {
        let (repo, ops) = setup();
        for i in 0..1_100 {
            let folder = repo.0.join(format!("channel/c{i}"));
            fs::create_dir_all(&folder).unwrap();
            fs::write(folder.join("channel.cfg.yaml"), "").unwrap();
        }
        for file in [
            "channel/c1/a.channel.yaml",
            "g.group.yaml",
            "my-channel.yaml",
        ] {
            fs::write(repo.0.join(file), "").unwrap();
        }
        let before = ops.tracked_yaml_paths().unwrap();
        run(&ops, &["add", "channel", "g.group.yaml", "my-channel.yaml"]).unwrap();
        let mut after = ops.tracked_yaml_paths().unwrap();
        after.retain(|path| !before.contains(path));
        assert_eq!(after, ["my-channel.yaml"]);
        // One of them can still be asked about by name.
        let one = Path::new("channel/c1/channel.cfg.yaml");
        assert!(ops.is_tracked_yaml(one).unwrap());
    }

    #[test]
    fn reviewed_index_actions_preserve_literal_siblings_and_unique_staged_bytes() {
        let (repo, ops) = setup();
        let path = Path::new("nested/[a].yaml");
        let sibling = Path::new("nested/a.yaml");
        fs::write(repo.0.join(path), "edited\n").unwrap();
        fs::write(repo.0.join(sibling), "other\n").unwrap();
        let status = || ops.pipeline_status(path).unwrap();
        assert!(status().index_edit_entry.is_none());
        ops.pipeline_branch("feature/review").unwrap();
        let before = status();
        assert!(before.index_edit_entry.is_some());
        ops.stage(&[path]).unwrap();
        let staged = status();
        assert!(!staged.can_commit);
        assert!(staged.index_edit_entry.is_some());
        assert_ne!(staged.index_edit_entry, before.index_edit_entry);
        assert_eq!(
            run(&ops, &["diff", "--cached", "--name-only"]).unwrap(),
            "nested/[a].yaml\n"
        );
        fs::write(repo.0.join(path), "changed again\n").unwrap();
        assert!(status().index_edit_entry.is_none());
        fs::write(repo.0.join(path), "edited\n").unwrap();
        ops.stage(&[sibling]).unwrap();
        let other = review_entry(&ops, "nested/a.yaml").unwrap();
        assert!(status().index_edit_entry.is_some());
        ops.unstage(&[path]).unwrap();
        assert_eq!(review_entry(&ops, "nested/a.yaml").unwrap(), other);
        let after = status();
        assert_eq!(before.head, after.head);
        assert_eq!(after.diff, before.diff);
        assert!(after.index_edit_entry.is_none());
        assert_eq!(fs::read_to_string(repo.0.join(path)).unwrap(), "edited\n");
    }

    #[test]
    fn branch_and_commit_only_the_reviewed_file() {
        let (repo, ops) = setup();
        let path = Path::new("nested/[a].yaml");
        let other = repo.0.join("nested/a.yaml");
        fs::write(&other, "local\n").unwrap();
        fs::write(repo.0.join(path), "edited\n").unwrap();
        let status = ops.pipeline_status(path).unwrap();
        assert_eq!(status.default_branch, "main");
        assert_eq!(status.ahead, 0);
        assert!(status.diff.contains("+edited"));
        assert!(!status.diff.contains("+local"));
        assert!(!status.can_commit);
        assert!(ops.pipeline_commit(path, "first", "alice", 42).is_err());
        let hooks = repo.0.join(".git/no-hooks");
        fs::create_dir_all(&hooks).unwrap();
        for hook in ["pre-commit", "commit-msg", "post-checkout"] {
            let file = hooks.join(hook);
            fs::write(&file, "#!/bin/sh\nexit 1\n").unwrap();
            fs::set_permissions(&file, fs::Permissions::from_mode(0o700)).unwrap();
        }
        ops.pipeline_branch("test/edits").unwrap();
        let review = ops.pipeline_status(path).unwrap();
        assert_eq!(review.branch, "test/edits");
        assert_eq!(review.head, status.head);
        assert_eq!(review.diff, status.diff);
        assert!(review.can_commit);
        assert!(!review.can_publish);
        ops.pipeline_commit(path, "first", "alice", 42).unwrap();
        let author = run(&ops, &["log", "-1", "--format=%an <%ae>%n%cn <%ce>"]).unwrap();
        assert_eq!(
            author,
            "alice <42+alice@users.noreply.github.com>\n".repeat(2)
        );
        let committed = ops.pipeline_status(path).unwrap();
        assert_eq!(committed.ahead, 1);
        assert!(committed.can_publish);
        assert!(committed.diff.is_empty());
        assert_eq!(committed.pending_diff, review.diff);
        assert_eq!(committed.pending_base.as_ref(), Some(&review.head));
        assert!(!committed.can_commit);
        assert_eq!(
            ops.yaml_at_commit(&committed.head, path, 100).unwrap(),
            "edited\n"
        );
        assert_eq!(
            ops.yaml_at_commit(&committed.head, Path::new("nested/a.yaml"), 100)
                .unwrap(),
            "original\n"
        );
        assert_eq!(fs::read_to_string(other).unwrap(), "local\n");
        assert!(
            !ops.pipeline_status(Path::new("nested/a.yaml"))
                .unwrap()
                .can_publish
        );
        assert!(
            ops.push_pipeline(
                crate::HostedRepository::GitHub {
                    origin: "http://127.0.0.1:1",
                    full_name: "org/project"
                },
                "dummy",
                path,
                "wrong",
                &committed.head
            )
            .is_err()
        );
        assert!(
            ops.push_pipeline(
                crate::HostedRepository::GitHub {
                    origin: "http://127.0.0.1:1",
                    full_name: "org/project"
                },
                "dummy",
                path,
                "test/edits",
                &status.head
            )
            .is_err()
        );
        fs::write(repo.0.join(path), "edited twice\n").unwrap();
        ops.pipeline_commit(path, "second", "alice", 42).unwrap();
        let pending = ops.pipeline_status(path).unwrap();
        assert!(pending.can_publish);
        assert_eq!(pending.pending_base.as_ref(), Some(&review.head));
        assert!(pending.pending_diff.contains("-original"));
        assert!(pending.pending_diff.contains("+edited twice"));
        ops.git(&["update-ref", "refs/remotes/origin/test/edits", "HEAD"])
            .unwrap();
        let published = ops.pipeline_status(path).unwrap();
        assert_eq!(published.ahead, 0);
        assert!(!published.can_publish);
    }

    #[test]
    fn unmerged_yaml_requires_regular_scoped_stages_and_prioritizes_active() {
        let entry = |mode: &str, stage: u8, name: &str| {
            format!("{mode} {} {stage}\t{name}\0", "a".repeat(40))
        };
        let parse = |raw: &[u8]| parse_unmerged(raw, Some("nested"), "nested/z.yml");
        assert_eq!(parse(b"").unwrap(), None);
        let mut raw = entry("100644", 2, "nested-other/a.yml");
        raw += &entry("100644", 1, "nested/link.yml");
        raw += &entry("120000", 3, "nested/link.yml");
        raw += &entry("100644", 2, "nested/.git/a.yml");
        raw += &entry("100644", 2, "nested/a\n.yml");
        raw += &entry("100644", 2, "nested/a.sql");
        let hidden = parse(raw.as_bytes()).unwrap().unwrap();
        assert!(hidden.paths.is_empty() && hidden.other);
        for i in 0..12 {
            raw += &entry("100644", 2, &format!("nested/{i}.yaml"));
        }
        raw += &entry("100755", 1, "nested/z.yml");
        raw += &entry("100644", 3, "nested/z.yml");
        let review = parse(raw.as_bytes()).unwrap().unwrap();
        assert_eq!(review.paths.len(), 12);
        assert_eq!(review.paths[0], "nested/z.yml");
        assert!(review.other);
        assert!(parse(&raw.as_bytes()[..raw.len() - 1]).is_err());
        assert!(parse(entry("100644", 0, "nested/a.yml").as_bytes()).is_err());
    }

    #[test]
    fn unmerged_yaml_reads_only_private_index_even_when_working_file_is_absent() {
        let (repo, ops) = setup();
        let file = "nested/[a].yaml";
        let path = Path::new(file);
        let local = GitCliOps::discover(&repo.0).unwrap();
        assert!(local.unmerged_yaml_in(None, path).is_err());
        assert_eq!(ops.unmerged_yaml_in(None, path).unwrap(), None);
        local.git(&["checkout", "-b", "side"]).unwrap();
        fs::write(repo.0.join(path), "side\n").unwrap();
        local.stage_all().unwrap();
        local.commit("side").unwrap();
        local.git(&["checkout", "-"]).unwrap();
        fs::write(repo.0.join(path), "local\n").unwrap();
        local.stage_all().unwrap();
        local.commit("local").unwrap();
        assert!(local.git(&["merge", "side"]).is_err());
        fs::remove_file(repo.0.join(path)).unwrap();
        let index = repo.0.join(".git/index");
        let before = fs::read(&index).unwrap();
        let review = ops.unmerged_yaml_in(Some("nested"), path).unwrap().unwrap();
        assert_eq!(review.paths, [file]);
        assert!(!review.other);
        assert_eq!(fs::read(index).unwrap(), before);
        assert!(!repo.0.join(path).exists());
    }

    #[test]
    fn modified_yaml_is_scoped_tracked_and_preserves_the_index() {
        let (repo, ops) = setup();
        let included = "nested/[a].yaml";
        let sibling = "nested/a.yaml";
        let outside = "nested-other/a.yaml";
        fs::create_dir(repo.0.join("nested-other")).unwrap();
        fs::write(repo.0.join(outside), "outside").unwrap();
        ops.stage_all().unwrap();
        ops.commit("second folder").unwrap();
        assert!(ops.modified_yaml_paths_in(None).unwrap().is_empty());
        for path in [
            included,
            sibling,
            outside,
            "nested/private.yaml",
            "notes.txt",
        ] {
            fs::write(repo.0.join(path), "changed").unwrap();
        }
        ops.stage(&[Path::new(included)]).unwrap();
        let index = repo.0.join(".git/index");
        let before = fs::read(&index).unwrap();
        assert_eq!(
            ops.modified_yaml_paths_in(Some("nested")).unwrap(),
            [included, sibling]
        );
        fs::write(repo.0.join(included), "original\n").unwrap();
        assert_eq!(
            ops.modified_yaml_paths_in(Some("nested")).unwrap(),
            [included, sibling]
        );
        assert!(
            ops.modified_yaml_paths_in(None)
                .unwrap()
                .contains(&outside.to_owned())
        );
        assert_eq!(fs::read(index).unwrap(), before);
    }

    #[test]
    fn review_does_not_refresh_index_metadata_for_an_unchanged_file() {
        let (repo, ops) = setup();
        let path = Path::new("nested/[a].yaml");
        let sibling = Path::new("nested/a.yaml");
        fs::write(repo.0.join(sibling), "unrelated\n").unwrap();
        ops.stage(&[sibling]).unwrap();
        let index = repo.0.join(".git/index");
        let bytes = fs::read(&index).unwrap();
        fs::File::open(repo.0.join(path))
            .unwrap()
            .set_modified(std::time::UNIX_EPOCH + std::time::Duration::from_secs(100))
            .unwrap();
        let status = ops.pipeline_status(path).unwrap();
        let review = status.index_review.unwrap();
        assert!(status.diff.is_empty() && review.staged.is_empty() && review.unstaged.is_empty());
        assert!(
            fs::read(index).unwrap() == bytes,
            "Git refreshed index metadata"
        );
    }

    #[test]
    fn index_snapshot_is_bound_to_the_selected_regular_entry() {
        let (repo, ops) = setup();
        let path = Path::new("nested/[a].yaml");
        let other = Path::new("nested/a.yaml");
        let first = "city: Zürich\r\n";
        fs::write(repo.0.join(path), first).unwrap();
        ops.stage(&[path]).unwrap();
        fs::write(repo.0.join(path), "working\n").unwrap();
        let entry = ops
            .pipeline_status(path)
            .unwrap()
            .index_review
            .unwrap()
            .entry;
        let bytes = fs::read(repo.0.join(".git/index")).unwrap();
        assert_eq!(ops.yaml_at_index(path, &entry).unwrap(), first);
        assert!(ops.yaml_at_index(other, &entry).is_err());
        assert!(ops.yaml_at_index(Path::new("nested"), &entry).is_err());
        assert_eq!(fs::read(repo.0.join(".git/index")).unwrap(), bytes);
        run(
            &ops,
            &["update-index", "--chmod=+x", "--", "nested/[a].yaml"],
        )
        .unwrap();
        assert!(ops.yaml_at_index(path, &entry).is_err());
        ops.stage(&[path]).unwrap();
        assert!(ops.yaml_at_index(path, &entry).is_err());
    }

    #[test]
    fn index_review_separates_reverted_working_edits_on_a_literal_path() {
        let (repo, ops) = setup();
        let path = Path::new("nested/[a].yaml");
        assert!(ops.pipeline_status(path).unwrap().index_review.is_none());
        let other = Path::new("nested/a.yaml");
        fs::write(repo.0.join(other), "unrelated\n").unwrap();
        fs::write(repo.0.join(path), "indexed\n").unwrap();
        ops.stage(&[path, other]).unwrap();
        fs::write(repo.0.join(path), "original\n").unwrap();
        let index = repo.0.join(".git/index");
        let bytes = fs::read(&index).unwrap();
        let status = ops.pipeline_status(path).unwrap();
        assert!(status.staged && !status.can_commit && !status.can_publish);
        assert!(status.diff.is_empty());
        let review = status.index_review.unwrap();
        assert!(review.staged.contains("-original\n+indexed"));
        assert!(review.unstaged.contains("-indexed\n+original"));
        for diff in [review.staged, review.unstaged] {
            assert!(!diff.contains("unrelated") && !diff.contains("nested/a.yaml"));
        }
        assert_eq!(fs::read(&index).unwrap(), bytes);
        fs::write(repo.0.join(path), vec![b'a'; MAX_FILE + 1]).unwrap();
        ops.stage(&[path]).unwrap();
        fs::write(repo.0.join(path), "original\n").unwrap();
        let status = ops.pipeline_status(path).unwrap();
        assert!(status.staged && status.index_review.is_none());
    }

    #[test]
    fn invalid_states_do_not_touch_head_or_index() {
        let (repo, ops) = setup();
        let path = Path::new("nested/[a].yaml");
        ops.git(&["update-ref", "refs/remotes/origin/topic", "HEAD"])
            .unwrap();
        for branch in [
            "topic",
            "main",
            "--orphan",
            "HEAD",
            "bad..name",
            "@{-1}",
            "@",
        ] {
            assert!(ops.pipeline_branch(branch).is_err(), "{branch}");
        }
        ops.pipeline_branch("edits").unwrap();
        fs::write(repo.0.join(path), "edits\n").unwrap();
        fs::write(repo.0.join("nested/a.yaml"), "other\n").unwrap();
        ops.stage(&[Path::new("nested/a.yaml")]).unwrap();
        let staged = ops.pipeline_status(path).unwrap();
        assert!(staged.staged);
        let selected = staged.index_review.as_ref().unwrap();
        assert!(selected.staged.is_empty());
        assert_eq!(selected.unstaged, staged.diff);
        assert!(!staged.can_commit);
        let index = repo.0.join(".git/index");
        let saved_index = fs::read(&index).unwrap();
        assert!(ops.pipeline_commit(path, "message", "alice", 42).is_err());
        assert_eq!(fs::read(&index).unwrap(), saved_index);
        ops.unstage(&[Path::new("nested/a.yaml")]).unwrap();
        let merge = repo.0.join(".git/MERGE_HEAD");
        fs::write(&merge, &staged.head).unwrap();
        assert!(ops.pipeline_commit(path, "message", "alice", 42).is_err());
        fs::remove_file(merge).unwrap();
        for (message, login, id) in [
            (" ", "name", 1),
            ("subject", "", 3),
            ("subject", "alice", 0),
            ("message", "alice <fake>", 1),
        ] {
            assert!(ops.pipeline_commit(path, message, login, id).is_err());
        }
        fs::write(repo.0.join(".gitattributes"), "*.yaml text eol=lf\n").unwrap();
        fs::write(repo.0.join(path), "changed\r\n").unwrap();
        assert!(!ops.pipeline_status(path).unwrap().can_commit);
        assert!(ops.pipeline_commit(path, "normalize", "alice", 42).is_err());
        assert_eq!(ops.pipeline_status(path).unwrap().head, staged.head);
        assert!(ops.pipeline_status(Path::new("missing.yml")).is_err());
        assert!(ops.pipeline_status(Path::new(".git/config")).is_err());
        assert!(ops.pipeline_status(Path::new("nested/../a.yaml")).is_err());
        ops.git(&["checkout", "--detach"]).unwrap();
        assert!(ops.pipeline_status(path).is_err());
    }

    #[test]
    fn diverged_tracking_tip_blocks_publication_but_allows_a_new_branch() {
        let (repo, ops) = setup();
        let local = GitCliOps::discover(&repo.0).unwrap();
        let path = Path::new("nested/a.yaml");
        let base = ops.pipeline_ref().unwrap().1;
        ops.pipeline_branch("orders").unwrap();
        fs::write(repo.0.join(path), "local\n").unwrap();
        local.stage_all().unwrap();
        let ours = local.commit("Local change").unwrap().id;
        assert!(ops.pipeline_status(path).unwrap().can_publish);
        local
            .git(&["update-ref", "refs/remotes/origin/orders", &base])
            .unwrap();
        assert!(ops.pipeline_status(path).unwrap().can_publish);
        local.git(&["checkout", "-qb", "peer", &base]).unwrap();
        fs::write(repo.0.join(path), "peer\n").unwrap();
        local.stage_all().unwrap();
        let theirs = local.commit("Independent change").unwrap().id;
        local.git(&["checkout", "-q", "orders"]).unwrap();
        local
            .git(&["update-ref", "refs/remotes/origin/orders", &theirs])
            .unwrap();
        assert_eq!(ops.pipeline_incoming(path).unwrap().state, "diverged");
        let status = ops.pipeline_status(path).unwrap();
        assert_eq!(status.ahead, 1);
        assert!(!status.can_publish);
        assert!(status.pending_base.is_none());
        assert!(ops.pull_pipeline(path, "orders", &ours, &theirs).is_err());
        ops.pipeline_branch("recovery/orders").unwrap();
        let recovered = ops.pipeline_status(path).unwrap();
        assert_eq!(recovered.head, ours);
        assert!(recovered.can_publish);
        assert_eq!(fs::read_to_string(repo.0.join(path)).unwrap(), "local\n");
    }

    #[test]
    fn unpublished_history_rejects_reverted_other_paths_and_merges() {
        let (repo, ops) = setup();
        let path = Path::new("nested/[a].yaml");
        ops.pipeline_branch("edits").unwrap();
        let other = repo.0.join("nested/a.yaml");
        for text in ["other\n", "original\n"] {
            fs::write(&other, text).unwrap();
            ops.stage_all().unwrap();
            ops.commit("other path").unwrap();
        }
        assert!(!ops.pipeline_status(path).unwrap().can_publish);
        fs::write(repo.0.join(path), "new\n").unwrap();
        assert!(!ops.pipeline_status(path).unwrap().can_commit);
        ops.stage_all().unwrap();
        ops.commit("selected pipeline").unwrap();
        assert!(!ops.pipeline_status(path).unwrap().can_publish);
        ops.git(&["update-ref", "refs/remotes/origin/upstream", "HEAD"])
            .unwrap();
        ops.git(&["checkout", "-b", "other"]).unwrap();
        fs::write(repo.0.join(path), "next\n").unwrap();
        ops.stage_all().unwrap();
        ops.commit("incoming").unwrap();
        ops.git(&["checkout", "edits"]).unwrap();
        ops.git(&["merge", "--no-ff", "-m", "merge", "other"])
            .unwrap();
        assert!(!ops.pipeline_status(path).unwrap().can_publish);
    }
}
