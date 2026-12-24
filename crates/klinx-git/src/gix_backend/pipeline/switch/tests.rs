use super::*;
use crate::gix_backend::tests::{TestRepo, fixture};
use std::os::unix::fs::{PermissionsExt, symlink};

const FILE: &str = "nested/with spaces.yaml";

fn setup() -> (TestRepo, GitCliOps, GitCliOps, BranchTarget, BranchTarget) {
    let (repo, local) = fixture();
    let main = BranchTarget {
        name: "main".into(),
        target: local.log(1).unwrap()[0].id.clone(),
        remote: false,
    };
    local.git(&["checkout", "-b", "topic/second"]).unwrap();
    fs::write(repo.0.join(FILE), "second\n").unwrap();
    local.stage_all().unwrap();
    let topic = BranchTarget {
        name: "topic/second".into(),
        target: local.commit("Second tip").unwrap().id,
        remote: false,
    };
    local.git(&["checkout", "main"]).unwrap();
    let private = GitCliOps::private_checkout(&repo.0).unwrap();
    (repo, local, private, main, topic)
}

#[test]
fn switches_local_heads_and_returns_to_an_ancestor_without_hooks() {
    let (repo, local, ops, main, topic) = setup();
    let file = Path::new(FILE);
    assert!(local.pipeline_branches().is_err());
    assert_eq!(
        ops.pipeline_branches().unwrap(),
        [main.clone(), topic.clone()]
    );
    assert!(ops.review_switch(file, &main).is_err());
    let review = ops.review_switch(file, &topic).unwrap();
    assert_eq!(review.state, "ready");
    assert_eq!(review.files, 1);
    assert!(review.diff.contains("+second"));
    let hooks = repo.0.join(".git/no-hooks");
    fs::create_dir_all(&hooks).unwrap();
    let hook = hooks.join("post-checkout");
    fs::write(&hook, "#!/bin/sh\ntouch ran-hook\n").unwrap();
    fs::set_permissions(&hook, fs::Permissions::from_mode(0o700)).unwrap();
    ops.switch_pipeline(file, &main.name, &main.target, &topic)
        .unwrap();
    assert_eq!(fs::read(repo.0.join(file)).unwrap(), b"second\n");
    let back = ops.review_switch(file, &main).unwrap();
    assert_eq!(back.state, "ready");
    assert_eq!(back.behind, 0);
    ops.switch_pipeline(file, &topic.name, &topic.target, &main)
        .unwrap();
    assert_eq!(fs::read(repo.0.join(file)).unwrap(), b"base\n");
    assert!(!repo.0.join("ran-hook").exists());
}

#[test]
fn cached_origin_opens_same_tip_without_overwriting_a_new_local_branch() {
    let (_repo, local, ops, main, topic) = setup();
    let file = Path::new(FILE);
    let cached = BranchTarget {
        name: "feature/mirror".into(),
        target: main.target.clone(),
        remote: true,
    };
    for name in ["feature/mirror", "topic/second", "main", "-bad"] {
        local
            .git(&[
                "update-ref",
                &format!("refs/remotes/origin/{name}"),
                &main.target,
            ])
            .unwrap();
    }
    local
        .git(&[
            "symbolic-ref",
            "refs/remotes/origin/HEAD",
            "refs/remotes/origin/main",
        ])
        .unwrap();
    local
        .git(&["update-ref", "refs/remotes/other/not-origin", &topic.target])
        .unwrap();
    assert_eq!(
        ops.pipeline_branches().unwrap(),
        [main.clone(), topic.clone(), cached.clone()]
    );
    let review = ops.review_switch(file, &cached).unwrap();
    assert_eq!(review.state, "ready");
    assert_eq!(review.files, 0);
    ops.switch_pipeline(file, &main.name, &main.target, &cached)
        .unwrap();
    assert_eq!(
        ops.pipeline_ref().unwrap(),
        (cached.name.clone(), cached.target.clone())
    );
    ops.switch_pipeline(file, &cached.name, &cached.target, &main)
        .unwrap();
    assert!(ops.review_switch(file, &cached).is_err());
    local
        .git(&["update-ref", "refs/heads/feature/mirror", &topic.target])
        .unwrap();
    assert!(
        ops.switch_pipeline(file, &main.name, &main.target, &cached)
            .is_err()
    );
    assert_eq!(
        local
            .git(&["rev-parse", "refs/heads/feature/mirror"])
            .unwrap()
            .trim(),
        topic.target
    );
}

