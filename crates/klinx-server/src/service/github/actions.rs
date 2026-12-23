//! Commit and push cover one pipeline. Fetch, pull and switch operate on
//! the current checkout and require separate explicit requests.
//! The branch, HEAD and saved bytes together identify the reviewed state.
mod preview;
use super::*;
use klinx_api::v1::Reference;
use klinx_git::{BranchTarget, GitCliOps, GitOps, Incoming, PipelineStatus};
use std::{fs::File, path::Path};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Change {
    document: DocumentId,
    branch: String,
    head: String,
    hash: String,
    name: Option<String>,
    message: Option<String>,
    target: Option<String>,
    destination: Option<Destination>,
    review: Option<preview::Review>,
    index: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Destination {
    name: String,
    target: String,
    remote: bool,
}

fn valid_oid(id: &str) -> bool {
    matches!(id.len(), 40 | 64)
        && id
            .bytes()
            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
}

fn destination_json(branch: &BranchTarget) -> Value {
    json!({"name":branch.name,"target":branch.target,"remote":branch.remote})
}

fn incoming_json(review: Incoming, host: &Host, active: &Checkout) -> Value {
    let mut info = json!({
        "target": review.target,
        "ahead": review.ahead,
        "behind": review.behind,
        "files": review.files,
        "state": review.state,
        "diff": review.diff
    });
    if review.state == "dirty" {
        info["blockers"] = readable_siblings(
            host,
            active,
            review.modified_yaml,
            Some(review.other_changes),
        );
    }
    info
}

// A blocked checkout must explain why it cannot proceed even when no
// path can be disclosed. Ordinary status only reports authorized candidates.
fn readable_siblings(
    host: &Host,
    active: &Checkout,
    candidates: Vec<String>,
    blockers: Option<bool>,
) -> Value {
    let mut other = blockers.unwrap_or_default();
    let mut paths = Vec::new();
    if !candidates.is_empty() {
        let Ok(catalog) = super::super::pipelines::catalog(host, active) else {
            return if blockers.is_some() {
                json!({"paths": [], "other": true})
            } else {
                Value::Null
            };
        };
        let visible: std::collections::HashMap<_, _> =
            catalog.iter().map(|path| (path.as_str(), path)).collect();
        let mut budget = 12_usize;
        for name in candidates {
            if name == active.document.path.as_str() {
                continue;
            }
            let Some(&path) = visible.get(name.as_str()) else {
                other |= blockers.is_some();
                continue;
            };
            if budget == 0 {
                other = true;
                break;
            }
            budget -= 1;
            let id = DocumentId {
                workspace: active.document.workspace.clone(),
                path: path.clone(),
            };
            if active.store.read(&id).is_ok() {
                paths.push(name);
            } else {
                other |= blockers.is_some();
            }
        }
    }
    json!({"paths": paths, "other": other})
}

enum Action {
    Status,
    Preview(preview::Review),
    IndexSource(String),
    Stashes(Option<String>),
    ConflictSource(ConflictRequest),
    Branch(String),
    Stage(String),
    Unstage(String),
    Commit(String),
    Push,
    Fetch,
    Pull(String),
    Branches,
    ReviewSwitch(BranchTarget),
    Switch(BranchTarget, Option<String>),
}

pub(in crate::service) fn register(routes: Router<App>) -> Router<App> {
    routes
        .route("/git/status", post(status))
        .route("/git/preview", post(preview::show))
        .route("/git/conflict-source", post(conflict_source))
        .route("/git/stashes", post(stashes))
        .route("/git/index-source", post(index_source))
        .route("/git/branch", post(branch))
        .route("/git/branch-from", post(branch_from))
        .route("/git/branches", post(branches))
        .route("/git/review-switch", post(review_switch))
        .route("/git/switch", post(switch))
        .route("/git/stage", post(stage))
        .route("/git/unstage", post(unstage))
        .route("/git/commit", post(commit))
        .route("/git/push", post(push))
        .route("/git/fetch", post(fetch))
        .route("/git/pull", post(pull))
}

// Opening a new descriptor for the checkout root on each operation gives
// separately authenticated sessions the same lock even after reopening.
pub(in crate::service) fn lock(checkout: &Checkout) -> std::result::Result<Option<File>, Error> {
    if checkout.remote.is_none() {
        return Ok(None);
    }
    let root = checkout_root(checkout)?;
    root.try_lock().map_err(|_| Error::Unavailable)?;
    Ok(Some(root))
}

// Wait only before starting work. Recheck provider access and the requested
// snapshot after acquiring the descriptor, before doing any Git work.
pub(in crate::service) async fn review_lock(
    checkout: &Checkout,
) -> std::result::Result<Option<File>, Error> {
    if checkout.remote.is_none() {
        return Ok(None);
    }
    preview::acquire(checkout_root(checkout)?).await.map(Some)
}

fn checkout_root(checkout: &Checkout) -> std::result::Result<File, Error> {
    let git = checkout.git.as_ref().ok_or(Error::Forbidden)?;
    File::open(git.root()).map_err(|_| Error::Unavailable)
}

fn inspect(git: &GitCliOps, path: &Path) -> std::result::Result<PipelineStatus, Error> {
    git.pipeline_status(path).map_err(|_| Error::Unavailable)
}

pub(in crate::service) fn reference(
    checkout: &Checkout,
) -> std::result::Result<Option<Reference>, Error> {
    if checkout.remote.is_none() {
        return Ok(None);
    }
    let git = checkout.git.as_ref().ok_or(Error::Forbidden)?;
    let (branch, head) = git.pipeline_ref().map_err(|_| Error::Unavailable)?;
    Ok(Some(Reference { branch, head }))
}

async fn status(
    State(host): State<App>,
    headers: HeaderMap,
    Json(ctx): Json<Context>,
) -> Result<Json<Value>> {
    run(host, headers, ctx.document, None, Action::Status).await
}

async fn branches(
    State(host): State<App>,
    headers: HeaderMap,
    Json(change): Json<Change>,
) -> Result<Json<Value>> {
    change.dispatch(host, headers, Action::Branches).await
}

fn take_destination(change: &mut Change) -> Result<BranchTarget> {
    Ok(checked_destination(
        change.destination.take().ok_or(Error::InvalidRequest)?,
    )?)
}

fn checked_destination(dest: Destination) -> std::result::Result<BranchTarget, Error> {
    if !valid_oid(&dest.target)
        || dest.name.is_empty()
        || dest.name.len() > 1024
        || dest.name.chars().any(char::is_control)
    {
        return Err(Error::InvalidRequest);
    }
    Ok(BranchTarget {
        name: dest.name,
        target: dest.target,
        remote: dest.remote,
    })
}

async fn review_switch(
    State(host): State<App>,
    headers: HeaderMap,
    Json(mut change): Json<Change>,
) -> Result<Json<Value>> {
    let dest = take_destination(&mut change)?;
    change
        .dispatch(host, headers, Action::ReviewSwitch(dest))
        .await
}

async fn switch(
    State(host): State<App>,
    headers: HeaderMap,
    Json(mut change): Json<Change>,
) -> Result<Json<Value>> {
    let dest = take_destination(&mut change)?;
    change
        .dispatch(host, headers, Action::Switch(dest, None))
        .await
}

fn take_name(change: &mut Change) -> Result<String> {
    change
        .name
        .take()
        .filter(|n| !n.is_empty() && n.len() <= 200 && !n.chars().any(char::is_control))
        .ok_or_else(|| Error::InvalidRequest.into())
}

async fn branch_from(
    State(host): State<App>,
    headers: HeaderMap,
    Json(mut change): Json<Change>,
) -> Result<Json<Value>> {
    let dest = take_destination(&mut change)?;
    let name = take_name(&mut change)?;
    change
        .dispatch(host, headers, Action::Switch(dest, Some(name)))
        .await
}

async fn branch(
    State(host): State<App>,
    headers: HeaderMap,
    Json(mut change): Json<Change>,
) -> Result<Json<Value>> {
    let name = take_name(&mut change)?;
    change.dispatch(host, headers, Action::Branch(name)).await
}
fn index_revision(status: &PipelineStatus) -> Option<String> {
    status
        .index_edit_entry
        .as_ref()
        .map(|entry| blake3::hash(entry.as_bytes()).to_hex().to_string())
}

// A deleted working file has no saved hash. Bind the read to the open
// document and checkout, then verify unmerged membership under the lock.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ConflictRequest {
    document: DocumentId,
    branch: String,
    head: String,
    sibling: Option<klinx_api::WorkspacePath>,
}

