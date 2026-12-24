//! Read only the provisioned document's recent history on the checked-out
//! branch. A client-supplied object ID alone conveys no read authority.
use super::*;
use klinx_api::v1::{Attribution, Compare, History};
use klinx_git::GitOps;
use std::path::Path;

#[derive(serde::Serialize)]
struct Pair<T> {
    base: T,
    draft: Option<T>,
}

async fn authorized(
    host: &Host,
    headers: &HeaderMap,
    document: &DocumentId,
) -> Result<(Arc<Checkout>, Option<std::fs::File>)> {
    let checkout = host.checkout(headers)?;
    if checkout.git.is_none() || &checkout.document != document {
        return Err(Error::Forbidden.into());
    }
    let guard = github::actions::review_lock(&checkout).await?;
    let active = github::checkout::accessible(host, headers).await?;
    if !Arc::ptr_eq(&checkout, &active) {
        return Err(Error::StaleInputs.into());
    }
    Ok((checkout, guard))
}

// Git reads can outlive a session, a provider grant or the active document.
// Keep the checkout locked through the final check and in cancelled workers.
async fn reviewed<T: Send + 'static>(
    host: App,
    headers: HeaderMap,
    document: &DocumentId,
    read: impl FnOnce(&Host, &HeaderMap, &Checkout) -> std::result::Result<T, Error> + Send + 'static,
) -> Result<T> {
    let (checkout, guard) = authorized(&host, &headers, document).await?;
    let permit = host
        .compilers
        .clone()
        .try_acquire_owned()
        .map_err(|_| Error::Unavailable)?;
    let guard = Arc::new(guard);
    let worker = (
        host.clone(),
        headers.clone(),
        checkout.clone(),
        guard.clone(),
    );
    let result = tokio::task::spawn_blocking(move || {
        let (host, headers, checkout, _guard) = worker;
        let _permit = permit;
        read(&host, &headers, &checkout)
    })
    .await
    .map_err(|_| Error::Unavailable)??;
    let current = github::checkout::accessible(&host, &headers).await?;
    if !Arc::ptr_eq(&current, &checkout) {
        return Err(Error::StaleInputs.into());
    }
    Ok(result)
}

const MAX_REVISIONS: usize = 64;

fn revisions(checkout: &Checkout) -> std::result::Result<Vec<String>, Error> {
    let git = checkout.git.as_ref().ok_or(Error::Forbidden)?;
    git.yaml_history(Path::new(checkout.document.path.as_str()), MAX_REVISIONS)
        .map_err(|_| Error::Unavailable)
}

fn entries(checkout: &Checkout) -> std::result::Result<Vec<klinx_git::YamlRevision>, Error> {
    let git = checkout.git.as_ref().ok_or(Error::Forbidden)?;
    // Only linked repositories have a refreshed repository-wide grant.
    let entries = git
        .yaml_revisions(
            Path::new(checkout.document.path.as_str()),
            MAX_REVISIONS,
            checkout.remote.is_some(),
        )
        .map_err(|_| Error::Unavailable)?;
    Ok(entries)
}

fn listing(entries: &[klinx_git::YamlRevision]) -> serde_json::Value {
    let revisions: Vec<_> = entries.iter().map(|r| &r.oid).collect();
    let details: Vec<_> = entries
        .iter()
        .map(|r| {
            json!({
                "oid": r.oid,
                "committed_at": r.committed_at,
                "subject": r.subject,
            })
        })
        .collect();
    json!({"revisions":revisions,"details":details})
}

/// Return only indexes into the same path-scoped history the user may browse.
pub(super) async fn attribution(
    State(host): State<App>,
    headers: HeaderMap,
    Json(request): Json<Attribution>,
) -> Result<impl IntoResponse> {
    reviewed(
        host,
        headers,
        &request.document.clone(),
        move |host, headers, checkout| {
            let current = || {
                if !host
                    .checkout(headers)
                    .is_ok_and(|c| std::ptr::eq(c.as_ref(), checkout))
                {
                    return Err(Error::Forbidden);
                }
                let saved = checkout.store.read(&request.document)?;
                if saved.hash != request.hash
                    || github::actions::reference(checkout)? != request.git_ref
                {
                    return Err(Error::StaleInputs);
                }
                Ok(saved)
            };
            let saved = current()?;
            let attribution = checkout
                .git
                .as_ref()
                .ok_or(Error::Forbidden)?
                .yaml_attribution(
                    Path::new(request.document.path.as_str()),
                    &saved.text,
                    MAX_REVISIONS,
                    checkout.remote.is_some(),
                )
                .map_err(|_| Error::Unavailable)?;
            current()?;
            let mut result = listing(&attribution.revisions);
            result["document"] = json!(request.document);
            result["hash"] = json!(request.hash);
            result["git_ref"] = json!(request.git_ref);
            result["lines"] = json!(attribution.lines);
            Ok(result)
        },
    )
    .await
    .map(Json)
}

pub(super) async fn list(
    State(host): State<App>,
    headers: HeaderMap,
    Json(request): Json<History>,
) -> Result<impl IntoResponse> {
    reviewed(host, headers, &request.document, |_, _, checkout| {
        Ok(listing(&entries(checkout)?))
    })
    .await
    .map(Json)
}

