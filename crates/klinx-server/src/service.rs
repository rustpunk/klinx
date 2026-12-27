//! The authenticated session selects a server-held checkout. A request may
//! narrow that authority, but cannot supply a checkout root or an acting user.
mod audit;
mod bindings;
pub(crate) mod channels;
mod data;
pub(crate) mod demo;
mod events;
mod pipelines;
mod roles;
mod starters;
pub(crate) mod tangled;
#[cfg(feature = "debugger")]
mod trial;
pub(crate) mod views;
#[cfg(feature = "debugger")]
mod visitor;
#[cfg(feature = "debugger")]
mod workspace_preview;
use roles::Role;
pub(crate) mod github;
mod history;
mod jobs;
pub(crate) mod oidc;
use crate::{compile, storage::Storage};
use axum::{
    Json, Router,
    extract::{DefaultBodyLimit, Request, State},
    http::{HeaderMap, StatusCode, header},
    middleware::{self, Next},
    response::{IntoResponse, Response},
    routing::post,
};
use klinx_api::{CompileRequest, DocumentId, WorkspaceError as Error, WriteRequest};
use serde::Deserialize;
use serde_json::json;
use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};
use tokio::sync::Semaphore;
use uuid::Uuid;

pub(crate) struct Checkout {
    pub(crate) owner: Option<blake3::Hash>,
    pub(crate) remote: Option<github::checkout::Remote>,
    pub(crate) git: Option<Arc<klinx_git::GitCliOps>>,
    pub(crate) templates: Arc<[klinx_api::WorkspacePath]>,
    pub(crate) creatable: Arc<[klinx_api::WorkspacePath]>,
    pub(crate) pipelines: Arc<[klinx_api::WorkspacePath]>,
    /// None when the user may not read the channels of the workspace.
    pub(crate) channels: Option<Arc<channels::Shelf>>,
    pub(crate) store: Storage,
    pub(crate) document: DocumentId,
}

struct Session {
    role: Role,
    polls: Arc<Semaphore>,
    home: Arc<Checkout>,
    selection: Option<pipelines::Receipt>,
    expired_document: Option<DocumentId>,
    link: github::Link,
    tangled: tangled::Link,
    checkout: Arc<Checkout>,
    #[cfg(feature = "debugger")]
    preview: Option<workspace_preview::Active>,
    #[cfg(feature = "debugger")]
    preview_start: workspace_preview::PendingStart,
    expires: Instant,
}

pub(crate) struct Host {
    provider: Option<oidc::Provider>,
    pub(crate) github: Option<github::Provider>,
    pub(crate) tangled: Option<tangled::Provider>,
    origin: String,
    cookie: String,
    accounts: HashMap<blake3::Hash, Arc<Checkout>>,
    locations: data::Locations,
    /// None where each browser keeps the views that are saved in it.
    pub(crate) views: Option<views::Store>,
    sessions: Mutex<HashMap<blake3::Hash, Session>>,
    searches: Arc<Semaphore>,
    compilers: Arc<Semaphore>,
    /// Checks of many channels take turns, so that they never keep all of the
    /// compilers from everyone else.
    checks: Arc<Semaphore>,
    #[cfg(feature = "debugger")]
    testers: Arc<Semaphore>,
    #[cfg(feature = "debugger")]
    waiting: Arc<Semaphore>,
    polls: Arc<Semaphore>,
    #[cfg(feature = "debugger")]
    trials: trial::Trials,
}

type App = Arc<Host>;
struct Failure(Error);
type Result<T> = std::result::Result<T, Failure>;
impl From<Error> for Failure {
    fn from(e: Error) -> Self {
        Self(e)
    }
}
impl IntoResponse for Failure {
    fn into_response(self) -> Response {
        let status = match self.0 {
            Error::Unauthenticated => StatusCode::UNAUTHORIZED,
            Error::Forbidden => StatusCode::FORBIDDEN,
            Error::NotFound => StatusCode::NOT_FOUND,
            Error::Conflict { .. } | Error::StaleInputs => StatusCode::CONFLICT,
            Error::Unavailable | Error::Busy => StatusCode::SERVICE_UNAVAILABLE,
            _ => StatusCode::BAD_REQUEST,
        };
        (status, Json(self.0)).into_response()
    }
}

