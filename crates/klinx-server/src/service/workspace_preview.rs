//! One short-lived set of input identities per editor session. Keep no rows in the
//! session. Reopen the assigned file and require byte equality on every use.
use super::*;
use compile::preview::fixture::{self, Adapter, Fixture, Variables};
use klinx_api::{ContentHash, v1::Reference};
use serde_json::Value;
use std::sync::Weak;

// Requests can outlive the session while blocked on the compiler socket.
// Only the active session owns the token that keeps the worker running.
pub(super) struct Active {
    lease: Arc<Lease>,
    owner: Arc<()>,
}

#[derive(Default)]
pub(super) struct PendingStart(Option<Uuid>);

impl PendingStart {
    fn begin(&mut self) -> Uuid {
        let attempt = Uuid::new_v4();
        self.0 = Some(attempt);
        attempt
    }

    fn finish(&mut self, attempt: Uuid) -> Result<()> {
        if self.0 != Some(attempt) {
            return Err(Error::StaleInputs.into());
        }
        self.0 = None;
        Ok(())
    }
}

#[test]
fn an_older_start_cannot_install_a_lease_or_cancel_its_replacement() {
    let mut pending = PendingStart::default();
    let first = pending.begin();
    let second = pending.begin();
    let latest = pending.begin();
    assert!(matches!(
        pending.finish(second),
        Err(Failure(Error::StaleInputs))
    ));
    assert!(pending.finish(latest).is_ok());
    assert!(matches!(
        pending.finish(first),
        Err(Failure(Error::StaleInputs))
    ));
    assert!(pending.finish(latest).is_err());
}

struct Access {
    lease: Arc<Lease>,
    checkout: Arc<Checkout>,
    owner: Weak<()>,
}

