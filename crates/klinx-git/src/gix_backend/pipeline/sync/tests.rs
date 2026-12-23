use super::*;
use crate::gix_backend::tests::{TestRepo, fixture};
use std::os::unix::fs::{PermissionsExt, symlink};

const FILE: &str = "nested/with spaces.yaml";
const TRACKING: &str = "refs/remotes/origin/main";

fn setup(edit: impl FnOnce(&Path)) -> (TestRepo, GitCliOps, GitCliOps, String, String) {
    let (repo, local) = fixture();
    fs::write(repo.0.join("second.yaml"), "second\n").unwrap();
    local.stage_all().unwrap();
    let head = local.commit("Second pipeline").unwrap().id;
    local.git(&["checkout", "-b", "upstream"]).unwrap();
    edit(&repo.0);
    local.stage_all().unwrap();
    let target = local.commit("Upstream change").unwrap().id;
    local.git(&["update-ref", TRACKING, &target]).unwrap();
    local.git(&["checkout", "main"]).unwrap();
    let private = GitCliOps::private_checkout(&repo.0).unwrap();
    (repo, local, private, head, target)
}

fn remote_change(root: &Path) {
    fs::write(root.join(FILE), "fetched\n").unwrap();
    fs::write(root.join("other.txt"), "other changes\n").unwrap();
}

#[test]
fn review_and_fast_forward_share_the_exact_branch_head_and_target() {
    let (repo, local, ops, head, target) = setup(remote_change);
    let file = Path::new(FILE);
    assert!(local.pipeline_incoming(file).is_err());
    let incoming = ops.pipeline_incoming(file).unwrap();
    assert_eq!(incoming.state, "ready");
    assert_eq!(incoming.behind, 1);
    assert_eq!(incoming.files, 2);
    assert!(incoming.diff.contains("+fetched"));
    assert!(!incoming.diff.contains("other changes"));
    assert_eq!(incoming.target, target);
    for (branch, old, new) in [
        ("other", &head, &target),
        ("main", &target, &target),
        ("main", &head, &head),
    ] {
        assert!(ops.pull_pipeline(file, branch, old, new).is_err());
    }
    local.git(&["update-ref", TRACKING, &head]).unwrap();
    assert!(ops.pull_pipeline(file, "main", &head, &target).is_err());
    assert_eq!(ops.pipeline_ref().unwrap().1, head);
    assert_eq!(fs::read_to_string(repo.0.join(file)).unwrap(), "base\n");
    local.git(&["update-ref", TRACKING, &target]).unwrap();
    let hooks = repo.0.join(".git/no-hooks");
    fs::create_dir_all(&hooks).unwrap();
    let hook = hooks.join("post-merge");
    fs::write(&hook, "#!/bin/sh\ntouch hook-ran\n").unwrap();
    fs::set_permissions(&hook, fs::Permissions::from_mode(0o700)).unwrap();
    ops.pull_pipeline(file, "main", &head, &target).unwrap();
    assert!(!repo.0.join("hook-ran").exists());
    assert_eq!(ops.pipeline_ref().unwrap().1, target);
    assert_eq!(fs::read_to_string(repo.0.join(file)).unwrap(), "fetched\n");
    assert_eq!(
        fs::read_to_string(repo.0.join("other.txt")).unwrap(),
        "other changes\n"
    );
    assert_eq!(ops.pipeline_incoming(file).unwrap().state, "current");
    local.git(&["update-ref", TRACKING, &head]).unwrap();
    assert_eq!(ops.pipeline_incoming(file).unwrap().state, "ahead");
    assert!(ops.pull_pipeline(file, "main", &target, &head).is_err());
}