impl Host {
    pub(crate) fn new(origin: String) -> Self {
        Self {
            provider: None,
            github: None,
            tangled: None,
            origin,
            cookie: format!("klinx_{}", Uuid::new_v4().simple()),
            accounts: HashMap::new(),
            locations: data::Locations::default(),
            views: None,
            sessions: Mutex::default(),
            searches: Arc::new(Semaphore::new(2)),
            compilers: Arc::new(Semaphore::new(2)),
            checks: Arc::new(Semaphore::new(1)),
            #[cfg(feature = "debugger")]
            testers: Arc::new(Semaphore::new(2)),
            #[cfg(feature = "debugger")]
            waiting: Arc::new(Semaphore::new(10)),
            polls: Arc::new(Semaphore::new(64)),
            #[cfg(feature = "debugger")]
            trials: Default::default(),
        }
    }
    // Forwarded headers never participate in origin or cookie decisions.
    fn matches_host(&self, headers: &HeaderMap) -> bool {
        let Some((_, authority)) = self.origin.split_once("://") else {
            return false;
        };
        headers
            .get_all(header::HOST)
            .iter()
            .map(|v| v.as_bytes())
            .eq([authority.as_bytes()])
    }

    fn cookie_flags(&self) -> &'static str {
        if self.origin.starts_with("https://") {
            "; Secure"
        } else {
            ""
        }
    }

    pub(crate) fn register(&mut self, token: &str, checkout: Checkout) {
        self.accounts
            .insert(blake3::hash(token.as_bytes()), Arc::new(checkout));
    }
    pub(crate) fn with_provider(mut self, provider: oidc::Provider) -> Self {
        self.provider = Some(provider);
        self
    }
    #[cfg(test)]
    fn router(self) -> Router {
        self.into_server().0
    }

    /// For its requests. Test results that nobody reads are let go from now on.
    fn shared(self) -> App {
        let app = Arc::new(self);
        #[cfg(feature = "debugger")]
        tokio::spawn(trial::sweep(
            Arc::downgrade(&app),
            trial::SWEEP,
            trial::LIFETIME,
        ));
        app
    }

    pub(crate) fn into_server(self) -> (Router, impl FnOnce()) {
        let app = self.shared();
        let routes = if app.provider.is_some() {
            Router::new().route("/oidc/start", post(oidc::start))
        } else {
            Router::new().route("/session", post(login))
        };
        let writes = Router::new()
            .route("/save", post(save))
            .route("/save-as", post(starters::save_as))
            .route(
                "/schema-save",
                post(pipelines::schema_save).layer(DefaultBodyLimit::max(4 * 1024 * 1024)),
            )
            .route(
                "/channel-save",
                post(pipelines::channel_save).layer(DefaultBodyLimit::max(2 * 1024 * 1024)),
            )
            .route(
                "/channel-create",
                post(pipelines::channel_create).layer(DefaultBodyLimit::max(64 * 1024)),
            )
            .route(
                "/create",
                post(starters::create).layer(DefaultBodyLimit::max(8192)),
            );
        let writes =
            if app.github.is_some() || app.tangled.as_ref().is_some_and(|p| p.pool.is_some()) {
                github::actions::register(writes)
            } else {
                writes
            };
        let writes = if app.github.is_some() {
            github::protected(writes)
        } else {
            writes
        };
        let writes = if app.tangled.is_some() {
            tangled::protected(writes).route(
                "/tangled/inspect",
                post(tangled::inspect).layer(DefaultBodyLimit::max(1024)),
            )
        } else {
            writes
        };
        #[cfg(feature = "debugger")]
        let writes = trial::routes(workspace_preview::routes(writes));
        let guarded = routes
            .merge(writes.route_layer(middleware::from_fn_with_state(app.clone(), require_editor)))
            .route("/logout", post(logout))
            .route(
                "/pipelines",
                post(pipelines::list).layer(DefaultBodyLimit::max(4096)),
            )
            .route(
                "/channels",
                post(pipelines::channels).layer(DefaultBodyLimit::max(8192)),
            )
            .route(
                "/channel",
                post(pipelines::channel).layer(DefaultBodyLimit::max(8192)),
            )
            .route(
                "/schema-uses",
                post(pipelines::schema_uses).layer(DefaultBodyLimit::max(128 * 1024)),
            )
            .route(
                "/schemas",
                post(pipelines::schemas).layer(DefaultBodyLimit::max(128 * 1024)),
            )
            .route(
                "/search",
                post(pipelines::search).layer(DefaultBodyLimit::max(4096)),
            )
            .route(
                "/select",
                post(pipelines::select).layer(DefaultBodyLimit::max(8192)),
            )
            .route("/open", post(open))
            .route(
                "/data/list",
                post(data::list).layer(DefaultBodyLimit::max(8192)),
            )
            .route(
                "/data/read",
                post(data::read).layer(DefaultBodyLimit::max(16384)),
            )
            .route(
                "/events",
                post(events::poll).layer(DefaultBodyLimit::max(1024)),
            )
            .route(
                "/schema-check",
                post(pipelines::schema_check).layer(DefaultBodyLimit::max(4 * 1024 * 1024)),
            )
            .route("/composition", post(bindings::check))
            .route(
                "/composition/saved",
                post(pipelines::saved_contracts).layer(DefaultBodyLimit::max(64 * 1024)),
            )
            .route(
                "/composition/current",
                post(bindings::validate_versions).layer(DefaultBodyLimit::max(64 * 1024)),
            )
            .route(
                "/git/composition",
                post(history::composition).layer(DefaultBodyLimit::max(64 * 1024)),
            )
            .route("/git/history", post(history::list))
            .route("/git/attribution", post(history::attribution))
            .route("/git/compare", post(history::compare))
            .route("/git/version", post(history::version))
            .route("/compile", post(build))
            .route("/channel-check", post(check_channels));
        let guarded = views::routes(guarded)
            .layer(DefaultBodyLimit::max(7 * 1024 * 1024))
            .layer(middleware::from_fn_with_state(app.clone(), guard));
        let guarded = Router::new().nest(klinx_api::v1::PREFIX, guarded);
        // Provider redirects cannot send the editor's custom request header.
        // Each callback instead checks its own browser binding and state.
        let guarded = if app.github.is_some() {
            github::callbacks(guarded)
        } else {
            guarded
        };
        let guarded = if app.tangled.is_some() {
            tangled::callbacks(guarded)
                .route(tangled::CLIENT_PATH, axum::routing::get(tangled::metadata))
        } else {
            guarded
        };
        let routes = if app.provider.is_some() {
            guarded.route("/api/oidc/callback", axum::routing::get(oidc::callback))
        } else {
            guarded
        };
        let router = routes.with_state(app.clone());
        let shutdown = move || {
            app.polls.close();
            // Draining requests may be blocked on compiler I/O. Revoke the
            // session owners before waiting for those requests to finish.
            #[cfg(feature = "debugger")]
            for session in app
                .sessions
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .values_mut()
            {
                session.preview = None;
            }
        };
        (router, shutdown)
    }
    fn key(&self, headers: &HeaderMap) -> Option<blake3::Hash> {
        Self::cookie_key(headers, &self.cookie)
    }
    fn cookie_key(headers: &HeaderMap, cookie: &str) -> Option<blake3::Hash> {
        let mut matching = headers
            .get_all(header::COOKIE)
            .iter()
            .filter_map(|v| v.to_str().ok())
            .flat_map(|s| s.split(';'))
            .filter_map(|v| v.trim().split_once('='))
            .filter(|(name, _)| *name == cookie);
        let (_, value) = matching.next()?;
        if matching.next().is_some() {
            return None;
        }
        Some(blake3::hash(value.as_bytes()))
    }
    fn role(&self, headers: &HeaderMap) -> Result<Role> {
        let key = self.key(headers).ok_or(Error::Unauthenticated)?;
        let sessions = self.sessions.lock().map_err(|_| Error::Unavailable)?;
        let session = sessions
            .get(&key)
            .filter(|s| s.expires > Instant::now())
            .ok_or(Error::Unauthenticated)?;
        Ok(session.role)
    }
    fn checkout(&self, headers: &HeaderMap) -> Result<Arc<Checkout>> {
        let key = self.key(headers).ok_or(Error::Unauthenticated)?;
        let mut sessions = self.sessions.lock().map_err(|_| Error::Unavailable)?;
        let active = sessions
            .get_mut(&key)
            .filter(|s| s.expires > Instant::now())
            .ok_or(Error::Unauthenticated)?;
        github::checkout::expire(active);
        Ok(active.checkout.clone())
    }
}

