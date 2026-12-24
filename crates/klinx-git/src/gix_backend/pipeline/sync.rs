//! Review the current branch's origin tracking ref. Applying that review
//! performs only local Git operations under the caller's checkout lock.
use super::*;
use crate::Incoming;
use std::{ffi::OsStr, os::unix::ffi::OsStrExt};

pub(crate) fn tracking(ops: &GitCliOps, branch: &str) -> Result<String> {
    if branch_name(ops, "HEAD", "refs/heads/")? != branch {
        return Err(denied());
    }
    let tracking = format!("refs/remotes/origin/{branch}");
    run(ops, &["check-ref-format", &tracking])?;
    // A symbolic destination could update a different ref on fetch.
    let status = limited::quiet(&mut command(ops, &["symbolic-ref", "--quiet", &tracking])?)?;
    if status.code() != Some(1) {
        return Err(denied());
    }
    Ok(tracking)
}

fn clean(ops: &GitCliOps, review: &mut Incoming) -> Result<bool> {
    if clear(ops).is_err() {
        return Ok(false);
    }
    // A skipped or assumed-unchanged entry can conceal work from status.
    let index = output_bytes(command(ops, &["ls-files", "-v", "-z"])?)?;
    if index
        .split(|b| *b == 0)
        .any(|entry| !entry.is_empty() && !entry.starts_with(b"H "))
    {
        return Ok(false);
    }
    let changes = output_bytes(command(
        ops,
        &[
            "--no-optional-locks",
            "status",
            "--porcelain=v1",
            "-z",
            "--no-renames",
            "--untracked-files=all",
            "--ignored",
            "--ignore-submodules=none",
        ],
    )?)?;
    // Keep the safety decision on the raw bytes. Decoding is only for hints.
    // With rename detection disabled each record has exactly one NUL-ended path.
    for record in changes.split(|b| *b == 0).filter(|r| !r.is_empty()) {
        if let Some(path) = record.strip_prefix(b" M ")
            && let Ok(name) = std::str::from_utf8(path)
            && yaml_path(Path::new(name)).is_ok()
        {
            review.modified_yaml.push(name.to_owned());
        } else {
            review.other_changes = true;
        }
    }
    Ok(changes.is_empty())
}

// Git status compares the cleaned content. A previously normalized working
// file can still contain different bytes that a fast-forward would overwrite.
// Hash every affected preimage without filters, batching literal paths to
// avoid one subprocess per file and bounding the command line size.
fn unchanged_bytes(ops: &GitCliOps, mut files: &[(&[u8], &[u8])]) -> Result<bool> {
    while !files.is_empty() {
        let mut cmd = command(ops, &["hash-object", "--no-filters", "--"])?;
        let mut size = 0;
        let mut count = 0;
        for &(name, _) in files.iter().take(256) {
            let name = OsStr::from_bytes(name);
            let full = ops.root().join(name);
            if !full.starts_with(ops.root())
                || full.canonicalize().map_err(|_| denied())? != full
                || !full.symlink_metadata().is_ok_and(|m| m.is_file())
            {
                return Err(denied());
            }
            cmd.arg(name);
            count += 1;
            size += name.len() + 1;
            if size >= 64 * 1024 {
                break;
            }
        }
        let (batch, rest) = files.split_at(count);
        let hashes = output_bytes(cmd)?;
        if !hashes
            .split(|b| *b == b'\n')
            .filter(|id| !id.is_empty())
            .eq(batch.iter().map(|&(_, id)| id))
        {
            return Ok(false);
        }
        files = rest;
    }
    Ok(true)
}

fn safe_attributes(ops: &GitCliOps, file: &str) -> Result<bool> {
    // A configured filter driver may run an external process even during
    // status. Never run it while checking or applying a fast-forward.
    let config = local_keys(ops)?;
    if filters_configured(&config) {
        return Ok(false);
    }
    for key in config.split_terminator('\0') {
        if (key == "core.autocrlf" && run(ops, &["config", "--get", key])?.trim() != "false")
            || (key == "core.eol"
                && !matches!(run(ops, &["config", "--get", key])?.trim(), "lf" | "native"))
        {
            return Ok(false);
        }
    }
    let attrs = run(
        ops,
        &[
            "check-attr",
            "-z",
            "working-tree-encoding",
            "filter",
            "ident",
            "eol",
            "crlf",
            "text",
            "--",
            file,
        ],
    )?;
    // Text attributes are safe on Linux when checkout cannot expand LF.
    let mut fields = attrs.split_terminator('\0');
    while let Some(name) = fields.next() {
        let key = fields.next().ok_or_else(denied)?;
        let value = fields.next().ok_or_else(denied)?;
        if name != file
            || !(matches!(value, "unspecified" | "unset")
                || matches!((key, value), ("text", "set" | "auto") | ("eol", "lf")))
        {
            return Ok(false);
        }
    }
    Ok(true)
}

