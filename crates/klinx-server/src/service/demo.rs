//! Loopback playground. The tab owns its drafts and checkpoints. This router
//! has no account, checkout, storage, provider or Git endpoints.
use super::*;
use axum::body::Body;
use futures_core::Stream;
use std::{
    collections::BTreeMap,
    future::poll_fn,
    pin::Pin,
    sync::{
        Mutex, MutexGuard, PoisonError,
        atomic::{AtomicU64, Ordering},
    },
};
use tokio::sync::Notify;

macro_rules! examples {
    ($($path:literal),+ $(,)?) => {
        &[
            $(($path, include_str!(concat!("../../../../examples/pipelines/", $path)))),+,
            #[cfg(feature = "debugger")]
            ("customer_nested.yaml", include_str!("../../../../examples/debugger/customer_nested.yaml")),
            #[cfg(feature = "debugger")]
            ("compositions/format_names.comp.yaml", include_str!("../../../../examples/debugger/compositions/format_names.comp.yaml")),
        ]
    };
}

const EXAMPLES: &[(&str, &str)] = examples![
    "order_fulfillment.yaml",
    "customer_etl.yaml",
    "invoice_daily_rollup.yaml",
    "audit_join.yaml",
    "long_field_support.yaml",
    "multi_source_session.yaml",
    "tumbling_clicks.yaml",
    "layout_benchmark_order_lifecycle.yaml",
    "customer_clean.yaml",
    "purchase_orders.yaml",
    "shipments.yaml",
    "consignments.yaml",
    "accounts.yaml",
    "payments.yaml",
    "till.yaml",
    "weekly_pay.yaml",
    "compositions/clean_names.comp.yaml",
    "compositions/validate_email.comp.yaml",
    "compositions/shipping_cost.comp.yaml",
    "compositions/order_classification.comp.yaml",
    "compositions/fiscal_date.comp.yaml",
];

/// Default test data for the bundled examples, by pipeline and source stage.
#[cfg(feature = "debugger")]
pub(super) fn data(path: &str, stage: &str) -> Option<(&'static str, &'static str)> {
    macro_rules! file {
        ($name:literal) => {
            (
                $name,
                include_str!(concat!("../../../../examples/pipelines/data/", $name)),
            )
        };
    }
    Some(match (path, stage) {
        ("order_fulfillment.yaml" | "layout_benchmark_order_lifecycle.yaml", "orders") => {
            file!("orders.csv")
        }
        ("order_fulfillment.yaml" | "layout_benchmark_order_lifecycle.yaml", "products") => {
            file!("products.csv")
        }
        ("layout_benchmark_order_lifecycle.yaml", "audit_events")
        | ("audit_join.yaml", "events") => {
            file!("audit_events.csv")
        }
        ("audit_join.yaml", "orders") => file!("audit_orders.csv"),
        ("customer_etl.yaml", "customers") => file!("customers.csv"),
        ("customer_clean.yaml" | "customer_nested.yaml", "people") => file!("people.csv"),
        ("invoice_daily_rollup.yaml", "invoices") => file!("invoices.csv"),
        ("long_field_support.yaml", "tickets") => file!("support_tickets.csv"),
        ("long_field_support.yaml", "agents") => file!("support_agents.csv"),
        ("multi_source_session.yaml", "src_web") => file!("session_logins.csv"),
        ("multi_source_session.yaml", "src_mobile") => file!("session_mobile.csv"),
        ("tumbling_clicks.yaml", "clicks") => file!("tumbling_clicks.csv"),
        ("purchase_orders.yaml", "purchase_orders") => file!("purchase_orders.xml"),
        ("shipments.yaml", "shipments") => file!("shipments.json"),
        ("consignments.yaml", "consignments") => file!("consignments.json"),
        ("accounts.yaml", "accounts") => file!("accounts.dat"),
        ("payments.yaml", "payments") => file!("payments.dat"),
        ("till.yaml", "till") => file!("till.csv"),
        ("weekly_pay.yaml", "time_entries") => file!("time_entries.csv"),
        ("weekly_pay.yaml", "expenses") => file!("expenses.csv"),
        _ => return None,
    })
}