// Only the signed-in session carries the grant. Check before body extraction,
// including for GitHub linking and checkout selection.
async fn require_editor(State(host): State<App>, request: Request, next: Next) -> Result<Response> {
    if host.role(request.headers())? != Role::Editor {
        return Err(Error::Forbidden.into());
    }
    Ok(next.run(request).await)
}

async fn guard(State(host): State<App>, request: Request, next: Next) -> Response {
    let h = request.headers();
    let valid = host.matches_host(h)
        && h.get_all(header::ORIGIN)
            .iter()
            .map(|v| v.as_bytes())
            .eq([host.origin.as_bytes()])
        && h.get("x-klinx").is_some_and(|v| v == "1");
    let mut response = if valid {
        next.run(request).await
    } else {
        Failure(Error::Forbidden).into_response()
    };
    response.headers_mut().insert(
        header::CACHE_CONTROL,
        axum::http::HeaderValue::from_static("no-store"),
    );
    response
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Login {
    token: String,
}
async fn login(
    State(host): State<App>,
    headers: HeaderMap,
    Json(login): Json<Login>,
) -> Result<impl IntoResponse> {
    let checkout = host
        .accounts
        .get(&blake3::hash(login.token.as_bytes()))
        .ok_or(Error::Unauthenticated)?;
    let session = issue(&host, &headers, checkout, 3600, Role::Editor)?;
    Ok(([(header::SET_COOKIE, session)], Json(json!({}))))
}

fn issue(
    host: &Host,
    headers: &HeaderMap,
    checkout: &Arc<Checkout>,
    lifetime: u64,
    role: Role,
) -> Result<String> {
    let token = Uuid::new_v4().simple().to_string();
    let mut sessions = host.sessions.lock().map_err(|_| Error::Unavailable)?;
    let now = Instant::now();
    sessions.retain(|_, s| s.expires > now);
    if let Some(key) = host.key(headers) {
        sessions.remove(&key);
        #[cfg(feature = "debugger")]
        host.trials.end(key);
    }
    if sessions.len() >= 256 {
        return Err(Error::Unavailable.into());
    }
    sessions.insert(
        blake3::hash(token.as_bytes()),
        Session {
            role,
            polls: Arc::new(Semaphore::new(4)),
            home: checkout.clone(),
            selection: None,
            expired_document: None,
            link: github::Link::Unlinked,
            tangled: tangled::Link::default(),
            checkout: checkout.clone(),
            #[cfg(feature = "debugger")]
            preview: None,
            #[cfg(feature = "debugger")]
            preview_start: Default::default(),
            expires: now + Duration::from_secs(lifetime),
        },
    );
    Ok(format!(
        "{}={token}; HttpOnly; SameSite=Strict; Path=/api; Max-Age={lifetime}{}",
        host.cookie,
        host.cookie_flags()
    ))
}

async fn logout(State(host): State<App>, headers: HeaderMap) -> Result<impl IntoResponse> {
    if let Some(key) = host.key(&headers) {
        host.sessions
            .lock()
            .map_err(|_| Error::Unavailable)?
            .remove(&key);
        #[cfg(feature = "debugger")]
        host.trials.end(key);
    }
    Ok((
        [(
            header::SET_COOKIE,
            format!(
                "{}=; HttpOnly; SameSite=Strict; Path=/api; Max-Age=0{}",
                host.cookie,
                host.cookie_flags()
            ),
        )],
        Json(json!({})),
    ))
}

async fn blocking<T: Send + 'static>(
    f: impl FnOnce() -> std::result::Result<T, Error> + Send + 'static,
) -> Result<Json<T>> {
    let value = tokio::task::spawn_blocking(f)
        .await
        .map_err(|_| Error::Unavailable)??;
    Ok(Json(value))
}