impl ConflictRequest {
    // The ordinary stage-zero catalog is unavailable during a conflict.
    // The scoped unmerged list checks every index stage and limits disclosure.
    fn target(&self, listed: &[String]) -> std::result::Result<DocumentId, Error> {
        let path = self.sibling.as_ref().unwrap_or(&self.document.path);
        if self.sibling.as_ref() == Some(&self.document.path)
            || !listed.iter().any(|name| name == path.as_str())
        {
            return Err(Error::StaleInputs);
        }
        Ok(DocumentId {
            workspace: self.document.workspace.clone(),
            path: path.clone(),
        })
    }
}

async fn conflict_source(
    State(host): State<App>,
    headers: HeaderMap,
    Json(request): Json<ConflictRequest>,
) -> Result<Json<Value>> {
    run(
        host,
        headers,
        request.document.clone(),
        None,
        Action::ConflictSource(request),
    )
    .await
}

async fn stashes(
    State(host): State<App>,
    headers: HeaderMap,
    Json(mut change): Json<Change>,
) -> Result<Json<Value>> {
    let target = change.target.take();
    if target.as_ref().is_some_and(|id| !valid_oid(id)) {
        return Err(Error::InvalidRequest.into());
    }
    change
        .dispatch(host, headers, Action::Stashes(target))
        .await
}

