//! GitHub authorization belongs to the active Klinx session. Connecting a Git
//! identity cannot create a session or change its assigned workspace.
pub(super) mod actions;
pub(super) mod checkout;
mod client;
use super::*;
use axum::{extract::RawQuery, response::Redirect, routing::get};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use client::Credential;
pub(crate) use client::{Config, Provider};
use serde_json::Value;
use sha2::{Digest, Sha256};

pub(super) enum Link {
    Unlinked,
    Pending {
        state: String,
        binding: blake3::Hash,
        verifier: String,
        expires: Instant,
    },
    Exchanging {
        state: String,
        expires: Instant,
    },
    Linked(Arc<Credential>),
    Failed,
}

impl Link {
    fn expire(&mut self, now: Instant) {
        let expires = match self {
            Self::Pending { expires, .. } | Self::Exchanging { expires, .. } => *expires,
            Self::Linked(credential) => credential.expires,
            _ => return,
        };
        if expires <= now {
            *self = Self::Failed;
        }
    }
    fn id(&self) -> Option<String> {
        match self {
            Self::Pending { state, .. } | Self::Exchanging { state, .. } => Some(attempt_id(state)),
            Self::Linked(c) => Some(c.id.clone()),
            _ => None,
        }
    }
    fn status(&self) -> Value {
        match self {
            Self::Unlinked => json!({"state":"unlinked"}),
            Self::Pending { .. } | Self::Exchanging { .. } => {
                json!({"state":"pending","link_id":self.id()})
            }
            Self::Linked(credential) => {
                json!({"state":"linked","login":credential.login,"link_id":credential.id})
            }
            Self::Failed => json!({"state":"failed"}),
        }
    }
}

// Tab-local operations must refer to the particular authorization shown.
// Do not expose the OAuth state through session status.
fn attempt_id(state: &str) -> String {
    blake3::hash(state.as_bytes()).to_hex()[..32].to_owned()
}

pub(super) fn enabled(host: &Host) -> bool {
    host.github.as_ref().is_some_and(|p| p.pool.is_some())
}

pub(super) fn protected(routes: Router<App>) -> Router<App> {
    routes
        .route("/github/checkout", post(checkout::select))
        .route("/github/home", post(checkout::home))
        .route("/github/start", post(start))
        .route("/github/status", post(status))
        .route("/github/disconnect", post(disconnect))
        .route("/github/repos", post(repos))
}

pub(super) fn callbacks(routes: Router<App>) -> Router<App> {
    routes
        .route("/api/github/callback", get(callback))
        .route(
            "/github/complete",
            get(|| async { finished("GitHub linked. Close this tab and return to Klinx.") }),
        )
        .route(
            "/github/failed",
            get(|| async { finished("GitHub link failed. Return to Klinx to retry.") }),
        )
}