fn opened(
    host: &Host,
    checkout: &Checkout,
    role: Role,
) -> std::result::Result<serde_json::Value, Error> {
    let _guard = github::actions::lock(checkout)?;
    opened_locked(host, checkout, role)
}

// Selection already holds the repository lock across ref validation and the read.
fn opened_locked(
    host: &Host,
    checkout: &Checkout,
    role: Role,
) -> std::result::Result<serde_json::Value, Error> {
    let document = checkout.store.read(&checkout.document)?;
    let git_ref = github::actions::reference(checkout)?;
    let mut data = json!({
        "document": document,
        "git_ref":git_ref,
        "target": "$document",
        "inputs_revision": compile::INPUTS,
        "channels": checkout.channels.is_some(),
        "engine_revision": compile::engine_revision()?,
        "history": checkout.git.is_some(),
        "events": true,
        "browse": checkout.remote.is_some() || checkout.pipelines.len() > 1 || !checkout.creatable.is_empty(),
        "role": role,
        "github": role == Role::Editor && host.github.is_some(),
        "clone":role == Role::Editor && github::enabled(host),
        "repository":checkout.remote.as_ref().map(|r|&r.repository.name),
        "place": views::mark(checkout),
    });
    if let Some(views) = views::opened(host, checkout) {
        data["views"] = views;
    }
    if role == Role::Editor && checkout.remote.is_none() {
        let editable = checkout.channels.as_ref().is_some_and(|all| all.editable);
        data["edit_channels"] = json!(editable);
    }
    if role == Role::Editor
        && checkout.remote.is_none()
        && let Some(provider) = &host.tangled
    {
        data["tangled_issuer"] = json!(provider.issuer);
        data["tangled_clone"] = json!(provider.pool.is_some());
    }
    if let Some(remote) = &checkout.remote
        && let Some(did) = remote.tangled_account()
    {
        data["provider"] = json!("tangled");
        data["account_did"] = json!(did);
        data["repository_did"] = json!(remote.repository.id);
        data["clone"] = json!(false);
        data["github"] = json!(false);
    }
    #[cfg(feature = "debugger")]
    if role == Role::Editor {
        data["tests"] = json!(true);
    }
    #[cfg(feature = "debugger")]
    if role == Role::Editor && host.preview_allowed(checkout) {
        let sources = host.locations.debug_inputs(checkout);
        if !sources.is_empty() {
            data["debug_inputs"] = json!(
                sources
                    .iter()
                    .map(|(id, path, b)| (id, path, &b.node))
                    .collect::<Vec<_>>()
            );
        }
    }
    let locations = host.locations.names(checkout.owner, role);
    if !locations.is_empty() && host.data_allowed(checkout) {
        data["data_locations"] = json!(locations);
    }
    if let Some(remote) = &checkout.remote
        && let Some(folder) = &remote.workspace_folder
    {
        data["workspace_folder"] = json!(folder);
    }
    Ok(data)
}