async fn index_source(
    State(host): State<App>,
    headers: HeaderMap,
    Json(mut change): Json<Change>,
) -> Result<Json<Value>> {
    let index = change.index.take().ok_or(Error::InvalidRequest)?;
    change
        .dispatch(host, headers, Action::IndexSource(index))
        .await
}

async fn stage(
    State(host): State<App>,
    headers: HeaderMap,
    Json(mut change): Json<Change>,
) -> Result<Json<Value>> {
    let index = change.index.take().ok_or(Error::InvalidRequest)?;
    change.dispatch(host, headers, Action::Stage(index)).await
}

async fn unstage(
    State(host): State<App>,
    headers: HeaderMap,
    Json(mut change): Json<Change>,
) -> Result<Json<Value>> {
    let index = change.index.take().ok_or(Error::InvalidRequest)?;
    change.dispatch(host, headers, Action::Unstage(index)).await
}

async fn commit(
    State(host): State<App>,
    headers: HeaderMap,
    Json(mut change): Json<Change>,
) -> Result<Json<Value>> {
    let message = change
        .message
        .take()
        .filter(|m| !m.trim().is_empty() && m.len() <= 4096 && !m.contains('\0'))
        .ok_or(Error::InvalidRequest)?;
    change
        .dispatch(host, headers, Action::Commit(message))
        .await
}
async fn push(
    State(host): State<App>,
    headers: HeaderMap,
    Json(change): Json<Change>,
) -> Result<Json<Value>> {
    change.dispatch(host, headers, Action::Push).await
}

async fn fetch(
    State(host): State<App>,
    headers: HeaderMap,
    Json(change): Json<Change>,
) -> Result<Json<Value>> {
    change.dispatch(host, headers, Action::Fetch).await
}

async fn pull(
    State(host): State<App>,
    headers: HeaderMap,
    Json(mut change): Json<Change>,
) -> Result<Json<Value>> {
    let target = change
        .target
        .take()
        .filter(|id| valid_oid(id))
        .ok_or(Error::InvalidRequest)?;
    change.dispatch(host, headers, Action::Pull(target)).await
}

impl Change {
    // Each route takes only its own action parameters. Reject accidental
    // combinations such as a branch switch carrying a commit message.
    async fn dispatch(self, host: App, headers: HeaderMap, action: Action) -> Result<Json<Value>> {
        if self.name.is_some()
            || self.message.is_some()
            || self.target.is_some()
            || self.destination.is_some()
            || self.review.is_some()
            || self.index.is_some()
        {
            return Err(Error::InvalidRequest.into());
        }
        run(host, headers, self.document.clone(), Some(self), action).await
    }
}

