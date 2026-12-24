//! Linux host for browser clients. The local sign-in mechanism is
//! explicitly enabled by the operator and never listens on a public interface.
use crate::{compile, service, storage};

use std::io::Write;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::{fs, io};

use klinx_api::{DocumentId, WorkspaceId, WorkspacePath};
use service::{Checkout, Host};
use storage::Storage;
use uuid::Uuid;

pub(crate) fn run() -> ExitCode {
    if std::env::args_os().nth(1).as_deref() == Some(std::ffi::OsStr::new("--klinx-compile-stdin"))
    {
        return compile::worker();
    }
    #[cfg(feature = "debugger")]
    if std::env::args_os().nth(1).as_deref() == Some(std::ffi::OsStr::new("--klinx-trial-stdin")) {
        return compile::trial_worker();
    }
    match serve() {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("Klinx server: {error}");
            ExitCode::FAILURE
        }
    }
}

#[tokio::main]
async fn serve() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<_> = std::env::args().skip(1).collect();
    const USAGE: &str = "expected --demo WEB_DIST or --local or --local-history WEB_DIST PIPELINE_PATH CHECKOUT [CHECKOUT ...] \
                         or --oidc WEB_DIST CONFIG_JSON or --visitor WEB_DIST CONFIG_JSON";
    let visitor = args.first().is_some_and(|mode| mode == "--visitor");
    let (assets, path, port, roots, oidc) = match args.as_slice() {
        [mode, assets] if mode == "--demo" => {
            let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0)).await?;
            let origin = format!("http://{}", listener.local_addr()?);
            let frontend = web(Path::new(assets), "demo")?;
            let router = service::demo::router(origin.clone()).merge(frontend);
            let stopped = stopped()?;
            eprintln!("Open {origin}/");
            // Lets a running test finish, which removes its files.
            axum::serve(listener, router)
                .with_graceful_shutdown(stopped)
                .await?;
            return Ok(());
        }
        [mode, assets, config] if mode == "--oidc" || visitor => {
            let config: service::oidc::Config = serde_json::from_slice(&fs::read(config)?)
                .map_err(|_| "invalid OIDC configuration")?;
            config.validate()?;
            if visitor {
                config.validate_visitor()?;
            }
            let roots = config
                .accounts
                .iter()
                .map(|a| fs::canonicalize(&a.root))
                .collect::<io::Result<Vec<_>>>()?;
            (
                assets,
                config.path.clone(),
                config.port,
                roots,
                Some(config),
            )
        }
        [mode, assets, path, first, others @ ..]
            if mode == "--local" || mode == "--local-history" =>
        {
            let roots = std::iter::once(first)
                .chain(others)
                .map(fs::canonicalize)
                .collect::<io::Result<Vec<_>>>()?;
            (assets, path.clone(), 0, roots, None)
        }
        _ => return Err(USAGE.into()),
    };
    let assets = Path::new(assets).canonicalize()?;
    let path = WorkspacePath::try_from(path)?;
    // Each account owns a distinct private checkout. Reject overlap even if
    // an operator accidentally passes an alias or nested directory.
    if roots.iter().enumerate().any(|(i, r)| {
        assets.starts_with(r)
            || r.starts_with(&assets)
            || roots
                .iter()
                .enumerate()
                .any(|(j, s)| i != j && r.starts_with(s))
    }) {
        return Err("checkouts and web assets must be separate directories".into());
    }
    let mut identities = std::collections::HashSet::new();
    for directory in roots.iter().chain([&assets]) {
        let meta = fs::metadata(directory)?;
        if !identities.insert((meta.dev(), meta.ino())) {
            return Err("directories must not alias each other".into());
        }
    }
    let listener = tokio::net::TcpListener::bind(("127.0.0.1", port)).await?;
    let address = listener.local_addr()?.to_string();
    let origin = oidc
        .as_ref()
        .and_then(|c| c.public_origin.clone())
        .unwrap_or_else(|| format!("http://{address}"));
    let mut host = Host::new(origin.clone());
    let mut credentials = Vec::new();
    for (index, root) in roots.iter().enumerate() {
        let workspace = WorkspaceId(Uuid::new_v4().to_string());
        let store = Storage::open(root, workspace.clone())?;
        let document = DocumentId {
            workspace,
            path: path.clone(),
        };
        store.read(&document)?;
        // History is a separate grant. A checkout may contain older versions
        // that an operator does not intend to expose to the current editor.
        let history = oidc.as_ref().map_or_else(
            || args[0] == "--local-history",
            |config| config.accounts[index].history,
        );
        let git = history
            .then(|| klinx_git::GitCliOps::private_checkout(root))
            .transpose()?;
        let mut pipelines = vec![path.clone()];
        if index == 0 && args[0] == "--local" {
            let catalog = WorkspacePath::try_from("catalog.yaml")?;
            if catalog != path {
                pipelines.push(catalog);
            }
        }
        if let Some(config) = &oidc {
            for extra in &config.accounts[index].pipelines {
                store.read(&DocumentId {
                    workspace: document.workspace.clone(),
                    path: extra.clone(),
                })?;
                pipelines.push(extra.clone());
            }
        }
        let creatable = oidc
            .as_ref()
            .map(|config| config.accounts[index].create_pipelines.clone())
            .unwrap_or_default();
        for assigned in &creatable {
            let id = DocumentId {
                workspace: document.workspace.clone(),
                path: assigned.clone(),
            };
            if !store.vacant(&id)? {
                store.read(&id)?;
            }
        }
        let checkout = Checkout {
            templates: oidc
                .as_ref()
                .map(|config| config.accounts[index].templates.clone().into())
                .unwrap_or_default(),
            creatable: creatable.into(),
            pipelines: pipelines.into(),
            owner: oidc.as_ref().map(|c| c.accounts[index].owner(&c.issuer)),
            remote: None,
            store,
            document,
            git: git.map(std::sync::Arc::new),
        };
        if index == 0 && args[0] == "--local" {
            host.channel_grant = Some((checkout.pipelines.clone(), checkout.document.path.clone()));
        }
        if let Some(path) = oidc
            .as_ref()
            .and_then(|config| config.accounts[index].test_channel_pipeline.as_ref())
        {
            if host.channel_grant.is_some() || !checkout.pipelines.contains(path) {
                return Err("invalid fixture channel grant".into());
            }
            host.channel_grant = Some((checkout.pipelines.clone(), path.clone()));
        }
        if let Some(config) = &oidc {
            // This host accepts exactly one issuer. Its subject namespace
            // is never shared with development login tokens.
            host.register(&config.accounts[index].subject, checkout);
            continue;
        }
        let token = Uuid::new_v4().simple().to_string();
        host.register(&token, checkout);
        let secret = Credential::create(&token)?;
        eprintln!(
            "Checkout {} local token file {}",
            index + 1,
            secret.0.display()
        );
        credentials.push(secret);
    }
    let frontend = web(&assets, if oidc.is_some() { "oidc" } else { "local" })?;
    if let Some(mut config) = oidc {
        let mut protected = roots.clone();
        protected.extend(host.provision_data(
            &config,
            &roots,
            &assets,
            &fs::canonicalize(&args[2])?,
        )?);
        #[cfg(feature = "debugger")]
        if visitor {
            host.enable_visitor_samples(config.accounts[0].owner(&config.issuer));
        }
        let github = config.github.take();
        let tangled = config.tangled.take();
        let local_issuer = config.issuer.starts_with("http://127.0.0.1:");
        let provider = service::oidc::Provider::discover(config, &origin)
            .await
            .ok_or("invalid or unreachable OIDC provider")?;
        let github_protected = protected.len();
        if tangled.is_some() {
            protected.push(fs::canonicalize(&args[2])?);
            if let Some(gh) = &github {
                for path in [&gh.client_secret_file, &gh.checkout_root]
                    .into_iter()
                    .flatten()
                {
                    protected.push(path.canonicalize()?);
                }
            }
        }
        if let Some(settings) = github {
            host.github = Some(
                service::github::Provider::new(
                    settings,
                    local_issuer || visitor,
                    provider.http.clone(),
                    &origin,
                    &protected[..github_protected],
                    &assets,
                )
                .ok_or("invalid GitHub OAuth configuration")?,
            );
        }
        if let Some(settings) = tangled {
            host.tangled = Some(
                service::tangled::Provider::new(
                    settings,
                    local_issuer,
                    provider.http.clone(),
                    &origin,
                    &protected,
                    &assets,
                )
                .ok_or("invalid Tangled provider configuration")?,
            );
        }
        host = host.with_provider(provider);
    }
    let stopped = stopped()?;
    let (router, shutdown) = host.into_server();
    let router = router.merge(frontend);
    eprintln!("Open {origin}/");
    axum::serve(listener, router)
        .with_graceful_shutdown(async move {
            stopped.await;
            shutdown();
        })
        .await?;
    drop(credentials);
    Ok(())
}