#[test]
fn stale_unsafe_or_ambiguous_destinations_cannot_move_head() {
    let (repo, local, ops, main, topic) = setup();
    let file = Path::new(FILE);
    for name in [
        "-f",
        "@",
        "@{-1}",
        "refs/heads/topic/second",
        "HEAD",
        "..",
        "topic/*",
    ] {
        assert!(
            ops.review_switch(
                file,
                &BranchTarget {
                    name: name.into(),
                    ..topic.clone()
                }
            )
            .is_err()
        );
    }
    assert!(
        ops.switch_pipeline(file, "other", &main.target, &topic)
            .is_err()
    );
    assert!(
        ops.switch_pipeline(file, &main.name, &topic.target, &topic)
            .is_err()
    );
    assert!(
        ops.review_switch(
            file,
            &BranchTarget {
                remote: true,
                ..topic.clone()
            }
        )
        .is_err()
    );
    local.git(&["tag", &topic.name]).unwrap();
    assert!(ops.review_switch(file, &topic).is_err());
    local.git(&["tag", "-d", &topic.name]).unwrap();
    assert_eq!(ops.review_switch(file, &topic).unwrap().state, "ready");
    local
        .git(&["update-ref", "refs/heads/topic/second", &main.target])
        .unwrap();
    assert!(
        ops.switch_pipeline(file, &main.name, &main.target, &topic)
            .is_err()
    );
    assert_eq!(ops.pipeline_ref().unwrap(), (main.name, main.target));
    assert_eq!(fs::read(repo.0.join(file)).unwrap(), b"base\n");
}

#[test]
fn switch_checks_all_working_files_again_after_review() {
    let (repo, local, ops, main, topic) = setup();
    let file = Path::new(FILE);
    assert_eq!(ops.review_switch(file, &topic).unwrap().state, "ready");
    let other = repo.0.join("unrelated");
    fs::write(&other, "keep me").unwrap();
    assert_eq!(ops.review_switch(file, &topic).unwrap().state, "dirty");
    assert!(
        ops.switch_pipeline(file, &main.name, &main.target, &topic)
            .is_err()
    );
    fs::remove_file(other).unwrap();
    fs::write(repo.0.join(".git/info/attributes"), "*.yaml text eol=lf\n").unwrap();
    fs::write(repo.0.join(file), "base\r\n").unwrap();
    local.git(&["add", "--", FILE]).unwrap();
    assert_eq!(ops.review_switch(file, &topic).unwrap().state, "dirty");
    assert!(
        ops.switch_pipeline(file, &main.name, &main.target, &topic)
            .is_err()
    );
    assert_eq!(fs::read(repo.0.join(file)).unwrap(), b"base\r\n");
}

#[test]
fn switch_refuses_a_target_replacing_the_pipeline_with_a_link() {
    let (repo, local, ops, main, mut topic) = setup();
    local.git(&["checkout", &topic.name]).unwrap();
    fs::remove_file(repo.0.join(FILE)).unwrap();
    symlink("sibling", repo.0.join(FILE)).unwrap();
    local.stage_all().unwrap();
    topic.target = local.commit("Link").unwrap().id;
    local.git(&["checkout", "main"]).unwrap();
    let file = Path::new(FILE);
    assert_eq!(
        ops.review_switch(file, &topic).unwrap().state,
        "unavailable"
    );
    assert!(
        ops.switch_pipeline(file, &main.name, &main.target, &topic)
            .is_err()
    );
    assert_eq!(fs::read(repo.0.join(file)).unwrap(), b"base\n");
}