async fn run(
    host: App,
    headers: HeaderMap,
    document: DocumentId,
    expected: Option<Change>,
    action: Action,
) -> Result<Json<Value>> {
    let key = host.key(&headers).ok_or(Error::Unauthenticated)?;
    let active = host.checkout(&headers)?;
    if active.document != document {
        return Err(Error::Forbidden.into());
    }
    let remote = active.remote.as_ref().ok_or(Error::Forbidden)?;
    // A cancelled HTTP request must not unlock an active blocking Git job.
    // Incoming changes also stay locked through the final provider check.
    // A ref refresh after a fast-forward can overlap the next fetch or pull.
    // Wait for the descriptor before authorization and snapshot validation.
    // The operation itself still runs at most once.
    let guard = Arc::new(
        if matches!(
            action,
            Action::Status
                | Action::Branches
                | Action::ReviewSwitch(_)
                | Action::Preview(_)
                | Action::ConflictSource(_)
                | Action::Stashes(_)
                | Action::IndexSource(_)
                | Action::Fetch
                | Action::Pull(_)
        ) {
            review_lock(&active).await?
        } else {
            lock(&active)?
        },
    );
    // The user may have returned to the assigned workspace while waiting.
    // Check both sides of the asynchronous provider lookup.
    if !Arc::ptr_eq(&host.checkout(&headers)?, &active) {
        return Err(Error::Forbidden.into());
    }
    let transfer = match action {
        Action::Fetch => checkout::Transfer::Read,
        Action::Push => checkout::Transfer::Push,
        _ => checkout::Transfer::Local,
    };
    let authorization = remote.authorize(&host, key, transfer).await?;
    if !Arc::ptr_eq(&host.checkout(&headers)?, &active) {
        return Err(Error::Forbidden.into());
    }
    let recheck = (host.clone(), headers.clone(), active.clone(), guard.clone());
    let response = blocking(move || {
        let _guard = guard;
        let remote = active.remote.as_ref().ok_or(Error::Forbidden)?;
        let access=&authorization.access;
        let git = active.git.as_ref().ok_or(Error::Forbidden)?;
        let repository=remote.transport(&host)?;
        git.verify_hosted_origin(repository)
            .map_err(|_| Error::Forbidden)?;
        let path = Path::new(document.path.as_str());
        let folder = remote.workspace_folder.as_ref().map(|path| path.as_str());
        // A conflicted file may be missing entirely. Inspect the index
        // before reading any working text or preparing a normal review.
        if let Some(conflicts) = git.unmerged_yaml_in(folder, path).map_err(|_| Error::Unavailable)? {
            if !matches!(action, Action::Status | Action::ConflictSource(_)) {
                return Err(Error::StaleInputs);
            }
            let (branch,head) = git.pipeline_ref().map_err(|_| Error::Unavailable)?;
            if let Action::ConflictSource(request) = action {
                if branch != request.branch || head != request.head {
                    return Err(Error::StaleInputs);
                }
                let target = request.target(&conflicts.paths)?;
                let text = match active.store.read(&target) {
                    Ok(file) if !file.text.contains('\0') => Some(file.text),
                    Ok(_) => return Err(Error::InvalidRequest),
                    Err(Error::NotFound) => None,
                    Err(error) => return Err(error),
                };
                let mut reply = json!({
                    "document":document, "branch":branch, "head":head, "text":text
                });
                if let Some(path) = request.sibling {
                    reply["sibling"] = json!(path);
                }
                return Ok(reply);
            }
            // Status uses the shared final provider and checkout recheck.
            return Ok(json!({
                "repository": remote.repository.name, "path": document.path, "branch":branch, "head":head,
                "conflicts":{"paths":conflicts.paths, "other":conflicts.other}
            }));
        }
        if matches!(action, Action::ConflictSource(_)) {
            return Err(Error::StaleInputs);
        }
        let saved = active.store.read(&document)?;
        let mut current = inspect(git, path)?;
        let feature = |s: &PipelineStatus| {
            access
                .default_branch
                .as_ref()
                .is_some_and(|name| !name.is_empty() && name != &s.branch)
                && s.branch != s.default_branch
        };
        if let Some(change) = expected
            && (change.branch != current.branch
                || change.head != current.head
                || change.hash != saved.hash.0)
        {
            return Err(Error::StaleInputs);
        }
        // The provider lookup and local inspection can outlive a tab switch.
        let still_active = || {
            host.checkout(&headers)
                .is_ok_and(|c| Arc::ptr_eq(&c, &active))
        };
        if !still_active() {
            return Err(Error::Forbidden);
        }
        let refresh = matches!(
            action,
            Action::Fetch | Action::Branch(_) | Action::Commit(_) | Action::Push | Action::Stage(_) | Action::Unstage(_)
        );
        let mut pushed = None;
        let mut branches = None;
        let mut destination = None;
        let mut incoming = None;
        let mut modified = None;
        match action {
            Action::Branches => {
                let refs = git.pipeline_branches().map_err(|_| Error::Unavailable)?;
                branches = Some(refs.iter().map(destination_json).collect::<Vec<_>>());
            }
            Action::ReviewSwitch(dest) => {
                let review = git
                    .review_switch(path, &dest)
                    .map_err(|_| Error::StaleInputs)?;
                destination = Some(destination_json(&dest));
                incoming = Some(incoming_json(review, &host, &active));
            }
            Action::Switch(dest, create) => {
                // Check again at confirmation. A cached remote branch may
                // have moved or gained a local counterpart since review.
                let review = git
                    .review_switch(path, &dest)
                    .map_err(|_| Error::StaleInputs)?;
                if review.target != dest.target || review.state != "ready" {
                    return Err(Error::StaleInputs);
                }
                if !still_active() {
                    return Err(Error::Forbidden);
                }
                if let Some(name) = create {
                    if current.staged || access.default_branch.as_deref() == Some(&name) {
                        return Err(Error::Forbidden);
                    }
                    active.audit_target().run(audit::Operation::Branch, || {
                        git.branch_pipeline_from(path, &current.branch, &current.head, &dest, &name)
                            .map_err(|_| Error::InvalidRequest)
                    })?;
                } else {
                    active.audit_target().run(audit::Operation::Switch, || {
                        git.switch_pipeline(path, &current.branch, &current.head, &dest)
                            .map_err(|_| Error::Unavailable)
                    })?;
                }
                remote.ref_changed();
                return opened_locked(&host, &active, Role::Editor);
            }
            Action::Fetch => {
                let basic=authorization.basic()?;
                active.audit_target().run(audit::Operation::Fetch, || {
                    git.fetch_pipeline(repository, basic, &current.branch)
                    .map_err(|_| Error::Unavailable)
                })?;
                let review = git
                    .pipeline_incoming(path)
                    .map_err(|_| Error::Unavailable)?;
                incoming = Some(incoming_json(review, &host, &active));
            }
            Action::Pull(target) => {
                let review = git
                    .pipeline_incoming(path)
                    .map_err(|_| Error::StaleInputs)?;
                if review.target != target || review.state != "ready" {
                    return Err(Error::StaleInputs);
                }
                if !still_active() {
                    return Err(Error::Forbidden);
                }
                active.audit_target().run(audit::Operation::Pull, || {
                    git.pull_pipeline(path, &current.branch, &current.head, &target)
                        .map_err(|_| Error::Unavailable)
                })?;
                remote.ref_changed();
                return opened_locked(&host, &active, Role::Editor);
            }
            Action::ConflictSource(_) => return Err(Error::StaleInputs),
            Action::Stashes(target) => {
                let revisions = git.yaml_stashes(path).map_err(|_| Error::Unavailable)?;
                let mut reply = json!({
                    "document":document, "branch":current.branch, "head":current.head, "hash":saved.hash
                });
                if let Some(id) = target {
                    // Never let this route become a general object reader.
                    if !revisions.iter().any(|entry| entry.oid == id) {
                        return Err(Error::StaleInputs);
                    }
                    let text = git.yaml_at_commit(&id, path, 1024 * 1024).map_err(|_| Error::StaleInputs)?;
                    reply["target"] = json!(id);
                    reply["text"] = json!(text);
                } else {
                    reply["entries"] = Value::Array(revisions.iter().map(|entry|
                        json!({"id":entry.oid, "time":entry.committed_at})).collect());
                }
                return Ok(reply);
            }
            Action::IndexSource(index) => {
                let review = current.index_review.as_ref().ok_or(Error::StaleInputs)?;
                if review.staged.is_empty() || preview::index_revision(review) != index {
                    return Err(Error::StaleInputs);
                }
                let text = git.yaml_at_index(path, &review.entry).map_err(|_| Error::StaleInputs)?;
                return Ok(json!({
                    "document": document, "branch": current.branch, "head": current.head,
                    "hash": saved.hash, "index": index, "text": text
                }));
            }
            Action::Preview(review) => {
                let _permit = host
                    .compilers
                    .clone()
                    .try_acquire_owned()
                    .map_err(|_| Error::Unavailable)?;
                return review.compile(git, &current, saved);
            }
            Action::Status => {
                modified = git
                    .modified_yaml_paths_in(folder)
                    .ok()
                    .map(|paths| readable_siblings(&host, &active, paths, None));
            }
            Action::Branch(name) => {
                if current.staged || access.default_branch.as_deref() == Some(&name) {
                    return Err(Error::Forbidden);
                }
                active.audit_target().run(audit::Operation::Branch, || {
                    git.pipeline_branch(&name)
                        .map_err(|_| Error::InvalidRequest)
                })?;
                remote.ref_changed();
            }
            Action::Stage(ref index) | Action::Unstage(ref index) => {
                let stage = matches!(action, Action::Stage(_));
                if !feature(&current) {
                    return Err(Error::Forbidden);
                }
                if stage == current.staged || index_revision(&current).as_ref() != Some(index) {
                    return Err(Error::StaleInputs);
                }
                let operation = if stage {audit::Operation::Stage} else {audit::Operation::Unstage};
                active.audit_target().run(operation, || {
                    if stage { git.stage(&[path]) } else { git.unstage(&[path]) }
                        .map_err(|_| Error::Unavailable)
                })?;
            }
            Action::Commit(message) => {
                if !feature(&current) || !current.can_commit {
                    return Err(Error::Forbidden);
                }
                active.audit_target().run(audit::Operation::Commit, || {
                    remote.commit(git,path,&message)
                })?;
                remote.ref_changed();
            }
            Action::Push => {
                if !feature(&current) || !current.can_publish {
                    return Err(Error::Forbidden);
                }
                let basic=authorization.basic()?;
                active.audit_target().run(audit::Operation::Push, || {
                    git.push_pipeline(repository, basic, path, &current.branch, &current.head)
                    .map_err(|_| Error::Unavailable)
                })?;
                pushed = Some((current.branch.clone(), current.head.clone()));
            }
        }
        if refresh {
            current = inspect(git, path)?;
        }
        if !still_active() {
            return Err(Error::Forbidden);
        }
        let compare_base=match repository {
            klinx_git::HostedRepository::GitHub{origin,..}=>github_compare_base(origin,access.default_branch.as_deref(),pushed,&current),
            klinx_git::HostedRepository::Tangled{..}=>None,
        };
        Ok(json!({
            "github_compare_base":compare_base,
            "branch": current.branch,
            "head": current.head,
            "hash": saved.hash,
            "repository": remote.repository.name,
            "path": document.path,
            "diff": current.diff,
            "pending_diff": current.pending_diff,
            "pending_base": current.pending_base,
            "staged": current.staged,
            "index_edit": if feature(&current) { index_revision(&current) } else { None },
            "index_review": current.index_review.as_ref().map(|review| json!({
                "revision": preview::index_revision(review),
                "staged": review.staged,
                "unstaged": review.unstaged,
            })),
            "ahead": current.ahead,
            "can_commit": feature(&current) && current.can_commit,
            "can_publish": feature(&current) && current.can_publish,
            "push_access": access.push,
            "branches": branches,
            "destination": destination,
            "modified": modified,
            "incoming": incoming
        }))
    })
    .await?;
    // Transport and checkout can outlive a grant or a tab switch. Return
    // private content only if this session still owns the same linked checkout.
    {
        let (host, headers, active, _guard) = recheck;
        let authorized = checkout::accessible(&host, &headers).await?;
        if !Arc::ptr_eq(&active, &authorized) {
            return Err(Error::Forbidden.into());
        }
    }
    Ok(response)
}

