# AGENTS.md

## Purpose

This crate is the git/VCS abstraction used by Klinx. It exposes a stable `GitOps` trait, CLI-backed implementation, git data types, and remote provider helpers.

## Responsibilities

- Discover repositories and repository roots.
- For trusted, operator-provisioned Linux checkouts use `GitCliOps::private_checkout`. Require the exact repository root, independent local Git metadata, trusted repository configuration and no concurrent external writers. Preserve isolated Git subprocess environments and offline snapshot access.
- For authorized Linux GitHub clones use `GitOps::clone_hosted` with a fresh absolute staging path under an operator-owned directory. Allow only the fixed GitHub HTTPS origin and the explicit numeric loopback test origin. Keep the Basic header in the isolated child environment. Exclude credentials from process arguments, diagnostics and checkout metadata. The service user must be private. The caller reauthorizes provider identity, removes failed staging directories and enforces storage quotas.
- Keep provider-specific transport identities separate. Tangled requires a verified repository DID and an allowlisted knot. Use short-lived provider authorization scoped to the repository and Git operation. Never send a GitHub credential to a knot or use an account DID as the repository.
- Run private local Git commands through `gix_backend/limited.rs`, including probes that return a meaningful nonzero exit code. Keep the isolated environment and hooks disabled. Network transports have a separate deadline and discard both streams.
- Serialize `fetch_pipeline`, `pipeline_incoming` and `pull_pipeline` with all working-copy operations. Fetch only the attached branch to its private origin tracking ref. Treat tracking updates after an upstream rewrite as new evidence. Require a clean checkout and an exact reviewed fast-forward target before advancing local HEAD.
- Keep `pipeline_branches`, `review_switch` and `switch_pipeline` within the authorized checkout. List only local or cached origin-only branches. Recheck both branch identities and preserve exact saved bytes under the checkout lock before switching.
- On reopen, call `GitOps::verify_hosted_origin` on the private handle. Reject unexpected raw, fetch and push URLs including rewrites.
- For a private Linux checkout, serialize calls to `pipeline_status`, `pipeline_branch`, `pipeline_commit`, `pipeline_commit_tangled` and `push_pipeline` with saves at the server. Recheck the session, repository, path, current provider default branch and permissions, working bytes, branch and full HEAD under that lock. The local default comes from the clone's origin HEAD. Each action needs a separate user request.
- Keep the selected working diff and pending commit diff separate. Permit only linear pending history limited to that tracked regular YAML. Reject staged changes, merges and transformations that would change the committed bytes. Never use bulk staging or a force push for this flow.
- Hosted stage and unstage each take exactly one reviewed literal tracked YAML path under the checkout lock. Require the selected index entry and saved bytes to match the review. Preserve staged-only bytes and unrelated entries. Keep commit and push blocked by existing staged changes.
- For hosted stash review use `GitOps::yaml_stashes` and recheck full ID membership before reading a working snapshot. Keep messages, other paths and repository-wide stash operations outside this file review.
- For a staged canvas review, pass the exact stage-zero entry from the locked status to `GitOps::yaml_at_index`. Keep raw index records server-side, preserve the index bytes and reject missing, stale, non-regular and oversized entries.
- Use `GitOps::unmerged_yaml_in` for metadata-only private checkout conflict status. Check every stage for regular file mode before listing a path. Keep all unmerged entries blocking even when their names are omitted.
- List regular indexed YAML through `GitOps::tracked_yaml_paths` or `GitOps::tracked_yaml_paths_in` only on private Linux checkouts. Reject unmerged indexes and oversized catalogs. Leave out the files of channels and groups, which can number thousands and are not pipelines. Check manual paths through `GitOps::is_tracked_yaml` under the same lock. The server rechecks provider access and confines each working file read.
- List full HEAD commit IDs for a single literal YAML path through `GitOps::yaml_history`. Keep only exact regular file postimages from up to 128 candidate changes. Exclude deletions and do not follow renames. Validate each selected blob before use. Use `GitOps::yaml_revisions` for aligned commit timestamps. Request bounded subjects only for repository-wide grants. Standalone history grants exclude messages.
- Read historical YAML through `GitOps::yaml_at_commit` using full commit IDs, literal repository paths and an explicit byte limit. Preserve the index and working tree.
- Read status, branches, log, blame, diffs, and ahead/behind information.
- Stage, unstage, commit, push, pull, fetch, and stage all.
- Own branch switching, stash actions and conflict inspection through GitOps. Treat selected filenames as literal paths and terminate options before passing them to git.
- Detect remote providers and create GitHub PRs through `gh`.

## Important Public APIs Or Entry Points

- `GitOps`
- `GitCliOps::{discover, discover_with_binary, root}`
- `RepoStatus`, `FileStatus`, `StatusKind`, `BranchInfo`, `CommitInfo`, `BlameLine`
- `detect_provider`, `parse_remote_url`, `get_remote_url`, `get_default_branch`, `create_pr`

## Internal Module Map

- `lib.rs`: public exports and crate purpose.
- `ops.rs`: trait and `GitError`.
- `types.rs`: status/branch/log/blame data types.
- `gix_backend.rs`: current CLI-backed implementation despite filename.
- `gix_backend/hosted.rs`: authenticated Linux clone, single-branch fetch, explicit feature branch push and private origin checks.
- `gix_backend/pipeline.rs`: private branch creation, saved and pending diff review and single-file commits with GitHub or Tangled attribution. Use only the verified linked account DID as the Tangled name and email.
- `gix_backend/pipeline/switch.rs`: bounded branch discovery and reviewed local or cached origin branch switching or creation at a reviewed commit using the shared checkout checks in `sync.rs`.
- `gix_backend/pipeline/sync.rs`: incoming review and guarded fast-forward of the attached branch.
- `provider.rs`: provider detection and PR helpers.

## Dependency Rules

Keep UI-independent git behavior here. Do not add ad hoc git shellouts in `crates/klinx` when this crate should own the behavior. Do not assume `gix_backend.rs` means gitoxide is currently used.

## Important Invariants

- `FileStatus.path` values are repo-root-relative.
- Detached HEAD is represented as `HEAD (detached)`.
- Missing upstream means ahead/behind `(0, 0)`.
- PR creation is implemented for GitHub; other providers return an operation error.
- CLI runtime tools are part of the behavior: `git`, and `gh` for PRs.

## Common Mistakes To Avoid

- Treating status paths as workspace-relative UI paths.
- Bypassing `GitOps` from UI code.
- Treating staged versus unstaged status as fully modeled everywhere in the UI.
- Removing CLI behavior without checking credential-helper and platform implications.

## Local Commands

- `cargo test -p klinx-git`
- `cargo clippy -p klinx-git -- -D warnings`
- `cargo fmt --all --check`

## Documentation Updates

Update `docs/ai/20_PROJECT_MAP.md`, `30_DESIGN_RULES.md`, `60_PERFORMANCE_NOTES.md`, and `AI_CHANGELOG.md` if this crate's public surface or backend strategy changes.

## Approval Gates

Ask before replacing the CLI backend, adding non-GitHub PR behavior, changing path semantics, or changing runtime tool assumptions.

## Evidence

`src/lib.rs`, `src/ops.rs`, `src/gix_backend.rs`, `src/provider.rs`, `src/types.rs`, unit tests in this crate, and `docs/ai`.

For publishable changes, keep `PipelineStatus.pending_base` and the pending patch bound to the same resolved commit ID, including when several commits are ahead.
