//! A Tangled link belongs to a live OIDC editor session. State alone cannot
//! complete a link. The browser must also return the attempt's binding cookie.
mod catalog;
use super::{
    authorization::{Attempt, Credential},
    *,
};
use axum::{extract::RawQuery, response::Redirect, routing::get};
pub(in crate::service) use catalog::linked as linked_checkout;

#[derive(Default)]
pub(in crate::service) struct Link {
    active: Option<Active>,
    failed: bool,
}

struct Active {
    id: String,
    expires: Instant,
    phase: Phase,
}

enum Phase {
    Preparing,
    Pending {
        binding: blake3::Hash,
        attempt: Box<Attempt>,
        document: DocumentId,
    },
    Exchanging,
    Linked(Arc<Credential>),
}

impl Link {
    pub(in crate::service) fn current(&mut self, credential: &Arc<Credential>) -> bool {
        self.expire(Instant::now());
        matches!(&self.active, Some(Active {phase:Phase::Linked(c),..}) if Arc::ptr_eq(c,credential))
    }

    fn expire(&mut self, now: Instant) {
        if self.active.as_ref().is_some_and(|a| a.expires <= now) {
            self.fail();
        }
    }

    fn fail(&mut self) {
        self.active = None;
        self.failed = true;
    }

    fn status(&self) -> Json<Value> {
        Json(match &self.active {
            Some(Active {
                id,
                phase: Phase::Linked(c),
                ..
            }) => json!({"state":"linked","link_id":id,"account_did":c.did}),
            Some(active) => json!({"state":"pending","link_id":active.id}),
            None if self.failed => json!({"state":"failed"}),
            None => json!({"state":"unlinked"}),
        })
    }
}

pub(in crate::service) fn protected(routes: Router<App>) -> Router<App> {
    routes.merge(
        Router::new()
            .route("/tangled/checkout", post(github::checkout::select_tangled))
            .route("/tangled/home", post(github::checkout::home))
            .route("/tangled/start", post(start))
            .route("/tangled/status", post(status))
            .route("/tangled/repositories", post(catalog::repositories))
            .route("/tangled/selection", post(catalog::selection))
            .route("/tangled/disconnect", post(disconnect))
            .layer(DefaultBodyLimit::max(16384)),
    )
}