pub(crate) fn router(origin: String) -> Router {
    let host = Host::new(origin);
    #[cfg(feature = "debugger")]
    let host = Host {
        trials: trial::Trials::demo(),
        ..host
    };
    let host = host.shared();
    let routes = Router::new()
        .route("/demo/compile", post(project))
        .route("/demo/composition", post(composition));
    #[cfg(feature = "debugger")]
    let routes = routes.route("/demo/preview", post(preview));
    let routes = routes
        .layer(middleware::from_fn_with_state(Door::new(ARRIVING), whole))
        .layer(DefaultBodyLimit::max(DRAFT));
    // Whoever opens the demo sends nothing to keep.
    let routes = routes.route("/demo/examples", post(examples));
    // Tests bring data files, and have limits of their own.
    #[cfg(feature = "debugger")]
    let routes = trial::demo_routes(routes);
    let routes = routes
        .layer(middleware::from_fn_with_state(host.clone(), guard))
        .with_state(host);
    Router::new().nest(klinx_api::v1::PREFIX, routes)
}

/// How large a draft with its schemas and shared steps can be.
const DRAFT: usize = 2 * 1024 * 1024;
/// How many drafts can be arriving at once. A flood of large ones would
/// otherwise take the memory that tests of others need.
const ARRIVING: usize = 64;

/// The requests that are still arriving, oldest first.
struct Door {
    most: usize,
    arriving: Mutex<BTreeMap<u64, Arc<Notify>>>,
    /// Numbers are never given twice, so one that leaves late takes only itself
    /// off the list.
    next: AtomicU64,
}

/// A request that is still arriving. It is off the list however it ends.
struct Arriving<'a>(&'a Door, u64);

impl Drop for Arriving<'_> {
    fn drop(&mut self) {
        self.0.list().remove(&self.1);
    }
}

impl Door {
    fn new(most: usize) -> Arc<Self> {
        Arc::new(Self {
            most,
            arriving: Mutex::default(),
            next: AtomicU64::new(0),
        })
    }

    fn list(&self) -> MutexGuard<'_, BTreeMap<u64, Arc<Notify>>> {
        self.arriving.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Let a request in. If that is one too many, the one that has been arriving
    /// longest has to leave, so nobody keeps others out by stalling.
    fn enter(&self) -> (Arriving<'_>, Arc<Notify>) {
        let id = self.next.fetch_add(1, Ordering::Relaxed);
        let leave = Arc::new(Notify::new());
        let mut list = self.list();
        if list.len() >= self.most
            && let Some((_, oldest)) = list.pop_first()
        {
            oldest.notify_one();
        }
        list.insert(id, leave.clone());
        (Arriving(self, id), leave)
    }
}

/// The whole text of a request. Its parts are copied, because each can hold on
/// to a buffer much larger than itself.
async fn read(body: Body) -> Option<Vec<u8>> {
    let mut parts = body.into_data_stream();
    let mut text = Vec::new();
    while let Some(part) = poll_fn(|cx| Pin::new(&mut parts).poll_next(cx)).await {
        let part = part.ok()?;
        if text.len() + part.len() > DRAFT {
            return None;
        }
        text.extend_from_slice(&part);
    }
    Some(text)
}

/// Read a request before anything else is done with it.
async fn whole(State(door): State<Arc<Door>>, request: Request, next: Next) -> Response {
    let (head, body) = request.into_parts();
    let text = {
        let (_arriving, leave) = door.enter();
        tokio::select! {
            text = tokio::time::timeout(Duration::from_secs(30), read(body)) => text.ok(),
            () = leave.notified() => None,
        }
    };
    match text {
        Some(Some(text)) => next.run(Request::from_parts(head, text.into())).await,
        Some(None) => Failure(Error::InvalidRequest).into_response(),
        None => Failure(Error::Unavailable).into_response(),
    }
}

async fn examples() -> Result<impl IntoResponse> {
    let engine = compile::engine_revision()?;
    Ok(Json(
        EXAMPLES
            .iter()
            .copied()
            .map(|(path, text)| {
                #[cfg(feature = "debugger")]
                let preview = path == compile::preview::PATH;
                #[cfg(not(feature = "debugger"))]
                let preview = false;
                let nested = cfg!(feature = "debugger") && path == "customer_nested.yaml";
                json!({
                    "order_preview": preview,
                    "nested_preview": nested,
                    "document": {
                        "id": { "workspace": "demo", "path": path },
                        "text": text,
                        "hash": blake3::hash(text.as_bytes()).to_hex().to_string(),
                    },
                    "target": "$document",
                    "inputs_revision": compile::INPUTS,
                    "engine_revision": engine,
                    "role": "editor",
                    "tests": cfg!(feature = "debugger"),
                })
            })
            .collect::<Vec<_>>(),
    ))
}

