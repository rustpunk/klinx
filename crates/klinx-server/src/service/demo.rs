//! Loopback playground. The tab owns its drafts and checkpoints. This router
//! has no account, checkout, storage, provider or Git endpoints.
use super::*;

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
        ("invoice_daily_rollup.yaml", "invoices") => file!("invoices.csv"),
        ("long_field_support.yaml", "tickets") => file!("support_tickets.csv"),
        ("long_field_support.yaml", "agents") => file!("support_agents.csv"),
        ("multi_source_session.yaml", "src_web") => file!("session_logins.csv"),
        ("multi_source_session.yaml", "src_mobile") => file!("session_mobile.csv"),
        ("tumbling_clicks.yaml", "clicks") => file!("tumbling_clicks.csv"),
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
    let routes = Router::new();
    #[cfg(feature = "debugger")]
    let routes = trial::demo_routes(routes.route("/demo/preview", post(preview)));
    let routes = routes
        .route("/demo/examples", post(examples))
        .route("/demo/compile", post(project))
        .route("/demo/composition", post(composition))
        .layer(DefaultBodyLimit::max(2 * 1024 * 1024))
        .layer(middleware::from_fn_with_state(host.clone(), guard))
        .with_state(host);
    Router::new().nest(klinx_api::v1::PREFIX, routes)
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
