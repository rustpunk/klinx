//! Discover and switch branches only within an already authorized checkout.
//! Listing cached refs and switching to one never requires live credentials.
use super::*;
use crate::{BranchTarget, Incoming};
use std::collections::HashSet;

const MAX_BRANCHES: usize = 1024;

fn safe_name(name: &str) -> bool {
    let looks_like_oid =
        matches!(name.len(), 40 | 64) && name.bytes().all(|b| b.is_ascii_hexdigit());
    !name.is_empty()
        && name.len() <= 240
        && !name.starts_with('-')
        && !matches!(name, "HEAD" | "@")
        && !name.chars().any(char::is_control)
        && !looks_like_oid
}

pub(crate) fn branches(ops: &GitCliOps) -> Result<Vec<BranchTarget>> {
    let (active, head) = reference(ops)?;
    // Sorting by full refname visits every local branch before origin.
    let refs = output_bytes(command(
        ops,
        &[
            "for-each-ref",
            "--sort=refname",
            "--format=%(refname)%00%(objectname)%00%(objecttype)%00%(symref)",
            "refs/heads/",
            "refs/remotes/origin/",
        ],
    )?)?;
    let mut local = HashSet::new();
    let mut list = Vec::new();
    for line in refs.split(|b| *b == b'\n').filter(|row| !row.is_empty()) {
        let Ok(line) = std::str::from_utf8(line) else {
            continue;
        };
        let mut fields = line.split('\0');
        let full = fields.next().ok_or_else(denied)?;
        let target = fields.next().ok_or_else(denied)?;
        let kind = fields.next().ok_or_else(denied)?;
        let link = fields.next().ok_or_else(denied)?;
        let (name, remote) = if let Some(name) = full.strip_prefix("refs/heads/") {
            local.insert(name);
            (name, false)
        } else {
            let name = full
                .strip_prefix("refs/remotes/origin/")
                .ok_or_else(denied)?;
            if local.contains(name) {
                continue;
            }
            (name, true)
        };
        if !link.is_empty() || kind != "commit" || !safe_name(name) {
            continue;
        }
        if list.len() >= MAX_BRANCHES
            || target.len() != head.len()
            || !target.bytes().all(|b| b.is_ascii_hexdigit())
        {
            return Err(denied());
        }
        list.push(BranchTarget {
            name: name.into(),
            target: target.into(),
            remote,
        });
    }
    if !list
        .iter()
        .any(|item| !item.remote && item.name == active && item.target == head)
    {
        return Err(denied());
    }
    Ok(list)
}

fn require_unambiguous_name(ops: &GitCliOps, name: &str) -> Result<()> {
    // A new head should remain addressable by its short name. Check
    // collisions with tags and remote refs before creating the branch.
    for other in [
        format!("refs/{name}"),
        format!("refs/tags/{name}"),
        format!("refs/remotes/{name}"),
        format!("refs/remotes/{name}/HEAD"),
    ] {
        let status = limited::quiet(&mut command(
            ops,
            &["show-ref", "--verify", "--quiet", &other],
        )?)?;
        if status.code() != Some(1) {
            return Err(denied());
        }
    }
    Ok(())
}

pub(crate) fn review(ops: &GitCliOps, path: &Path, destination: &BranchTarget) -> Result<Incoming> {
    let (active, head) = reference(ops)?;
    if destination.name == active || !branches(ops)?.contains(destination) {
        return Err(denied());
    }
    let name = &destination.name;
    run(ops, &["check-ref-format", "--branch", name])?;
    if destination.remote {
        require_unambiguous_name(ops, name)?;
    } else {
        // Git switch takes a short branch name. Require that exact name to
        // resolve uniquely to the reviewed head, even if a tag shares it.
        let full = run(
            ops,
            &[
                "-c",
                "core.warnAmbiguousRefs=true",
                "rev-parse",
                "--verify",
                "--symbolic-full-name",
                "--end-of-options",
                name,
            ],
        )?;
        if full != format!("refs/heads/{name}\n") {
            return Err(denied());
        }
    }
    sync::review_target(ops, path, &head, destination.target.clone(), false)
}

pub(crate) fn apply(
    ops: &GitCliOps,
    path: &Path,
    branch: &str,
    head: &str,
    destination: &BranchTarget,
    create: Option<&str>,
) -> Result<()> {
    let (current, tip) = reference(ops)?;
    if current != branch || tip != head || review(ops, path, destination)?.state != "ready" {
        return Err(denied());
    }
    let mut args = vec![
        "switch",
        "--no-guess",
        "--no-recurse-submodules",
        "--no-overwrite-ignore",
    ];
    let name = create.unwrap_or(&destination.name);
    if create.is_some() {
        if !safe_name(name) || branches(ops)?.len() >= MAX_BRANCHES {
            return Err(denied());
        }
        vacant_branch(ops, name)?;
        require_unambiguous_name(ops, name)?;
    }
    if destination.remote || create.is_some() {
        // Lowercase -c fails if a local branch now exists. The full object
        // ID avoids implicit guessing and never follows a moving ref.
        args.extend(["--no-track", "-c", name, "--", &destination.target]);
    } else {
        args.extend(["--", &destination.name]);
    }
    run(ops, &args)?;
    let (current, tip) = reference(ops)?;
    if current != name || tip != destination.target {
        return Err(denied());
    }
    Ok(())
}

#[cfg(test)]
mod tests;