/// Waits until the server is asked to stop.
fn stopped() -> io::Result<impl Future<Output = ()>> {
    use tokio::signal::unix::{SignalKind, signal};
    let mut interrupt = signal(SignalKind::interrupt())?;
    let mut terminate = signal(SignalKind::terminate())?;
    Ok(async move {
        tokio::select! {
            _ = interrupt.recv() => {},
            _ = terminate.recv() => {},
        }
    })
}

struct Credential(PathBuf);
impl Credential {
    fn create(token: &str) -> io::Result<Self> {
        let path = std::env::temp_dir().join(format!("klinx-{}.token", Uuid::new_v4()));
        let mut file = fs::OpenOptions::new()
            .create_new(true)
            .write(true)
            .mode(0o600)
            .open(&path)?;
        let secret = Self(path);
        writeln!(file, "{token}")?;
        Ok(secret)
    }
}
impl Drop for Credential {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}

// Snapshot the trusted Vite output at startup. No request path is ever
// interpreted as a filesystem path.
fn web(root: &Path, auth: &str) -> io::Result<axum::Router> {
    use axum::{body::Bytes, http::header, routing::get};
    let named =
        |path: &Path, e: io::Error| io::Error::new(e.kind(), format!("{}: {e}", path.display()));
    let (index, assets) = (root.join("index.html"), root.join("assets"));
    let html = fs::read_to_string(&index)
        .map_err(|e| named(&index, e))?
        .replace("<html ", "<html data-workspace=\"true\" ")
        .replace("Klinx · Order fulfillment", "Klinx · Workspace");
    if !html.contains("<html data-workspace=\"true\" ") {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "expected the Klinx workspace entry",
        ));
    }
    let html = if auth != "local" {
        html.replacen(
            "data-workspace=\"true\"",
            &format!(r#"data-workspace="true" data-auth="{auth}""#),
            1,
        )
    } else {
        html
    };
    let headers = [
        (header::CACHE_CONTROL, "no-store"),
        (
            header::CONTENT_SECURITY_POLICY,
            "default-src 'self'; script-src 'self' 'wasm-unsafe-eval'; style-src 'self' 'unsafe-inline'; img-src 'self' data:; frame-ancestors 'none'; base-uri 'none'; form-action 'self'",
        ),
    ];
    let mut app = axum::Router::new().route(
        "/",
        get(move || async move { (headers, axum::response::Html(html)) }),
    );
    for entry in fs::read_dir(&assets).map_err(|e| named(&assets, e))? {
        let entry = entry?;
        if !entry.file_type()?.is_file() {
            continue;
        }
        let path = entry.path();
        let mime = match path.extension().and_then(|ext| ext.to_str()) {
            Some("woff2") => "font/woff2",
            Some("css") => "text/css",
            Some("js") => "text/javascript",
            Some("wasm") => "application/wasm",
            _ => continue,
        };
        let name = entry.file_name();
        let bytes = Bytes::from(fs::read(path)?);
        app = app.route(
            &format!("/assets/{}", name.to_string_lossy()),
            get(move || async move { ([(header::CONTENT_TYPE, mime)], bytes) }),
        );
    }
    Ok(app)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn never_serve_a_sample_when_the_entry_marker_is_missing() {
        let root = std::env::temp_dir().join(format!("klinx-web-test-{}", Uuid::new_v4()));
        fs::create_dir(&root).unwrap();
        fs::create_dir(root.join("assets")).unwrap();
        fs::write(root.join("index.html"), "<html><body>sample</body></html>").unwrap();
        assert_eq!(
            web(&root, "local").unwrap_err().kind(),
            io::ErrorKind::InvalidData
        );
        fs::remove_dir_all(root).unwrap();
    }
}