async fn open(State(host): State<App>, headers: HeaderMap) -> Result<impl IntoResponse> {
    // A second tab may arrive while the first samples HEAD. Wait only
    // before checking access and keep the same selection through the read.
    let checkout = host.checkout(&headers)?;
    let guard = github::actions::review_lock(&checkout).await?;
    let active = github::checkout::accessible(&host, &headers).await?;
    if !Arc::ptr_eq(&active, &checkout) {
        return Err(Error::StaleInputs.into());
    }
    let role = host.role(&headers)?;
    blocking(move || {
        let _guard = guard;
        let data = opened_locked(&host, &checkout, role)?;
        if !host
            .checkout(&headers)
            .is_ok_and(|current| Arc::ptr_eq(&current, &checkout))
        {
            return Err(Error::StaleInputs);
        }
        Ok(data)
    })
    .await
}

async fn save(
    State(host): State<App>,
    headers: HeaderMap,
    Json(request): Json<klinx_api::v1::Save>,
) -> Result<impl IntoResponse> {
    let checkout = host.checkout(&headers)?;
    let guard = github::actions::review_lock(&checkout).await?;
    let active = github::checkout::accessible(&host, &headers).await?;
    if !Arc::ptr_eq(&active, &checkout) || checkout.document != request.document {
        return Err(Error::Forbidden.into());
    }
    blocking(move || {
        let _guard = guard;
        if github::actions::reference(&checkout)? != request.git_ref {
            return Err(Error::StaleInputs);
        }
        if !host
            .checkout(&headers)
            .is_ok_and(|c| Arc::ptr_eq(&c, &checkout))
        {
            return Err(Error::Forbidden);
        }
        checkout.audit_target().run(audit::Operation::Save, || {
            checkout.store.save(&WriteRequest {
                document: request.document,
                text: request.text,
                expected: request.expected,
            })
        })
    })
    .await
}
/// A draft to compile, with the schema files it names. The client sends their
/// text, so that a draft of a schema can be tried before it is saved.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Build {
    identity: klinx_api::CompileIdentity,
    text: String,
    #[serde(default)]
    schemas: compile::Schemas,
    /// A draft of the file in which the channel changes this pipeline.
    #[serde(default)]
    channel_text: Option<String>,
}

