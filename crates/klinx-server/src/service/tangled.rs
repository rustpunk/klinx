//! Tangled account linking is independent of OIDC and GitHub sessions.
//! Public discovery alone never grants checkout access.
mod access;
mod authorization;
pub(super) use authorization::{Credential, Operation};
pub(super) use link::linked_checkout;
use std::path::{Path, PathBuf};
mod link;
mod proof;
pub(super) use link::{Link, callbacks, protected};
mod discovery;
mod identity;
mod manifest;

use super::*;
use crate::crypto::Sealer;
use reqwest::{Client, Url};
use serde_json::Value;

pub(super) const CLIENT_PATH: &str = "/api/tangled/client-metadata.json";
const SCOPE: &str =
    "atproto rpc:org.tangled.git.uploadPack?aud=* rpc:org.tangled.git.receivePack?aud=*";

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Config {
    pds_origin: String,
    issuer_origin: String,
    test_origin: Option<String>,
    pub(crate) checkout_root: Option<PathBuf>,
}

pub(crate) struct Provider {
    pub(super) pool: Option<github::checkout::Pool>,
    client: Client,
    pds: String,
    pub(super) issuer: String,
    directory: String,
    bobbin: String,
    slots: Semaphore,
    key: Sealer,
}

fn valid_did(value: &str) -> bool {
    value.strip_prefix("did:plc:").is_some_and(|id| {
        id.len() == 24
            && id
                .bytes()
                .all(|b| b.is_ascii_lowercase() || matches!(b, b'2'..=b'7'))
    })
}

fn https(raw: &str) -> bool {
    Url::parse(raw).is_ok_and(|url| {
        url.scheme() == "https"
            && url.domain().is_some()
            && url.port() != Some(0)
            && url.origin().ascii_serialization() == raw
    })
}

fn fixture(raw: &str) -> bool {
    raw.strip_prefix("http://127.0.0.1:")
        .and_then(|p| p.parse::<u16>().ok())
        .is_some_and(|p| p > 0 && raw == format!("http://127.0.0.1:{p}"))
}

impl Provider {
    pub(super) fn permit(&self) -> Result<tokio::sync::SemaphorePermit<'_>> {
        self.slots
            .try_acquire()
            .map_err(|_| Error::Unavailable.into())
    }
    pub(crate) fn new(
        config: Config,
        local_issuer: bool,
        client: Client,
        origin: &str,
        protected: &[PathBuf],
        assets: &Path,
    ) -> Option<Self> {
        let Config {
            pds_origin: pds,
            issuer_origin: issuer,
            test_origin,
            checkout_root,
        } = config;
        let pool = match checkout_root {
            Some(path) => Some(github::checkout::Pool::open(
                &path, protected, assets, None,
            )?),
            None => None,
        };
        let (directory, bobbin) = if let Some(local) = test_origin {
            if !local_issuer || !fixture(&local) || pds != local || issuer != local {
                return None;
            }
            (local.clone(), local)
        } else {
            // AT Protocol client IDs forbid an explicit port. The PDS and
            // authorization server may still have non-default ports.
            if !https(origin)
                || Url::parse(origin).ok()?.port().is_some()
                || !https(&pds)
                || !https(&issuer)
            {
                return None;
            }
            (
                "https://plc.directory".into(),
                "https://api.tangled.org".into(),
            )
        };
        let key = Sealer::new()?;
        Some(Self {
            pool,
            key,
            client,
            pds,
            issuer,
            directory,
            bobbin,
            slots: Semaphore::new(4),
        })
    }

    async fn document(&self, did: &str) -> Option<Vec<u8>> {
        let response = self
            .client
            .get(format!("{}/{did}", self.directory))
            .send()
            .await
            .ok()?;
        oidc::read_bytes(response, 64 * 1024).await
    }

    async fn repository(&self, did: &str) -> Option<Value> {
        let document = self.document(did).await?;
        let response = self
            .client
            .get(format!(
                "{}/xrpc/org.tangled.repo.getRepoByRepoDid",
                self.bobbin
            ))
            .query(&[("repoDid", did)])
            .send()
            .await
            .ok()?;
        manifest::verify(
            did,
            &oidc::read_bytes(response, 128 * 1024).await?,
            &document,
        )
    }
}