pub(crate) fn incoming(ops: &GitCliOps, path: &Path) -> Result<Incoming> {
    let (branch, head) = reference(ops)?;
    let tracking = tracking(ops, &branch)?;
    let target = run(
        ops,
        &["rev-parse", "--verify", &format!("{tracking}^{{commit}}")],
    )?
    .trim_end()
    .to_owned();
    review_target(ops, path, &head, target, true)
}

/// Pull requires a fast-forward. A branch switch preserves both histories
/// and needs only the shared checks for replacing working tree files.
pub(super) fn review_target(
    ops: &GitCliOps,
    path: &Path,
    head: &str,
    target: String,
    fast_forward: bool,
) -> Result<Incoming> {
    let file = yaml_path(path)?;
    let counts = run(
        ops,
        &[
            "rev-list",
            "--count",
            "--left-right",
            &format!("{head}...{target}"),
            "--",
        ],
    )?;
    let mut counts = counts.split_whitespace();
    let mut count = || {
        counts
            .next()
            .and_then(|v| v.parse::<usize>().ok())
            .ok_or_else(denied)
    };
    let (ahead, behind) = (count()?, count()?);
    let mut review = Incoming {
        modified_yaml: Vec::new(),
        other_changes: false,
        target,
        ahead,
        behind,
        files: 0,
        diff: String::new(),
        state: match (ahead, behind) {
            (0, 0) => "current",
            (_, 0) => "ahead",
            (0, _) => "unavailable",
            _ => "diverged",
        }
        .into(),
    };
    if fast_forward && (ahead > 0 || behind == 0) {
        return Ok(review);
    }
    review.state = "unavailable".into();
    let target = &review.target;
    // Keep unexpected links, submodule changes and new checkout conversions
    // out of the automatic path, including on files outside the open pipeline.
    let raw = output_bytes(command(
        ops,
        &[
            "diff",
            "--raw",
            "--no-abbrev",
            "-z",
            "--no-ext-diff",
            "--no-textconv",
            "--no-renames",
            head,
            target,
            "--",
        ],
    )?)?;
    let mut preimages = Vec::new();
    let mut records = raw.split(|b| *b == 0);
    while let Some(header) = records.next().filter(|h| !h.is_empty()) {
        let name = records.next().ok_or_else(denied)?;
        let modes = header.get(1..14).ok_or_else(denied)?;
        if modes
            .split(|b| *b == b' ')
            .any(|mode| !matches!(mode, b"100644" | b"100755" | b"000000"))
            || name == b".gitattributes"
            || name.ends_with(b"/.gitattributes")
        {
            return Ok(review);
        }
        if !modes.starts_with(b"000000 ") {
            let blob = header.split(|b| *b == b' ').nth(2).ok_or_else(denied)?;
            preimages.push((name, blob));
        }
        review.files += 1;
    }
    if !safe_attributes(ops, file)? || ops.yaml_at_commit(target, path, MAX_FILE).is_err() {
        return Ok(review);
    }
    review.diff = run(
        ops,
        &[
            "diff",
            "--no-color",
            "--text",
            "--no-ext-diff",
            "--no-textconv",
            "--no-renames",
            head,
            target,
            "--",
            file,
        ],
    )?;
    review.state = if clean(ops, &mut review)? && unchanged_bytes(ops, &preimages)? {
        "ready"
    } else {
        // Includes index flags, operation state and byte-only differences.
        review.other_changes |= review.modified_yaml.is_empty();
        "dirty"
    }
    .into();
    Ok(review)
}

pub(crate) fn pull(
    ops: &GitCliOps,
    path: &Path,
    branch: &str,
    head: &str,
    target: &str,
) -> Result<()> {
    let (current, tip) = reference(ops)?;
    if current != branch || tip != head {
        return Err(denied());
    }
    let review = incoming(ops, path)?;
    if review.target != target || review.state != "ready" {
        return Err(denied());
    }
    run(
        ops,
        &[
            "-c",
            "submodule.recurse=false",
            "merge",
            "--ff-only",
            "--no-autostash",
            "--no-overwrite-ignore",
            "--no-edit",
            "--no-stat",
            "--no-gpg-sign",
            "--",
            target,
        ],
    )?;
    let (current, tip) = reference(ops)?;
    if current != branch || tip != target {
        return Err(denied());
    }
    Ok(())
}

#[cfg(test)]
mod tests;