#[cfg(feature = "debugger")]
async fn preview(
    State(host): State<App>,
    Json(request): Json<compile::preview::Request>,
) -> Result<Json<serde_json::Value>> {
    let permit = host
        .compilers
        .clone()
        .try_acquire_owned()
        .map_err(|_| Error::Unavailable)?;
    blocking(move || {
        let _permit = permit;
        compile::preview::launch(request)
    })
    .await
}

async fn project(
    State(host): State<App>,
    axum::extract::RawQuery(query): axum::extract::RawQuery,
    Json(request): Json<Build>,
) -> Result<impl IntoResponse> {
    let (request, schemas) = request.split();
    let id = &request.identity;
    if id.document.workspace.0 != "demo"
        || !EXAMPLES
            .iter()
            .any(|(path, _)| *path == id.document.path.as_str())
        || id.channel.is_some()
        || id.target != "$document"
        || id.draft_revision.len() > 128
    {
        return Err(Error::InvalidRequest.into());
    }
    let projection = match query.as_deref() {
        None | Some("") => compile::Projection::Default,
        Some("projection=raw") => compile::Projection::Raw,
        _ => return Err(Error::InvalidRequest.into()),
    };
    run_projection(host, request, schemas, projection, None).await
}

// Only bind draft bytes provided by this tab. No persistent version exists
// to authorize, and there is no fallback to a server checkout.
async fn composition(
    State(host): State<App>,
    Json(request): Json<compile::bindings::Request>,
) -> Result<Json<serde_json::Value>> {
    request.validate()?;
    if request.git_ref.is_some()
        || request.root.document.workspace.0 != "demo"
        || !(request.root.document.path.as_str() == "customer_clean.yaml"
            || cfg!(feature = "debugger")
                && request.root.document.path.as_str() == "customer_nested.yaml")
        || request.drafts().skip(1).any(|draft| {
            !EXAMPLES.iter().any(|(path, _)| {
                path.ends_with(".comp.yaml") && *path == draft.document.path.as_str()
            })
        })
    {
        return Err(Error::InvalidRequest.into());
    }
    let permit = host
        .compilers
        .clone()
        .try_acquire_owned()
        .map_err(|_| Error::Unavailable)?;
    blocking(move || {
        let _permit = permit;
        compile::bindings::run(&request)
    })
    .await
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::task::{Context, Poll};
    use tower::ServiceExt;

    /// Sends a part and then nothing more.
    struct Slow(Option<Vec<u8>>);
    impl Stream for Slow {
        type Item = std::result::Result<Vec<u8>, std::convert::Infallible>;
        fn poll_next(mut self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<Option<Self::Item>> {
            match self.0.take() {
                Some(part) => Poll::Ready(Some(Ok(part))),
                None => Poll::Pending,
            }
        }
    }

    /// Requests that stall do not keep others out, and only so many are kept.
    #[tokio::test]
    async fn a_stalled_request_makes_room_for_others() {
        let door = Door::new(2);
        let routes = Router::new()
            .route("/", post(|text: String| async { text }))
            .layer(middleware::from_fn_with_state(door.clone(), whole));
        let ask = |body: Body| {
            let request = Request::post("/").body(body).unwrap();
            tokio::spawn(routes.clone().oneshot(request))
        };
        let mut slow = vec![];
        for n in 1..=2 {
            slow.push(ask(Body::from_stream(Slow(Some(b"1234".to_vec())))));
            while door.list().len() < n {
                tokio::task::yield_now().await;
            }
        }
        let small = ask("ok".into()).await.unwrap().unwrap();
        let text = axum::body::to_bytes(small.into_body(), 9).await.unwrap();
        assert_eq!(text, "ok");
        // The first to come is the first to go, and the other can stay.
        let left = slow.remove(0).await.unwrap().unwrap().status();
        assert_eq!(left, StatusCode::SERVICE_UNAVAILABLE);
        assert!(!slow[0].is_finished());
        assert_eq!(door.list().len(), 1);
        slow[0].abort();
        assert!(slow.remove(0).await.unwrap_err().is_cancelled());
        assert!(door.list().is_empty());
        let large = ask(vec![b' '; DRAFT + 1].into()).await.unwrap().unwrap();
        assert_eq!(large.status(), StatusCode::BAD_REQUEST);
    }
}
