//! Reauthorize the complete snapshot set before and after compilation.
use super::*;
use compile::bindings::Request as DraftSet;
use klinx_api::{ContentHash, v1::Reference};
use serde_json::Value;
use std::collections::HashSet;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Version {
    document: DocumentId,
    saved_hash: ContentHash,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Versions {
    sources: Vec<Version>,
    git_ref: Option<Reference>,
}

// Check the saved baselines of an open trace without submitting draft text
// again or launching a compiler. Return no file contents or replacement hashes.
pub(super) async fn validate_versions(
    State(host): State<App>,
    headers: HeaderMap,
    Json(request): Json<Versions>,
) -> Result<Json<Value>> {
    let checkout = host.checkout(&headers)?;
    if !(2..=9).contains(&request.sources.len()) {
        return Err(Error::InvalidRequest.into());
    }
    let mut paths = HashSet::new();
    if request.sources[0].document != checkout.document {
        return Err(Error::Forbidden.into());
    }
    for source in &request.sources {
        if source.document.workspace != checkout.document.workspace {
            return Err(Error::Forbidden.into());
        }
        if source.document.path.as_str().len() > 4096 || !paths.insert(&source.document.path) {
            return Err(Error::InvalidRequest.into());
        }
    }
    let permits = events::reserve(&host, &headers)?;
    let active = github::checkout::accessible(&host, &headers).await?;
    if !Arc::ptr_eq(&checkout, &active) {
        return Err(Error::StaleInputs.into());
    }
    let app = host.clone();
    let response = blocking(move || {
        let _permits = permits;
        let changed = first_change(
            &app,
            &active,
            &request.git_ref,
            request.sources.iter().map(|s| (&s.document, &s.saved_hash)),
        )?;
        Ok(json!({"changed":changed}))
    })
    .await?;
    if !Arc::ptr_eq(&checkout, &host.checkout(&headers)?) {
        return Err(Error::StaleInputs.into());
    }
    Ok(response)
}

fn current(host: &Host, checkout: &Checkout, request: &DraftSet) -> std::result::Result<(), Error> {
    if first_change(
        host,
        checkout,
        &request.git_ref,
        request.drafts().map(|d| (&d.document, &d.saved_hash)),
    )?
    .is_some()
    {
        return Err(Error::StaleInputs);
    }
    Ok(())
}

fn first_change<'a>(
    host: &Host,
    checkout: &Checkout,
    git_ref: &Option<Reference>,
    sources: impl Iterator<Item = (&'a DocumentId, &'a ContentHash)> + Clone,
) -> std::result::Result<Option<usize>, Error> {
    let _guard = github::actions::lock(checkout)?;
    if &github::actions::reference(checkout)? != git_ref {
        return Err(Error::StaleInputs);
    }
    let catalog = pipelines::catalog(host, checkout)?;
    for (document, _) in sources.clone() {
        let path = &document.path;
        if !(catalog.contains(path)
            || checkout.remote.is_none() && checkout.creatable.contains(path))
        {
            return Err(Error::Forbidden);
        }
    }
    for (index, (document, saved_hash)) in sources.enumerate() {
        if &checkout.store.read(document)?.hash != saved_hash {
            return Ok(Some(index));
        }
    }
    Ok(None)
}

pub(super) async fn check(
    State(host): State<App>,
    headers: HeaderMap,
    Json(request): Json<DraftSet>,
) -> Result<Json<Value>> {
    let checkout = host.checkout(&headers)?;
    if checkout.document != request.root.document {
        return Err(Error::Forbidden.into());
    }
    request.validate()?;
    let permit = host
        .compilers
        .clone()
        .try_acquire_owned()
        .map_err(|_| Error::Unavailable)?;
    if !Arc::ptr_eq(
        &checkout,
        &github::checkout::accessible(&host, &headers).await?,
    ) {
        return Err(Error::StaleInputs.into());
    }
    let app = host.clone();
    let active = checkout.clone();
    let value = blocking(move || {
        current(&app, &active, &request)?;
        let _permit = permit;
        let result = compile::bindings::run(&request)?;
        current(&app, &active, &request)?;
        Ok(result)
    })
    .await?;
    if !Arc::ptr_eq(&checkout, &host.checkout(&headers)?) {
        return Err(Error::StaleInputs.into());
    }
    Ok(value)
}