/// Offer navigation only after this action pushed the exact refreshed tip.
/// A successful status read alone does not indicate that a push took place.
fn github_compare_base<'a>(
    origin: &str,
    base: Option<&'a str>,
    pushed: Option<(String, String)>,
    current: &PipelineStatus,
) -> Option<&'a str> {
    let (branch, head) = pushed?;
    let base = base?;
    (origin == "https://github.com"
        && !base.is_empty()
        && base != branch
        && branch == current.branch
        && head == current.head
        && current.ahead == 0
        && !current.can_publish)
        .then_some(base)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn conflict_target_requires_exact_list_membership_in_the_active_workspace() {
        let request = json!({
            "document":{"workspace":"assigned","path":"team/open.yaml"},
            "branch":"main","head":"abc","sibling":"team/other.yaml"
        });
        let read: ConflictRequest = serde_json::from_value(request.clone()).unwrap();
        let listed = ["team/other.yaml".to_owned()];
        let target = read.target(&listed).unwrap();
        assert_eq!(target.workspace, read.document.workspace);
        assert_eq!(target.path.as_str(), "team/other.yaml");
        assert!(read.target(&[]).is_err());
        for path in ["team/open.yaml", "team-old/other.yaml", "other.yaml"] {
            let mut body = request.clone();
            body["sibling"] = json!(path);
            let read: ConflictRequest = serde_json::from_value(body).unwrap();
            assert!(
                read.target(&["team/open.yaml".into(), listed[0].clone()])
                    .is_err()
            );
        }
        for path in ["../other.yaml", "/other.yaml", "team/.git/config.yaml"] {
            let mut body = request.clone();
            body["sibling"] = json!(path);
            assert!(serde_json::from_value::<ConflictRequest>(body).is_err());
        }
    }

    #[test]
    fn sibling_limit_applies_after_scope_and_before_reading_files() {
        use klinx_api::{WorkspaceId, WorkspacePath};
        use std::fs;
        let root = std::env::temp_dir().join(Uuid::new_v4().to_string());
        fs::create_dir(&root).unwrap();
        let workspace = WorkspaceId("assigned".into());
        let names: Vec<_> = (0..14).map(|i| format!("pipe{i}.yaml")).collect();
        for name in &names {
            fs::write(root.join(name), "saved").unwrap();
        }
        let host = Host::new("http://127.0.0.1:5555".into());
        let active = Checkout {
            owner: None,
            remote: None,
            git: None,
            templates: Arc::default(),
            creatable: Arc::default(),
            pipelines: names
                .iter()
                .map(|s| WorkspacePath::try_from(s.as_str()).unwrap())
                .collect(),
            store: Storage::open(&root, workspace.clone()).unwrap(),
            document: DocumentId {
                workspace,
                path: WorkspacePath::try_from("pipe0.yaml").unwrap(),
            },
        };
        let mut candidates = vec!["outside.yaml".to_owned()];
        candidates.extend(names.clone());
        assert_eq!(
            readable_siblings(&host, &active, candidates.clone(), None),
            json!({"paths":names[1..13],"other":true})
        );
        // An unreadable file consumes a read attempt. Never fill its slot by
        // scanning beyond the budget, or reveal the unreadable name.
        fs::remove_file(root.join(&names[1])).unwrap();
        assert_eq!(
            readable_siblings(&host, &active, candidates, None),
            json!({"paths":names[2..13],"other":true})
        );
        assert_eq!(
            readable_siblings(
                &host,
                &active,
                vec!["outside.yaml".into(), names[1].clone()],
                None
            ),
            json!({"paths":[],"other":false})
        );
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn github_compare_base_requires_matching_completed_push() {
        let mut status = PipelineStatus {
            branch: "feat/change".into(),
            head: "a".repeat(40),
            default_branch: "trunk".into(),
            diff: String::new(),
            pending_diff: String::new(),
            pending_base: None,
            staged: false,
            index_review: None,
            index_edit_entry: None,
            ahead: 0,
            can_commit: false,
            can_publish: false,
        };
        let pushed = Some((status.branch.clone(), status.head.clone()));
        let origin = "https://github.com";
        assert_eq!(
            github_compare_base(origin, Some("trunk"), pushed.clone(), &status),
            Some("trunk")
        );
        assert!(github_compare_base(origin, Some("trunk"), None, &status).is_none());
        assert!(
            github_compare_base(
                "http://127.0.0.1:9000",
                Some("trunk"),
                pushed.clone(),
                &status
            )
            .is_none()
        );
        assert!(github_compare_base(origin, None, pushed.clone(), &status).is_none());
        assert!(
            github_compare_base(origin, Some("feat/change"), pushed.clone(), &status).is_none()
        );
        status.ahead = 1;
        assert!(github_compare_base(origin, Some("trunk"), pushed.clone(), &status).is_none());
        status.ahead = 0;
        status.head = "b".repeat(40);
        assert!(github_compare_base(origin, Some("trunk"), pushed, &status).is_none());
    }
}