#[test]
fn review_rejects_diverged_history_and_symbolic_tracking_refs() {
    let (repo, local, ops, _, target) = setup(remote_change);
    let file = Path::new(FILE);
    fs::write(repo.0.join(file), "my work\n").unwrap();
    local.stage_all().unwrap();
    let ours = local.commit("Local work").unwrap().id;
    assert_eq!(ops.pipeline_incoming(file).unwrap().state, "diverged");
    assert!(ops.pull_pipeline(file, "main", &ours, &target).is_err());
    assert_eq!(ops.pipeline_ref().unwrap().1, ours);
    local
        .git(&["symbolic-ref", TRACKING, "refs/heads/upstream"])
        .unwrap();
    assert!(tracking(&ops, "main").is_err());
    assert!(ops.pipeline_incoming(file).is_err());
}

#[test]
fn pull_rechecks_untracked_ignored_staged_modified_and_in_progress_state() {
    let (repo, local, ops, head, target) = setup(remote_change);
    let file = Path::new(FILE);
    let reject = || {
        assert_eq!(ops.pipeline_incoming(file).unwrap().state, "dirty");
        assert!(ops.pull_pipeline(file, "main", &head, &target).is_err());
        assert_eq!(ops.pipeline_ref().unwrap().1, head);
    };
    let other = repo.0.join("other.txt");
    fs::write(&other, "mine\n").unwrap();
    reject();
    fs::write(repo.0.join(".git/info/exclude"), "other.txt\n").unwrap();
    reject();
    assert_eq!(fs::read_to_string(&other).unwrap(), "mine\n");
    fs::remove_file(other).unwrap();
    let merge = repo.0.join(".git/MERGE_HEAD");
    fs::write(&merge, &target).unwrap();
    reject();
    fs::remove_file(merge).unwrap();
    fs::write(repo.0.join(file), "my work\n").unwrap();
    reject();
    local.stage_all().unwrap();
    reject();
    assert_eq!(fs::read_to_string(repo.0.join(file)).unwrap(), "my work\n");
}

#[test]
fn pull_rejects_invalid_or_missing_pipeline_and_repository_conversions() {
    for edit in [
        (|root: &Path| fs::remove_file(root.join(FILE)).unwrap()) as fn(&Path),
        |root| fs::write(root.join(FILE), [0xff]).unwrap(),
        |root| fs::write(root.join(FILE), vec![b'a'; MAX_FILE + 1]).unwrap(),
        |root| {
            fs::remove_file(root.join(FILE)).unwrap();
            symlink("elsewhere", root.join(FILE)).unwrap();
        },
        |root| fs::write(root.join(".gitattributes"), "*.yaml ident\n").unwrap(),
    ] {
        let (repo, _, ops, head, target) = setup(edit);
        let file = Path::new(FILE);
        assert_eq!(ops.pipeline_incoming(file).unwrap().state, "unavailable");
        assert!(ops.pull_pipeline(file, "main", &head, &target).is_err());
        assert_eq!(fs::read_to_string(repo.0.join(file)).unwrap(), "base\n");
        assert_eq!(ops.pipeline_ref().unwrap().1, head);
    }
}

#[test]
fn incoming_checks_local_conversion_and_index_settings() {
    let (repo, local, ops, head, target) = setup(remote_change);
    let file = Path::new(FILE);
    for (key, value) in [
        ("core.autocrlf", "true"),
        ("core.eol", "crlf"),
        ("filter.example.clean", "false"),
    ] {
        local.git(&["config", key, value]).unwrap();
        if key.starts_with("filter.") {
            local
                .git(&["symbolic-ref", "refs/remotes/origin/HEAD", TRACKING])
                .unwrap();
            assert!(ops.pipeline_status(file).is_err());
        }
        assert_eq!(ops.pipeline_incoming(file).unwrap().state, "unavailable");
        assert!(ops.pull_pipeline(file, "main", &head, &target).is_err());
        local.git(&["config", "--unset", key]).unwrap();
    }
    let attrs = repo.0.join(".git/info/attributes");
    fs::write(&attrs, "*.yaml text eol=crlf\n").unwrap();
    assert_eq!(ops.pipeline_incoming(file).unwrap().state, "unavailable");
    fs::write(&attrs, "*.yaml text=auto eol=lf\n").unwrap();
    assert_eq!(ops.pipeline_incoming(file).unwrap().state, "ready");
    local
        .git(&["update-index", "--assume-unchanged", FILE])
        .unwrap();
    assert_eq!(ops.pipeline_incoming(file).unwrap().state, "dirty");
}