#[test]
fn cached_branch_rejects_tag_collision_and_preserves_unicode_suffix() {
    let (_repo, local, ops, main, _topic) = setup();
    let name = "topic/review\u{a0}";
    let tracking = format!("refs/remotes/origin/{name}");
    local.git(&["update-ref", &tracking, &main.target]).unwrap();
    let cached = BranchTarget {
        name: name.into(),
        target: main.target.clone(),
        remote: true,
    };
    let file = Path::new(FILE);
    local.git(&["tag", name]).unwrap();
    assert!(
        ops.switch_pipeline(file, &main.name, &main.target, &cached)
            .is_err()
    );
    assert_eq!(ops.pipeline_ref().unwrap().0, "main");
    local.git(&["tag", "-d", name]).unwrap();
    ops.switch_pipeline(file, &main.name, &main.target, &cached)
        .unwrap();
    assert_eq!(ops.pipeline_ref().unwrap().0, name);
    assert!(ops.pipeline_branches().unwrap().contains(&BranchTarget {
        remote: false,
        ..cached
    }));
}

#[test]
fn branch_limit_rejects_partial_lists() {
    use std::fmt::Write;
    let (repo, _local, ops, main, _topic) = setup();
    let mut packed = String::new();
    for index in 0..MAX_BRANCHES - 2 {
        writeln!(packed, "{} refs/heads/catalog/{index:04}", main.target).unwrap();
    }
    let path = repo.0.join(".git/packed-refs");
    fs::write(&path, &packed).unwrap();
    assert_eq!(ops.pipeline_branches().unwrap().len(), MAX_BRANCHES);
    writeln!(packed, "{} refs/heads/catalog/extra", main.target).unwrap();
    fs::write(&path, &packed).unwrap();
    assert!(ops.pipeline_branches().is_err());
}

#[test]
fn new_branch_uses_reviewed_tip_without_materializing_the_base() {
    let (repo, local, ops, main, topic) = setup();
    let file = Path::new(FILE);
    for (name, target) in [("main", &main.target), ("cached", &topic.target)] {
        local
            .git(&["update-ref", &format!("refs/remotes/origin/{name}"), target])
            .unwrap();
    }
    local
        .git(&[
            "symbolic-ref",
            "refs/remotes/origin/HEAD",
            "refs/remotes/origin/main",
        ])
        .unwrap();
    let cached = BranchTarget {
        name: "cached".into(),
        target: topic.target.clone(),
        remote: true,
    };
    local.git(&["tag", "release", &main.target]).unwrap();
    let create = |dest, name| ops.branch_pipeline_from(file, &main.name, &main.target, dest, name);
    for name in [
        "main",
        "topic/second",
        "cached",
        "--force",
        "a..b",
        &main.target,
    ] {
        assert!(create(&cached, name).is_err());
    }
    for name in ["release", "origin/main", "origin"] {
        assert!(create(&cached, name).is_err());
    }
    let feature = "feature/from-review";
    let stale = BranchTarget {
        target: main.target.clone(),
        ..cached.clone()
    };
    assert!(create(&stale, feature).is_err());
    assert!(
        ops.branch_pipeline_from(file, "other", &main.target, &cached, feature)
            .is_err()
    );
    assert!(
        ops.branch_pipeline_from(file, &main.name, &topic.target, &cached, feature)
            .is_err()
    );
    fs::write(repo.0.join(file), "draft\n").unwrap();
    assert!(create(&cached, feature).is_err());
    assert_eq!(fs::read(repo.0.join(file)).unwrap(), b"draft\n");
    assert_eq!(
        ops.pipeline_ref().unwrap(),
        (main.name.clone(), main.target.clone())
    );
    fs::write(repo.0.join(file), "base\n").unwrap();
    create(&cached, feature).unwrap();
    let status = ops.pipeline_status(file).unwrap();
    assert_eq!(status.branch, feature);
    assert_eq!(status.head, topic.target);
    assert_eq!(status.ahead, 0);
    assert!(!status.can_publish);
    assert_eq!(fs::read(repo.0.join(file)).unwrap(), b"second\n");
    assert!(ops.pipeline_branches().unwrap().contains(&cached));
    assert!(
        local
            .git(&["config", "--get", "branch.feature/from-review.remote"])
            .is_err()
    );
    ops.branch_pipeline_from(file, feature, &topic.target, &main, "from-main")
        .unwrap();
    assert_eq!(
        ops.pipeline_ref().unwrap(),
        ("from-main".into(), main.target)
    );
    assert_eq!(fs::read(repo.0.join(file)).unwrap(), b"base\n");
}