pub(super) async fn metadata(
    State(host): State<App>,
    headers: HeaderMap,
) -> Result<impl IntoResponse> {
    if !host.matches_host(&headers) {
        return Err(Error::Forbidden.into());
    }
    let origin = &host.origin;
    Ok((
        [(header::CACHE_CONTROL, "no-store")],
        Json(json!({
            "client_id":format!("{origin}{CLIENT_PATH}"),
            "client_uri":format!("{origin}/"),
            "client_name":"Klinx",
            "application_type":"web",
            "scope":SCOPE,
            "grant_types":["authorization_code"],
            "response_types":["code"],
            "redirect_uris":[format!("{origin}/api/tangled/callback")],
            "token_endpoint_auth_method":"none",
            "dpop_bound_access_tokens":true
        })),
    ))
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub(super) enum Lookup {
    AccountDid(String),
    RepositoryDid(String),
}

pub(super) async fn inspect(
    State(host): State<App>,
    headers: HeaderMap,
    Json(request): Json<Lookup>,
) -> Result<Json<Value>> {
    let provider = host.tangled.as_ref().ok_or(Error::Unavailable)?;
    let did = match &request {
        Lookup::AccountDid(did) | Lookup::RepositoryDid(did) => did,
    };
    if !valid_did(did) {
        return Err(Error::InvalidRequest.into());
    }
    let _permit = provider
        .slots
        .try_acquire()
        .map_err(|_| Error::Unavailable)?;
    let preview = match request {
        Lookup::AccountDid(_) => provider
            .discover(did)
            .await
            .map(|_| json!({"account_did":did})),
        Lookup::RepositoryDid(_) => provider.repository(did).await,
    };
    if host.role(&headers)? != Role::Editor {
        return Err(Error::Forbidden.into());
    }
    Ok(Json(preview.ok_or(Error::NotFound)?))
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{body::Body, http::Request};
    use tower::ServiceExt;

    fn config() -> Config {
        Config {
            pds_origin: "https://pds.example".into(),
            issuer_origin: "https://auth.example".into(),
            test_origin: None,
            checkout_root: None,
        }
    }

    #[test]
    fn only_operator_selected_origins_and_isolated_fixtures() {
        let check = |config, local, origin| {
            Provider::new(
                config,
                local,
                {
                    crate::crypto::ready().unwrap();
                    Client::new()
                },
                origin,
                &[],
                Path::new("dist"),
            )
            .is_some()
        };
        let origin = "https://klinx.example";
        assert!(check(config(), false, origin));
        assert!(!check(config(), false, "https://klinx.example:8443"));
        assert!(check(
            Config {
                pds_origin: "https://pds.example:8443".into(),
                ..config()
            },
            false,
            origin
        ));
        for invalid in [
            "http://127.0.0.1:99",
            "http://auth.example",
            "https://auth.example/",
            "https://auth.example#test",
            "https://user@auth.example",
            "https://auth.example:443",
        ] {
            assert!(!check(
                Config {
                    pds_origin: invalid.into(),
                    ..config()
                },
                false,
                origin
            ));
            assert!(!check(
                Config {
                    issuer_origin: invalid.into(),
                    ..config()
                },
                false,
                origin
            ));
            assert!(!check(config(), false, invalid));
        }
        let fake = "http://127.0.0.1:9001";
        let fixture = || Config {
            pds_origin: fake.into(),
            issuer_origin: fake.into(),
            test_origin: Some(fake.into()),
            checkout_root: None,
        };
        assert!(check(fixture(), true, fake));
        assert!(!check(fixture(), false, fake));
        assert!(!check(
            Config {
                test_origin: Some(fake.into()),
                checkout_root: None,
                ..config()
            },
            true,
            fake
        ));
    }

    #[tokio::test]
    async fn public_metadata_requires_opt_in_and_matching_host() {
        let origin = "https://klinx.example";
        let get = |authority| {
            Request::get(CLIENT_PATH)
                .header(header::HOST, authority)
                .body(Body::empty())
                .unwrap()
        };
        let mut host = Host::new(origin.into());
        let disabled = Host::new(origin.into()).router();
        assert_eq!(
            disabled
                .oneshot(get("klinx.example"))
                .await
                .unwrap()
                .status(),
            404
        );
        host.tangled = Provider::new(
            config(),
            false,
            {
                crate::crypto::ready().unwrap();
                Client::new()
            },
            origin,
            &[],
            Path::new("dist"),
        );
        let router = host.router();
        assert_eq!(
            router
                .clone()
                .oneshot(get("wrong.example"))
                .await
                .unwrap()
                .status(),
            403
        );
        let response = router.oneshot(get("klinx.example")).await.unwrap();
        assert_eq!(response.status(), 200);
        assert_eq!(response.headers()[header::CONTENT_TYPE], "application/json");
        let bytes = axum::body::to_bytes(response.into_body(), 4096)
            .await
            .unwrap();
        let metadata: Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(metadata["client_id"], format!("{origin}{CLIENT_PATH}"));
        assert_eq!(
            metadata["redirect_uris"],
            json!(["https://klinx.example/api/tangled/callback"])
        );
        assert_eq!(metadata["dpop_bound_access_tokens"], true);
        assert_eq!(metadata["token_endpoint_auth_method"], "none");
    }
}
