//! Public directory results are hints. Selection resolves the current repository
//! again and obtains a fresh read grant without passing it to the browser.
use super::*;
use authorization::Operation;
use serde::de::IgnoredAny;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Browse {
    document: DocumentId,
    link_id: String,
    cursor: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Select {
    document: DocumentId,
    link_id: String,
    repository_did: String,
}

#[derive(Deserialize)]
struct Page {
    items: Vec<Item>,
    cursor: Option<String>,
}
#[derive(Deserialize)]
struct Item {
    uri: String,
    #[serde(rename = "value")]
    _value: IgnoredAny,
}

fn valid_cursor(value: &str) -> bool {
    (1..=512).contains(&value.len()) && value.bytes().all(|b| b.is_ascii_graphic())
}

fn repository_id(uri: &str) -> Option<&str> {
    uri.strip_prefix("at://")?
        .strip_suffix("/org.tangled.repo.manifest/self")
        .filter(|did| valid_did(did))
}

pub(in crate::service) fn linked(
    host: &Host,
    key: blake3::Hash,
    document: &DocumentId,
    id: &str,
) -> Result<Arc<Credential>> {
    with_link(host, key, document, |link| match &link.active {
        Some(Active {
            id: active,
            phase: Phase::Linked(credential),
            ..
        }) if active == id => Ok(credential.clone()),
        _ => Err(Error::StaleInputs.into()),
    })
}

impl Provider {
    async fn owned(&self, owner: &str, did: &str) -> Option<Value> {
        self.repository(did)
            .await
            .filter(|repo| repo["owner_did"] == owner)
    }

    async fn page(&self, owner: &str, cursor: Option<&str>) -> Option<Value> {
        self.discover(owner).await?;
        let mut request = self
            .client
            .get(format!("{}/xrpc/org.tangled.repo.listRepos", self.bobbin))
            .query(&[("subject", owner), ("limit", "5")]);
        if let Some(c) = cursor {
            request = request.query(&[("cursor", c)]);
        }
        let page: Page = oidc::decode(request.send().await.ok()?, 512 * 1024).await?;
        if page.items.len() > 5
            || page
                .cursor
                .as_deref()
                .is_some_and(|c| !valid_cursor(c) || Some(c) == cursor)
        {
            return None;
        }
        let mut items = Vec::new();
        let mut seen = std::collections::HashSet::new();
        for Item { uri, .. } in page.items {
            let Some(did) = repository_id(&uri) else {
                continue;
            };
            if seen.insert(did.to_string())
                && let Some(repo) = self.owned(owner, did).await
            {
                items.push(repo);
            }
        }
        let mut out = json!({"items":items});
        if let Some(c) = page.cursor {
            out["cursor"] = json!(c);
        }
        Some(out)
    }
}

pub(super) async fn repositories(
    State(host): State<App>,
    headers: HeaderMap,
    Json(ctx): Json<Browse>,
) -> Result<Json<Value>> {
    if ctx.cursor.as_deref().is_some_and(|c| !valid_cursor(c)) {
        return Err(Error::InvalidRequest.into());
    }
    let key = host.key(&headers).ok_or(Error::Unauthenticated)?;
    let credential = linked(&host, key, &ctx.document, &ctx.link_id)?;
    let provider = host.tangled.as_ref().ok_or(Error::Unavailable)?;
    let _slot = provider
        .slots
        .try_acquire()
        .map_err(|_| Error::Unavailable)?;
    let page = tokio::time::timeout(
        Duration::from_secs(15),
        provider.page(&credential.did, ctx.cursor.as_deref()),
    )
    .await
    .ok()
    .flatten();
    linked(&host, key, &ctx.document, &ctx.link_id)?;
    Ok(Json(page.ok_or(Error::Unavailable)?))
}

pub(super) async fn selection(
    State(host): State<App>,
    headers: HeaderMap,
    Json(ctx): Json<Select>,
) -> Result<Json<Value>> {
    let did = &ctx.repository_did;
    if !valid_did(did) {
        return Err(Error::InvalidRequest.into());
    }
    let key = host.key(&headers).ok_or(Error::Unauthenticated)?;
    let credential = linked(&host, key, &ctx.document, &ctx.link_id)?;
    let provider = host.tangled.as_ref().ok_or(Error::Unavailable)?;
    let _slot = provider
        .slots
        .try_acquire()
        .map_err(|_| Error::Unavailable)?;
    let repo = tokio::time::timeout(Duration::from_secs(15), async {
        provider.discover(&credential.did).await?;
        let repo = provider.owned(&credential.did, did).await?;
        linked(&host, key, &ctx.document, &ctx.link_id).ok()?;
        provider
            .service_auth(&key, &credential, did, Operation::UploadPack)
            .await?;
        Some(repo)
    })
    .await
    .ok()
    .flatten();
    linked(&host, key, &ctx.document, &ctx.link_id)?;
    Ok(Json(repo.ok_or(Error::Forbidden)?))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_repository_manifest_uris_and_bounded_cursors() {
        let did = "did:plc:abcdefghijklmnopqrstuvwx";
        let uri = format!("at://{did}/org.tangled.repo.manifest/self");
        assert_eq!(repository_id(&uri), Some(did));
        for bad in [
            uri.replace("self", "other"),
            uri.replace(did, "example.org"),
            format!("{uri}#x"),
            uri.replace("at://", "https://"),
        ] {
            assert!(repository_id(&bad).is_none());
        }
        assert!(valid_cursor("AA+b/="));
        for bad in ["", "a\nb", &"x".repeat(513)] {
            assert!(!valid_cursor(bad));
        }
    }
}