struct Lease {
    id: String,
    checkout: Weak<Checkout>,
    inputs: Vec<(String, Adapter, blake3::Hash)>,
    saved_hash: ContentHash,
    git_ref: Option<Reference>,
    deadline: Instant,
    rows: usize,
    vars: blake3::Hash,
    versions: Vec<Version>,
    retained: Mutex<Option<compile::preview::retained::Retained>>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Start {
    #[serde(default)]
    versions: Vec<Version>,
    #[serde(default)]
    catalog: bool,
    #[serde(default)]
    vars: Variables,
    document: DocumentId,
    source: String,
    #[serde(default)]
    additional: Vec<String>,
    saved_hash: ContentHash,
    git_ref: Option<Reference>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Read {
    #[serde(default)]
    vars: Variables,
    handle: String,
    request: compile::preview::Request,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Release {
    handle: String,
}

pub(super) fn routes(routes: Router<App>) -> Router<App> {
    routes
        .route(
            "/preview/check",
            post(compatible).layer(DefaultBodyLimit::max(16384)),
        )
        .route(
            "/preview/start",
            post(start).layer(DefaultBodyLimit::max(16384)),
        )
        .route(
            "/preview/read",
            post(read).layer(DefaultBodyLimit::max(2 * 1024 * 1024)),
        )
        .route(
            "/preview/pause",
            post(pause).layer(DefaultBodyLimit::max(2 * 1024 * 1024)),
        )
        .route(
            "/preview/compare",
            post(compare).layer(DefaultBodyLimit::max(2 * 1024 * 1024)),
        )
        .route(
            "/preview/validate",
            post(validate).layer(DefaultBodyLimit::max(2 * 1024 * 1024)),
        )
        .route(
            "/preview/release",
            post(release).layer(DefaultBodyLimit::max(256)),
        )
}

fn session<T>(
    host: &Host,
    headers: &HeaderMap,
    f: impl FnOnce(&mut Session) -> Result<T>,
) -> Result<T> {
    let key = host.key(headers).ok_or(Error::Unauthenticated)?;
    let mut sessions = host.sessions.lock().map_err(|_| Error::Unavailable)?;
    // Shutdown closes long polls before revoking captures under this same
    // lock. An in-flight start must never reinstall a lease during drain.
    if host.polls.is_closed() {
        return Err(Error::Unavailable.into());
    }
    let active = sessions
        .get_mut(&key)
        .filter(|s| s.expires > Instant::now())
        .ok_or(Error::Unauthenticated)?;
    github::checkout::expire(active);
    if active.role != Role::Editor
        || !host.preview_allowed(&active.checkout)
        || active.checkout.owner.is_none()
    {
        return Err(Error::Forbidden.into());
    }
    f(active)
}

fn get(host: &Host, headers: &HeaderMap, handle: &str) -> Result<Access> {
    session(host, headers, |active| {
        let capture = active
            .preview
            .as_ref()
            .filter(|c| c.lease.id == handle)
            .ok_or(Error::Forbidden)?;
        let lease = &capture.lease;
        if lease.deadline <= Instant::now()
            || !lease.checkout.ptr_eq(&Arc::downgrade(&active.checkout))
        {
            active.preview = None;
            return Err(Error::StaleInputs.into());
        }
        Ok(Access {
            lease: lease.clone(),
            checkout: active.checkout.clone(),
            owner: Arc::downgrade(&capture.owner),
        })
    })
}

async fn authorize(host: &App, headers: &HeaderMap, checkout: &Arc<Checkout>) -> Result<()> {
    if checkout.remote.is_some()
        && !Arc::ptr_eq(
            &github::checkout::accessible(host, headers).await?,
            checkout,
        )
    {
        return Err(Error::StaleInputs.into());
    }
    Ok(())
}

#[derive(Clone, Deserialize)]
#[serde(deny_unknown_fields)]
struct Version {
    document: DocumentId,
    saved_hash: ContentHash,
    draft_revision: String,
}

// Versions contain only identities. Rebuild the complete authorized set
// from the current checkout under one Git lock, never from caller paths
// outside the pipeline catalog.
fn check(
    app: &Host,
    versions: &[Version],
    checkout: &Checkout,
    hash: &ContentHash,
    reference: &Option<Reference>,
) -> std::result::Result<(String, Option<compile::bindings::Request>), Error> {
    let _guard = github::actions::lock(checkout)?;
    let saved = checkout.store.read(&checkout.document)?;
    if &saved.hash != hash || &github::actions::reference(checkout)? != reference {
        return Err(Error::StaleInputs);
    }
    if versions.is_empty() {
        return Ok((saved.text, None));
    }
    if !(2..=9).contains(&versions.len())
        || versions[0].document != checkout.document
        || versions[0].saved_hash != *hash
    {
        return Err(Error::InvalidRequest);
    }
    let catalog = pipelines::catalog(app, checkout)?;
    let mut remaining = 1024 * 1024usize;
    let mut drafts = Vec::new();
    for version in versions {
        let doc = &version.document;
        if doc.workspace != checkout.document.workspace
            || !(catalog.contains(&doc.path)
                || (checkout.remote.is_none() && checkout.creatable.contains(&doc.path)))
        {
            return Err(Error::Forbidden);
        }
        let current = checkout.store.read(doc)?;
        if current.hash != version.saved_hash {
            return Err(Error::StaleInputs);
        }
        remaining = remaining
            .checked_sub(current.text.len())
            .ok_or(Error::InvalidRequest)?;
        drafts.push(compile::bindings::Draft {
            document: doc.clone(),
            saved_hash: current.hash,
            text: current.text,
            draft_revision: version.draft_revision.clone(),
        });
    }
    let set = compile::bindings::Request {
        root: drafts.remove(0),
        contracts: drafts,
        git_ref: reference.clone(),
    };
    set.validate()?;
    Ok((saved.text, Some(set)))
}

// Qualification never opens the assigned CSV or creates a lease. Capture
// repeats it on authoritative saved bytes, even for direct API callers.
async fn qualify(
    host: &App,
    headers: &HeaderMap,
    input: &Start,
) -> Result<(Arc<Checkout>, Vec<(String, Adapter)>)> {
    let checkout = session(host, headers, |active| Ok(active.checkout.clone()))?;
    authorize(host, headers, &checkout).await?;
    let inputs = host.locations.debug_inputs(&checkout);
    if checkout.document != input.document || !inputs.iter().any(|(id, _, _)| *id == input.source) {
        return Err(Error::Forbidden.into());
    }
    if input.additional.len() > 7
        || (input.catalog && !input.additional.is_empty())
        || input.additional.iter().enumerate().any(|(i, id)| {
            id == &input.source
                || input.additional[..i].contains(id)
                || !inputs.iter().any(|(key, _, _)| key == id)
        })
    {
        return Err(Error::InvalidRequest.into());
    }
    let (ids, bindings): (Vec<_>, Vec<_>) = inputs
        .into_iter()
        .filter(|(id, _, _)| {
            input.catalog || *id == input.source || input.additional.iter().any(|key| key == id)
        })
        .map(|(id, _, binding)| (id.to_string(), binding))
        .unzip();
    let vars = input.vars.clone();
    let permit = host
        .compilers
        .clone()
        .try_acquire_owned()
        .map_err(|_| Error::Unavailable)?;
    let current = checkout.clone();
    let hash = input.saved_hash.clone();
    let reference = input.git_ref.clone();
    let app = host.clone();
    let versions = input.versions.clone();
    let Json(compatible) = blocking(move || {
        let _permit = permit;
        let (text, set) = check(&app, &versions, &current, &hash, &reference)?;
        if let Some(request) = &set {
            compile::bindings::run(request)?;
        }
        let compatible = fixture::qualify(text, bindings, vars, set.is_some())?;
        let compatible = ids
            .into_iter()
            .zip(compatible)
            .filter_map(|(id, adapter)| Some((id, adapter?)))
            .collect::<Vec<_>>();
        check(&app, &versions, &current, &hash, &reference)?;
        Ok(compatible)
    })
    .await?;
    session(host, headers, |active| {
        if !Arc::ptr_eq(&active.checkout, &checkout) {
            return Err(Error::StaleInputs.into());
        }
        Ok((checkout, compatible))
    })
}

async fn compatible(
    State(host): State<App>,
    headers: HeaderMap,
    Json(input): Json<Start>,
) -> Result<Json<Value>> {
    let (_, choices) = qualify(&host, &headers, &input).await?;
    Ok(Json(if input.catalog {
        json!(choices.into_iter().map(|(id, _)| id).collect::<Vec<_>>())
    } else {
        json!(choices.len() == input.additional.len() + 1)
    }))
}

async fn start(
    State(host): State<App>,
    headers: HeaderMap,
    Json(input): Json<Start>,
) -> Result<Json<Value>> {
    if input.catalog {
        return Err(Error::InvalidRequest.into());
    }
    // Several starts can qualify concurrently. Only the most recent one
    // may replace the active lease, even if an older compiler finishes last.
    let attempt = session(&host, &headers, |active| Ok(active.preview_start.begin()))?;
    let (checkout, compatible) = qualify(&host, &headers, &input).await?;
    let mut names = std::collections::HashSet::new();
    if compatible.len() != 1 + input.additional.len()
        || compatible
            .iter()
            .any(|(_, a)| !names.insert(a.binding.node.clone()))
    {
        return Err(Error::InvalidRequest.into());
    }
    let app = host.clone();
    let permit = host
        .searches
        .clone()
        .try_acquire_owned()
        .map_err(|_| Error::Unavailable)?;
    let Json(lease) = blocking(move || {
        let _permit = permit;
        check(
            &app,
            &input.versions,
            &checkout,
            &input.saved_hash,
            &input.git_ref,
        )?;
        let mut rows = 0;
        let mut inputs = Vec::new();
        for (id, adapter) in compatible {
            let csv = app.locations.snapshot(&checkout, &id)?;
            rows += adapter.count(&csv).ok_or(Error::InvalidRequest)?;
            if rows > 100 {
                return Err(Error::InvalidRequest);
            }
            inputs.push((id, adapter, blake3::hash(csv.as_bytes())));
        }
        // A different assignment may have changed while the last file
        // was being parsed. Reauthorize the whole set before publishing it.
        for (id, _, revision) in &inputs {
            let current = app.locations.snapshot(&checkout, id)?;
            if blake3::hash(current.as_bytes()) != *revision {
                return Err(Error::StaleInputs);
            }
        }
        check(
            &app,
            &input.versions,
            &checkout,
            &input.saved_hash,
            &input.git_ref,
        )?;
        Ok(Arc::new(Lease {
            id: attempt.simple().to_string(),
            checkout: Arc::downgrade(&checkout),
            inputs,
            saved_hash: input.saved_hash,
            versions: input.versions,
            git_ref: input.git_ref,
            deadline: Instant::now() + Duration::from_secs(60),
            rows,
            vars: digest(&input.vars)?,
            retained: Mutex::new(None),
        }))
    })
    .await?;
    session(&host, &headers, |active| {
        active.preview_start.finish(attempt)?;
        if !lease.checkout.ptr_eq(&Arc::downgrade(&active.checkout)) {
            return Err(Error::StaleInputs.into());
        }
        active.preview = Some(Active {
            lease: lease.clone(),
            owner: Arc::new(()),
        });
        Ok(Json(
            json!({"handle":lease.id,"rows":lease.rows,"lifetime_seconds":60}),
        ))
    })
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Edit {
    #[serde(default)]
    contracts: Vec<compile::bindings::Draft>,
    advance: Option<compile::preview::retained::Step>,
    handle: String,
    draft: CompileRequest,
}

fn digest(vars: &Variables) -> std::result::Result<blake3::Hash, Error> {
    Ok(blake3::hash(
        &serde_json::to_vec(vars).map_err(|_| Error::InvalidRequest)?,
    ))
}

enum Operation {
    Validate(compile::preview::Request),
    Read(compile::preview::Request),
    Pause(compile::preview::Request),
    Compare(
        CompileRequest,
        Option<compile::preview::retained::Step>,
        Vec<compile::bindings::Draft>,
    ),
}

async fn pause(
    State(host): State<App>,
    headers: HeaderMap,
    Json(input): Json<Read>,
) -> Result<Json<Value>> {
    execute(
        host,
        headers,
        input.handle,
        Operation::Pause(input.request),
        input.vars,
    )
    .await
}

async fn compare(
    State(host): State<App>,
    headers: HeaderMap,
    Json(input): Json<Edit>,
) -> Result<Json<Value>> {
    execute(
        host,
        headers,
        input.handle,
        Operation::Compare(input.draft, input.advance, input.contracts),
        Variables::new(),
    )
    .await
}

// A comparison may wait at its private owner while the coordinator
// acknowledges it. Recheck the live lease without replaying any stage.
async fn validate(
    State(host): State<App>,
    headers: HeaderMap,
    Json(input): Json<Read>,
) -> Result<Json<Value>> {
    execute(
        host,
        headers,
        input.handle,
        Operation::Validate(input.request),
        input.vars,
    )
    .await
}

async fn read(
    State(host): State<App>,
    headers: HeaderMap,
    Json(input): Json<Read>,
) -> Result<Json<Value>> {
    execute(
        host,
        headers,
        input.handle,
        Operation::Read(input.request),
        input.vars,
    )
    .await
}

async fn execute(
    host: App,
    headers: HeaderMap,
    handle: String,
    operation: Operation,
    vars: Variables,
) -> Result<Json<Value>> {
    let Access {
        lease,
        checkout,
        owner,
    } = get(&host, &headers, &handle)?;
    authorize(&host, &headers, &checkout).await?;
    let draft = match &operation {
        Operation::Read(request) | Operation::Pause(request) | Operation::Validate(request) => {
            if let Some(root) = lease.versions.first() {
                if request.draft.identity.draft_revision != root.draft_revision
                    || request.contracts.len() + 1 != lease.versions.len()
                    || request
                        .contracts
                        .iter()
                        .zip(&lease.versions[1..])
                        .any(|(d, v)| {
                            d.document != v.document
                                || d.draft_revision != v.draft_revision
                                || d.saved_hash != v.saved_hash
                                || blake3::hash(d.text.as_bytes()).to_hex().as_str()
                                    != v.saved_hash.0
                        })
                {
                    return Err(Error::InvalidRequest.into());
                }
            } else if !request.contracts.is_empty() || !request.calls.is_empty() {
                return Err(Error::InvalidRequest.into());
            }
            if digest(&vars)? != lease.vars {
                return Err(Error::InvalidRequest.into());
            }
            if request.input.is_some_and(|i| i.get() > lease.rows as u64) {
                return Err(Error::InvalidRequest.into());
            }
            &request.draft
        }
        Operation::Compare(draft, advance, contracts) => {
            // Only text is editable. Reuse the saved identities and ordering
            // from admission, including for unchanged sibling definitions.
            let expected = lease.versions.get(1..).unwrap_or_default();
            if contracts.len() != expected.len()
                || (!expected.is_empty() && advance.is_some())
                || contracts.iter().zip(expected).any(|(d, v)| {
                    d.document != v.document
                        || d.saved_hash != v.saved_hash
                        || d.draft_revision != v.draft_revision
                })
            {
                return Err(Error::InvalidRequest.into());
            }
            draft
        }
    };
    if checkout.document != draft.identity.document {
        return Err(Error::Forbidden.into());
    }
    let permit = host
        .compilers
        .clone()
        .try_acquire_owned()
        .map_err(|_| Error::Unavailable)?;
    let app = host.clone();
    let caller = headers.clone();
    let result = blocking(move || {
        let _permit = permit;
        let draft = match &operation {
            Operation::Read(r) | Operation::Pause(r) | Operation::Validate(r) => {
                Some(r.draft.text.clone())
            }
            Operation::Compare(..) => None,
        };
        // Revoke here even if the HTTP client disconnects during the
        // blocking read. A restored file cannot revive a failed check.
        let invalidate = || {
            let _ = session(&app, &caller, |active| {
                if active
                    .preview
                    .as_ref()
                    .is_some_and(|current| Arc::ptr_eq(&current.lease, &lease))
                {
                    active.preview = None;
                }
                Ok(())
            });
            Error::StaleInputs
        };
        let snapshot = || {
            let (saved, _) = check(
                &app,
                &lease.versions,
                &checkout,
                &lease.saved_hash,
                &lease.git_ref,
            )
            .map_err(|_| invalidate())?;
            if draft.as_ref().is_some_and(|text| *text != saved) {
                return Err(invalidate());
            }
            let mut files = Vec::new();
            for (id, adapter, revision) in &lease.inputs {
                let csv = app
                    .locations
                    .snapshot(&checkout, id)
                    .map_err(|_| invalidate())?;
                if blake3::hash(csv.as_bytes()) != *revision {
                    return Err(invalidate());
                }
                files.push(Fixture {
                    csv,
                    adapter: adapter.clone(),
                    vars: Variables::new(),
                    additional: vec![],
                });
            }
            let mut first = files.pop().ok_or_else(invalidate)?;
            first.additional = files;
            Ok(first)
        };
        let mut csv = snapshot()?;
        csv.vars = vars;
        let output = (|| {
            Ok(match operation {
                Operation::Validate(_) => {
                    let slot = lease.retained.try_lock().map_err(|_| Error::Unavailable)?;
                    json!({"retained":slot.is_some()})
                }
                Operation::Read(request) => compile::preview::workspace(request, csv)?,
                Operation::Pause(request) => {
                    let mut slot = lease.retained.try_lock().map_err(|_| Error::Unavailable)?;
                    if slot.is_some() {
                        return Err(Error::InvalidRequest);
                    }
                    use compile::preview::retained::{Pause, Retained};
                    match Retained::start(request, csv, lease.deadline, owner)? {
                        Pause::Ready(worker) => {
                            *slot = Some(worker);
                            json!({"paused":true})
                        }
                        Pause::Refused(problem) => json!({"paused":false,"problem":problem}),
                    }
                }
                Operation::Compare(draft, advance, contracts) => {
                    let mut slot = lease.retained.try_lock().map_err(|_| Error::Unavailable)?;
                    slot.as_mut()
                        .ok_or(Error::InvalidRequest)?
                        .compare(
                            &draft,
                            advance,
                            contracts.into_iter().map(|d| d.text).collect(),
                        )
                        .map_err(|err| {
                            if err == Error::StaleInputs {
                                invalidate()
                            } else {
                                err
                            }
                        })?
                }
            })
        })();
        snapshot()?;
        output
    })
    .await;
    if result.is_ok() {
        get(&host, &headers, &handle)?;
    }
    result
}

async fn release(
    State(host): State<App>,
    headers: HeaderMap,
    Json(input): Json<Release>,
) -> Result<Json<Value>> {
    session(&host, &headers, |active| {
        if active
            .preview
            .as_ref()
            .is_some_and(|capture| capture.lease.id == input.handle)
        {
            active.preview = None;
        }
        Ok(Json(json!({})))
    })
}