#[test]
fn pull_preserves_normalized_edits_in_open_and_neighboring_files() {
    let (repo, local, ops, head, target) = setup(remote_change);
    fs::write(repo.0.join(".git/info/attributes"), "*.yaml text eol=lf\n").unwrap();
    let file = repo.0.join(FILE);
    assert_eq!(
        ops.pipeline_incoming(Path::new(FILE)).unwrap().state,
        "ready"
    );
    // A save between review and confirmation can be invisible to Git status.
    fs::write(&file, "base\r\n").unwrap();
    // Git can refresh the stat cache without staging a different blob.
    local.git(&["add", "--", FILE]).unwrap();
    assert!(local.git(&["status", "--porcelain"]).unwrap().is_empty());
    for active in [FILE, "second.yaml"] {
        assert_eq!(
            ops.pipeline_incoming(Path::new(active)).unwrap().state,
            "dirty"
        );
        assert!(
            ops.pull_pipeline(Path::new(active), "main", &head, &target)
                .is_err()
        );
        assert_eq!(ops.pipeline_ref().unwrap().1, head);
        assert_eq!(fs::read(&file).unwrap(), b"base\r\n");
    }
}

#[test]
fn raw_hash_batches_check_literal_names_beyond_the_first_batch() {
    let (repo, local) = fixture();
    let ops = GitCliOps::private_checkout(&repo.0).unwrap();
    let blob = local.git(&["rev-parse", &format!("HEAD:{FILE}")]).unwrap();
    let name = b"--unusual [name]\n.yaml";
    let other = repo.0.join(OsStr::from_bytes(name));
    fs::write(&other, "base\n").unwrap();
    let mut entries = vec![(FILE.as_bytes(), blob.trim().as_bytes()); 256];
    entries.push((name.as_slice(), blob.trim().as_bytes()));
    assert!(unchanged_bytes(&ops, &entries).unwrap());
    fs::write(other, "base\r\n").unwrap();
    assert!(!unchanged_bytes(&ops, &entries).unwrap());
}

#[test]
fn dirty_review_identifies_only_tracked_modifications_without_enabling_pull() {
    let (repo, local, ops, head, target) = setup(remote_change);
    let file = Path::new(FILE);
    let sibling = repo.0.join("second.yaml");
    fs::remove_file(&sibling).unwrap();
    let deleted = ops.pipeline_incoming(file).unwrap();
    assert_eq!(deleted.state, "dirty");
    assert!(deleted.modified_yaml.is_empty());
    assert!(deleted.other_changes);
    assert!(ops.pull_pipeline(file, "main", &head, &target).is_err());
    fs::write(&sibling, "saved sibling\n").unwrap();
    let review = ops.pipeline_incoming(file).unwrap();
    assert_eq!(review.state, "dirty");
    assert_eq!(review.modified_yaml, ["second.yaml"]);
    assert!(!review.other_changes);
    fs::write(repo.0.join("untracked.yaml"), "untracked\n").unwrap();
    let review = ops.pipeline_incoming(file).unwrap();
    assert_eq!(review.modified_yaml, ["second.yaml"]);
    assert!(review.other_changes);
    local.stage(&[Path::new("second.yaml")]).unwrap();
    let review = ops.pipeline_incoming(file).unwrap();
    assert!(review.modified_yaml.is_empty());
    assert!(review.other_changes);
    assert!(ops.pull_pipeline(file, "main", &head, &target).is_err());
    assert_eq!(fs::read_to_string(sibling).unwrap(), "saved sibling\n");
}