impl Build {
    fn split(self) -> (CompileRequest, compile::Schemas) {
        let request = CompileRequest {
            identity: self.identity,
            text: self.text,
        };
        (request, self.schemas)
    }
}

async fn build(
    State(host): State<App>,
    headers: HeaderMap,
    axum::extract::RawQuery(query): axum::extract::RawQuery,
    Json(mut request): Json<Build>,
) -> Result<impl IntoResponse> {
    let channel_text = request.channel_text.take();
    let (request, schemas) = request.split();
    let checkout = host.checkout(&headers)?;
    if checkout.document != request.identity.document
        || (request.identity.channel.is_some() && checkout.channels.is_none())
    {
        return Err(Error::Forbidden.into());
    }
    let projection = match query.as_deref() {
        None | Some("") => compile::Projection::Default,
        Some("projection=raw") => compile::Projection::Raw,
        _ => return Err(Error::InvalidRequest.into()),
    };
    // Without a channel, only what the client sent is used.
    if request.identity.channel.is_some() {
        github::checkout::still(&host, &headers, &checkout).await?;
    }
    jobs::respond(
        host.clone(),
        headers,
        checkout.clone(),
        "compile",
        run_projection(
            host,
            request,
            schemas,
            projection,
            Some((checkout.clone(), channel_text)),
        ),
    )
    .await
}

/// A draft to compile for the channels that a search finds.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ChannelCheck {
    document: DocumentId,
    text: String,
    #[serde(default)]
    schemas: compile::Schemas,
    query: channels::Query,
}

async fn check_channels(
    State(host): State<App>,
    headers: HeaderMap,
    Json(request): Json<ChannelCheck>,
) -> Result<impl IntoResponse> {
    let checkout = host.checkout(&headers)?;
    if checkout.document != request.document || checkout.channels.is_none() {
        return Err(Error::Forbidden.into());
    }
    if !request.query.valid()
        || request.text.len() > compile::MAX_DRAFT
        || !compile::schemas_fit(&request.schemas)
    {
        return Err(Error::InvalidRequest.into());
    }
    let slot = |slots: &Arc<Semaphore>| {
        (slots.clone().try_acquire_owned()).map_err(|_| Failure(Error::Unavailable))
    };
    let held = (slot(&host.checks)?, slot(&host.compilers)?);
    github::checkout::still(&host, &headers, &checkout).await?;
    let active = checkout.clone();
    let work = blocking(move || {
        let _held = held;
        channels::check(
            &active,
            &request.query,
            &request.text,
            &request.schemas,
            &compile::channels::read,
            &compile::channels::check,
        )
    });
    jobs::respond(host.clone(), headers, checkout, "check", work).await
}

async fn run_projection(
    host: App,
    mut request: CompileRequest,
    schemas: compile::Schemas,
    projection: compile::Projection,
    // Where channels are, and a draft of the one asked for.
    checkout: Option<(Arc<Checkout>, Option<String>)>,
) -> Result<Json<impl serde::Serialize>> {
    let permit = host
        .compilers
        .clone()
        .try_acquire_owned()
        .map_err(|_| Error::Unavailable)?;
    blocking(move || {
        let _permit = permit;
        let channel = match request.identity.channel.clone() {
            None => None,
            Some(id) => {
                let (checkout, draft) = checkout.ok_or(Error::Forbidden)?;
                let mut chosen = channels::select(&checkout, &id, &compile::channels::read)?;
                if let Some(draft) = draft {
                    // The request names the files that the draft is based on,
                    // and the reply those that it was compiled with.
                    if request.identity.inputs_revision != chosen.revision() {
                        return Err(Error::StaleInputs);
                    }
                    chosen.redraft(draft).ok_or(Error::InvalidRequest)?;
                    request.identity.inputs_revision = chosen.revision();
                }
                Some(chosen)
            }
        };
        compile::project(request, schemas, projection, channel)
    })
    .await
}

#[cfg(test)]
mod tests;