pub(in crate::service) fn callbacks(routes: Router<App>) -> Router<App> {
    routes
        .route("/api/tangled/callback", get(callback))
        .route(
            "/tangled/complete",
            get(|| async { finished("Tangled linked. Return to Klinx.") }),
        )
        .route(
            "/tangled/failed",
            get(|| async { finished("Tangled link failed. Return to Klinx to retry.") }),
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
struct Start {
    document: DocumentId,
    account_did: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Context {
    document: DocumentId,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Disconnect {
    document: DocumentId,
    link_id: String,
}

fn with_link<T>(
    host: &Host,
    key: blake3::Hash,
    document: &DocumentId,
    f: impl FnOnce(&mut Link) -> Result<T>,
) -> Result<T> {
    let mut sessions = host.sessions.lock().map_err(|_| Error::Unavailable)?;
    let now = Instant::now();
    let session = sessions
        .get_mut(&key)
        .filter(|s| s.expires > now)
        .ok_or(Error::Unauthenticated)?;
    if session.role != Role::Editor
        || session.checkout.document != *document
        || session.checkout.remote.is_some()
    {
        return Err(Error::Forbidden.into());
    }
    session.tangled.expire(now);
    f(&mut session.tangled)
}

async fn status(
    State(host): State<App>,
    headers: HeaderMap,
    Json(ctx): Json<Context>,
) -> Result<Json<Value>> {
    let key = host.key(&headers).ok_or(Error::Unauthenticated)?;
    with_link(&host, key, &ctx.document, |link| Ok(link.status()))
}

async fn disconnect(
    State(host): State<App>,
    headers: HeaderMap,
    Json(ctx): Json<Disconnect>,
) -> Result<Json<Value>> {
    let key = host.key(&headers).ok_or(Error::Unauthenticated)?;
    with_link(&host, key, &ctx.document, |link| {
        if link.active.as_ref().is_none_or(|a| a.id != ctx.link_id) {
            return Err(Error::StaleInputs.into());
        }
        *link = Link::default();
        Ok(link.status())
    })
}

async fn start(
    State(host): State<App>,
    headers: HeaderMap,
    Json(ctx): Json<Start>,
) -> Result<impl IntoResponse> {
    if !valid_did(&ctx.account_did) {
        return Err(Error::InvalidRequest.into());
    }
    let key = host.key(&headers).ok_or(Error::Unauthenticated)?;
    let provider = host.tangled.as_ref().ok_or(Error::Unavailable)?;
    let _permit = provider
        .slots
        .try_acquire()
        .map_err(|_| Error::Unavailable)?;
    let id = Uuid::new_v4().simple().to_string();
    with_link(&host, key, &ctx.document, |link| {
        if link.active.is_some() {
            return Err(Error::StaleInputs.into());
        }
        link.active = Some(Active {
            id: id.clone(),
            expires: Instant::now() + Duration::from_secs(90),
            phase: Phase::Preparing,
        });
        Ok(())
    })?;
    let prepared = provider.begin(&host.origin, ctx.account_did).await;
    let binding = oidc::random();
    let url = with_link(&host, key, &ctx.document, |link| {
        let active = link
            .active
            .as_mut()
            .filter(|a| a.id == id && matches!(a.phase, Phase::Preparing))
            .ok_or(Error::StaleInputs)?;
        let Some((attempt, url)) = prepared else {
            link.fail();
            return Err(Error::Unavailable.into());
        };
        active.expires = attempt.expires;
        active.phase = Phase::Pending {
            binding: blake3::hash(binding.as_bytes()),
            attempt: Box::new(attempt),
            document: ctx.document.clone(),
        };
        Ok(url)
    })?;
    Ok((
        [(
            header::SET_COOKIE,
            format!(
                "{}_tangled={binding}; Path=/api/tangled/callback; Max-Age=300; HttpOnly; SameSite=Lax{}",
                host.cookie,
                host.cookie_flags()
            ),
        )],
        Json(json!({"url":url,"link_id":id})),
    ))
}

// Cross-site redirects omit the Strict OIDC cookie. Consume a single
// matching attempt before making any network request, then recheck the
// session and attempt after the exchange so a late reply cannot relink.
fn consume(
    host: &Host,
    binding: blake3::Hash,
    state: &str,
) -> Option<(blake3::Hash, String, DocumentId, Attempt)> {
    let mut sessions = host.sessions.lock().ok()?;
    let now = Instant::now();
    for (key, session) in sessions.iter_mut() {
        session.tangled.expire(now);
        let Some(active) = &mut session.tangled.active else {
            continue;
        };
        if session.role != Role::Editor
            || session.expires <= now
            || !matches!(&active.phase,Phase::Pending{binding:b,attempt,..} if *b==binding && attempt.state==state)
        {
            continue;
        }
        let Phase::Pending {
            attempt, document, ..
        } = std::mem::replace(&mut active.phase, Phase::Exchanging)
        else {
            return None;
        };
        if session.checkout.document != document || session.checkout.remote.is_some() {
            session.tangled.fail();
            return None;
        }
        return Some((*key, active.id.clone(), document, *attempt));
    }
    None
}

async fn complete(host: &Host, headers: &HeaderMap, query: &str) -> Option<bool> {
    if !host.matches_host(headers) || query.len() > 8192 {
        return None;
    }
    let provider = host.tangled.as_ref()?;
    let binding = Host::cookie_key(headers, &format!("{}_tangled", host.cookie))?;
    let mut url = Url::parse(&host.origin).ok()?;
    url.set_query(Some(query));
    let mut params = HashMap::new();
    for (k, v) in url.query_pairs() {
        if params.insert(k, v).is_some() {
            return None;
        }
    }
    let (key, id, document, attempt) = consume(host, binding, params.get("state")?)?;
    let credential = match (params.get("code"), provider.slots.try_acquire()) {
        (Some(code), Ok(_permit))
            if !code.is_empty()
                && !params.contains_key("error")
                && params
                    .get("iss")
                    .is_some_and(|issuer| issuer == &provider.issuer) =>
        {
            provider.exchange(&host.origin, &key, attempt, code).await
        }
        _ => None,
    };
    with_link(host, key, &document, |link| {
        let active = link
            .active
            .as_mut()
            .filter(|a| a.id == id && matches!(a.phase, Phase::Exchanging))
            .ok_or(Error::StaleInputs)?;
        let Some(c) = credential.filter(|c| c.expires > Instant::now()) else {
            link.fail();
            return Ok(false);
        };
        active.expires = c.expires;
        active.phase = Phase::Linked(Arc::new(c));
        Ok(true)
    })
    .ok()
}

async fn callback(
    State(host): State<App>,
    headers: HeaderMap,
    RawQuery(query): RawQuery,
) -> Response {
    let linked = complete(&host, &headers, query.as_deref().unwrap_or_default()).await;
    let mut res = Redirect::to(if linked == Some(true) {
        "/tangled/complete"
    } else {
        "/tangled/failed"
    })
    .into_response();
    let out = res.headers_mut();
    out.insert(header::CACHE_CONTROL, "no-store".parse().unwrap());
    out.insert(header::REFERRER_POLICY, "no-referrer".parse().unwrap());
    if linked.is_some() {
        out.append(
            header::SET_COOKIE,
            format!(
                "{}_tangled=; Path=/api/tangled/callback; Max-Age=0; HttpOnly; SameSite=Lax{}",
                host.cookie,
                host.cookie_flags()
            )
            .parse()
            .unwrap(),
        );
    }
    res
}