pub(super) async fn compare(
    State(host): State<App>,
    headers: HeaderMap,
    Json(request): Json<Compare>,
) -> Result<impl IntoResponse> {
    let bytes = reviewed(host, headers, &request.document, move |_, _, checkout| {
        if Some(&request.base) == request.draft.as_ref() {
            return Err(Error::InvalidRequest);
        }
        let allowed = revisions(checkout)?;
        if !allowed.contains(&request.base)
            || request
                .draft
                .as_ref()
                .is_some_and(|oid| !allowed.contains(oid))
        {
            return Err(Error::StaleInputs);
        }
        let git = checkout.git.as_ref().ok_or(Error::Forbidden)?;
        let snapshot = |oid| crate::comparison::snapshot(git.as_ref(), &checkout.document, oid);
        let base = snapshot(request.base)?;
        let draft = request.draft.map(snapshot).transpose()?;
        let bytes = serde_json::to_vec(&Pair { base, draft }).map_err(|_| Error::Unavailable)?;
        if bytes.len() > 8 * 1024 * 1024 {
            return Err(Error::InvalidRequest);
        }
        Ok(bytes)
    })
    .await?;
    Ok(([(header::CONTENT_TYPE, "application/json")], bytes))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Version {
    document: DocumentId,
    revision: String,
}

/// The text of one listed version, for comparing with or returning to it.
pub(super) async fn version(
    State(host): State<App>,
    headers: HeaderMap,
    Json(request): Json<Version>,
) -> Result<impl IntoResponse> {
    reviewed(host, headers, &request.document, move |_, _, checkout| {
        if !revisions(checkout)?.contains(&request.revision) {
            return Err(Error::StaleInputs);
        }
        let git = checkout.git.as_ref().ok_or(Error::Forbidden)?;
        let path = Path::new(checkout.document.path.as_str());
        let text = git
            .yaml_at_commit(&request.revision, path, 1024 * 1024)
            .map_err(|_| Error::InvalidRequest)?;
        Ok(json!({"revision": request.revision, "text": text}))
    })
    .await
    .map(Json)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct CompositionHistory {
    document: DocumentId,
    git_ref: Option<klinx_api::v1::Reference>,
    contracts: Vec<klinx_api::WorkspacePath>,
    target: klinx_api::WorkspacePath,
    pair: Option<[String; 2]>,
    #[serde(default)]
    resolve_imports: bool,
}

// Follow the selected definition's history, even when the caller hasn't
// changed. Every file is independently authorized before reading either tree.
pub(super) async fn composition(
    State(host): State<App>,
    headers: HeaderMap,
    Json(request): Json<CompositionHistory>,
) -> Result<impl IntoResponse> {
    let bytes = reviewed(
        host,
        headers,
        &request.document.clone(),
        move |host, _, checkout| {
            let paths = &request.contracts;
            pipelines::validate_contract_paths(&request.document, paths)?;
            if !paths.contains(&request.target) {
                return Err(Error::InvalidRequest);
            }
            let authorize = || {
                if github::actions::reference(checkout)? != request.git_ref {
                    return Err(Error::StaleInputs);
                }
                let mut catalog = pipelines::catalog(host, checkout)?.to_vec();
                // A file created at an assigned destination is selectable, so
                // its history is part of the same operator grant.
                if checkout.remote.is_none() {
                    catalog.extend(checkout.creatable.iter().cloned());
                }
                if !catalog.contains(&request.document.path)
                    || paths.iter().any(|path| !catalog.contains(path))
                {
                    return Err(Error::Forbidden);
                }
                Ok(catalog)
            };
            let catalog = authorize()?;
            let git = checkout.git.as_ref().ok_or(Error::Forbidden)?;
            let entries = git
                .yaml_revisions(
                    Path::new(request.target.as_str()),
                    MAX_REVISIONS,
                    checkout.remote.is_some(),
                )
                .map_err(|_| Error::Unavailable)?;
            let mut required = std::collections::HashSet::new();
            let value = if let Some([base, draft]) = &request.pair {
                if base == draft
                    || [base, draft]
                        .iter()
                        .any(|oid| !entries.iter().any(|r| &r.oid == *oid))
                {
                    return Err(Error::StaleInputs);
                }
                let mut snapshot = |oid: &str| {
                    let inputs = compile::bindings::Request::historical(
                        &request.document,
                        paths,
                        oid,
                        git.as_ref(),
                        request.resolve_imports.then_some(
                            |resolved: &[klinx_api::WorkspacePath]| {
                                pipelines::validate_contract_paths(&request.document, resolved)?;
                                if resolved.iter().any(|p| !catalog.contains(p)) {
                                    return Err(Error::Forbidden);
                                }
                                Ok(())
                            },
                        ),
                    )?;
                    if !inputs.drafts().any(|d| d.document.path == request.target) {
                        return Err(Error::InvalidRequest);
                    }
                    required.extend(inputs.drafts().map(|d| d.document.path.clone()));
                    // The isolated compiler must confirm the exact closed import
                    // set before returning any historical source to this account.
                    let result = compile::bindings::historical(&inputs)?;
                    Ok::<_, Error>(json!({"inputs":inputs,"result":result}))
                };
                json!({"base":snapshot(base)?,"draft":snapshot(draft)?})
            } else {
                listing(&entries)
            };
            let current = authorize()?;
            if required.iter().any(|path| !current.contains(path)) {
                return Err(Error::Forbidden);
            }
            let bytes = serde_json::to_vec(&value).map_err(|_| Error::Unavailable)?;
            if bytes.len() > 8 * 1024 * 1024 {
                return Err(Error::InvalidRequest);
            }
            Ok(bytes)
        },
    )
    .await?;
    Ok(([(header::CONTENT_TYPE, "application/json")], bytes))
}