fn finished(message: &'static str) -> impl IntoResponse {
    (
        [
            (header::CACHE_CONTROL, "no-store"),
            (header::REFERRER_POLICY, "no-referrer"),
            (
                header::CONTENT_SECURITY_POLICY,
                "default-src 'none'; frame-ancestors 'none'",
            ),
        ],
        message,
    )
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Context {
    document: DocumentId,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Disconnect {
    document: DocumentId,
    link_id: Option<String>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Page {
    link_id: Option<String>,
    document: DocumentId,
    page: u32,
}

fn with_link<T>(
    host: &Host,
    key: blake3::Hash,
    document: &DocumentId,
    f: impl FnOnce(&mut Link) -> Result<T>,
) -> Result<T> {
    let mut sessions = host.sessions.lock().map_err(|_| Error::Unavailable)?;
    let now = Instant::now();
    let active = sessions
        .get_mut(&key)
        .filter(|s| s.expires > now)
        .ok_or(Error::Unauthenticated)?;
    if document != &active.checkout.document {
        return Err(Error::Forbidden.into());
    }
    if active.checkout.remote.is_some() {
        return Err(Error::Forbidden.into());
    }
    active.link.expire(now);
    f(&mut active.link)
}

async fn status(
    State(host): State<App>,
    headers: HeaderMap,
    Json(ctx): Json<Context>,
) -> Result<Json<Value>> {
    let key = host.key(&headers).ok_or(Error::Unauthenticated)?;
    with_link(&host, key, &ctx.document, |link| Ok(Json(link.status())))
}

async fn disconnect(
    State(host): State<App>,
    headers: HeaderMap,
    Json(ctx): Json<Disconnect>,
) -> Result<Json<Value>> {
    let key = host.key(&headers).ok_or(Error::Unauthenticated)?;
    with_link(&host, key, &ctx.document, |link| {
        if link.id() != ctx.link_id {
            return Err(Error::StaleInputs.into());
        }
        *link = Link::Unlinked;
        Ok(Json(link.status()))
    })
}

async fn start(
    State(host): State<App>,
    headers: HeaderMap,
    Json(ctx): Json<Context>,
) -> Result<impl IntoResponse> {
    let key = host.key(&headers).ok_or(Error::Unauthenticated)?;
    let provider = host.github.as_ref().ok_or(Error::Unavailable)?;
    let (state, binding, verifier) = (oidc::random(), oidc::random(), oidc::random());
    let link_id = attempt_id(&state);
    let challenge = URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()));
    let url = provider.authorize(&state, &challenge)?;
    with_link(&host, key, &ctx.document, |link| {
        if matches!(link, Link::Linked(_)) {
            return Err(Error::StaleInputs.into());
        }
        *link = Link::Pending {
            state,
            binding: blake3::hash(binding.as_bytes()),
            verifier,
            expires: Instant::now() + Duration::from_secs(300),
        };
        Ok(())
    })?;
    Ok((
        [(
            header::SET_COOKIE,
            format!(
                "{}_github={binding}; Path=/api/github/callback; Max-Age=300; HttpOnly; SameSite=Lax{}",
                host.cookie,
                host.cookie_flags()
            ),
        )],
        Json(json!({"url":url,"link_id":link_id})),
    ))
}

// The provider's cross-site redirect omits the Strict session cookie. Match
// both the browser binding and OAuth state in the bounded session table.
fn consume(host: &Host, binding: blake3::Hash, state: &str) -> Option<(blake3::Hash, String)> {
    let now = Instant::now();
    let mut sessions = host.sessions.lock().ok()?;
    let (key,session)=sessions.iter_mut().find(|(_,session)|{
        session.role == Role::Editor && session.expires>now && matches!(&session.link,Link::Pending{state:id,binding:digest,expires,..} if id==state && *digest==binding && *expires>now)
    })?;
    let Link::Pending {
        state,
        verifier,
        expires,
        ..
    } = std::mem::replace(&mut session.link, Link::Failed)
    else {
        return None;
    };
    session.link = Link::Exchanging { state, expires };
    Some((*key, verifier))
}

async fn complete(host: &Host, headers: &HeaderMap, query: &str) -> Option<bool> {
    if query.len() > 8192 || !host.matches_host(headers) {
        return None;
    }
    let provider = host.github.as_ref()?;
    let binding = Host::cookie_key(headers, &format!("{}_github", host.cookie))?;
    let mut url = reqwest::Url::parse("http://127.0.0.1/").ok()?;
    url.set_query(Some(query));
    let mut params = HashMap::new();
    for (name, value) in url.query_pairs() {
        if params.insert(name, value).is_some() {
            return None;
        }
    }
    let state = params.get("state")?;
    let (key, verifier) = consume(host, binding, state)?;
    let credential = match params.get("code") {
        Some(code) if !code.is_empty() && !params.contains_key("error") => {
            provider.exchange(&key, code, &verifier).await
        }
        _ => None,
    };
    // Logout, cancellation, or a later link attempt wins over a late reply.
    let mut sessions = host.sessions.lock().ok()?;
    let now = Instant::now();
    let session = sessions.get_mut(&key).filter(|s| s.expires > now)?;
    session.link.expire(now);
    if !matches!(&session.link,Link::Exchanging{state:id,..} if id==state) {
        return None;
    }
    session.link = credential.map_or(Link::Failed, |value| Link::Linked(Arc::new(value)));
    Some(matches!(session.link, Link::Linked(_)))
}

async fn callback(
    State(host): State<App>,
    headers: HeaderMap,
    RawQuery(query): RawQuery,
) -> Response {
    let linked = complete(&host, &headers, query.as_deref().unwrap_or_default()).await;
    let mut response = Redirect::to(if linked == Some(true) {
        "/github/complete"
    } else {
        "/github/failed"
    })
    .into_response();
    let out = response.headers_mut();
    out.insert(header::CACHE_CONTROL, "no-store".parse().unwrap());
    out.insert(header::REFERRER_POLICY, "no-referrer".parse().unwrap());
    if linked.is_some() {
        out.append(
            header::SET_COOKIE,
            format!(
                "{}_github=; Path=/api/github/callback; Max-Age=0; HttpOnly; SameSite=Lax{}",
                host.cookie,
                host.cookie_flags()
            )
            .parse()
            .unwrap(),
        );
    }
    response
}

async fn repos(
    State(host): State<App>,
    headers: HeaderMap,
    Json(ctx): Json<Page>,
) -> Result<Json<Value>> {
    let key = host.key(&headers).ok_or(Error::Unauthenticated)?;
    let provider = host.github.as_ref().ok_or(Error::Unavailable)?;
    if !(1..=100).contains(&ctx.page) {
        return Err(Error::InvalidRequest.into());
    }
    let credential = with_link(&host, key, &ctx.document, |link| match link {
        Link::Linked(c) if ctx.link_id.as_ref() == Some(&c.id) => Ok(c.clone()),
        Link::Linked(_) => Err(Error::StaleInputs.into()),
        _ => Err(Error::Forbidden.into()),
    })?;
    let response = provider.repositories(&key, &credential, ctx.page).await;
    with_link(&host, key, &ctx.document, |link| {
        if !matches!(link,Link::Linked(active) if Arc::ptr_eq(active,&credential)) {
            return Err(Error::Forbidden.into());
        }
        if matches!(response, Err(Failure(Error::Unauthenticated))) {
            *link = Link::Failed;
            return Err(Error::Forbidden.into());
        }
        let (repositories, more) = response?;
        Ok(Json(
            json!({"repositories":repositories,"more":more,"link_id":credential.id}),
        ))
    })
}
