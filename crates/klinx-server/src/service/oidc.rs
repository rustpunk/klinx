//! OpenID Connect authorization code flow for a single configured issuer.
//! Browser login and token login never share a routing table.
mod verify;

use super::*;
use axum::{extract::RawQuery, response::Redirect};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use reqwest::{Client, RequestBuilder, Url};
use serde::de::DeserializeOwned;
use sha2::{Digest, Sha256};
use std::{borrow::Cow, collections::HashSet, path::PathBuf};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Config {
    #[serde(default)]
    group_roles: roles::GroupRoles,
    pub(crate) github: Option<github::Config>,
    pub(crate) tangled: Option<tangled::Config>,
    pub(crate) issuer: String,
    client_id: String,
    pub(crate) port: u16,
    pub(crate) public_origin: Option<String>,
    /// Where the views that people save of the records table are kept. Without
    /// it each browser keeps its own.
    pub(crate) views_folder: Option<PathBuf>,
    pub(crate) path: String,
    pub(crate) accounts: Vec<Account>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Account {
    pub(crate) subject: String,
    #[serde(default)]
    pub(super) data_locations: Vec<data::Grant>,
    pub(crate) root: PathBuf,
    #[serde(default)]
    pub(crate) history: bool,
    #[serde(default)]
    pub(crate) templates: Vec<klinx_api::WorkspacePath>,
    #[serde(default)]
    pub(crate) create_pipelines: Vec<klinx_api::WorkspacePath>,
    #[serde(default)]
    pub(crate) pipelines: Vec<klinx_api::WorkspacePath>,
    /// Whether the account may read every channel of its workspace.
    #[serde(default)]
    pub(crate) channels: bool,
    /// Whether it may also change and add channels, if it is an editor.
    #[serde(default)]
    pub(crate) edit_channels: bool,
}

impl Account {
    pub(crate) fn owner(&self, issuer: &str) -> blake3::Hash {
        blake3::hash(format!("{issuer}\0{}", self.subject).as_bytes())
    }
}

impl Config {
    // The networkless visitor image has its own HTTPS issuer and sample Git
    // service. Never combine the fixture with an operator account or secret.
    pub(crate) fn validate_visitor(&self) -> std::result::Result<(), &'static str> {
        let origin = format!("https://demo.klinx.test:{}", self.port);
        let hosted = self.public_origin.as_deref() == Some("https://demo-klinx.rustpunk.rs")
            && self.port == 18700;
        if (!hosted && self.public_origin.as_deref() != Some(origin.as_str()))
            || self.issuer != "https://127.0.0.1:18443"
            || self.client_id != "klinx"
            || self.path != "order_fulfillment.yaml"
            || !matches!(self.group_roles, roles::GroupRoles::Assigned)
            || self.tangled.is_some()
            // Everyone is the same visitor there and would see all of them.
            || self.views_folder.is_some()
            || !self.github.as_ref().is_some_and(github::Config::is_visitor)
            || !matches!(self.accounts.as_slice(), [account] if
                account.subject == "visitor" && account.history
                && account.templates.is_empty() && account.create_pipelines.is_empty()
                && account.data_locations.is_empty())
        {
            return Err("expected isolated visitor configuration");
        }
        Ok(())
    }

    pub(crate) fn validate(&self) -> std::result::Result<(), &'static str> {
        let issuer = endpoint(&self.issuer, None).ok_or("invalid OIDC issuer")?;
        if let Some(raw) = &self.public_origin {
            let url = Url::parse(raw).map_err(|_| "invalid public origin")?;
            // Only the operator can choose callback authority. Require the exact
            // origin serialization that browsers send, including non-default ports.
            if url.scheme() != "https"
                || url.origin().ascii_serialization() != *raw
                || url.port() == Some(0)
                || self.port == 0
                || (issuer.scheme() == "http" && url.host_str() != Some("127.0.0.1"))
            {
                return Err("expected a canonical HTTPS origin and fixed loopback port");
            }
        }
        for account in &self.accounts {
            let mut paths = HashSet::from([self.path.as_str()]);
            if account.pipelines.len() + account.create_pipelines.len() >= 32
                || account
                    .pipelines
                    .iter()
                    .chain(&account.create_pipelines)
                    .any(|p| {
                        let path = p.as_str();
                        path.len() > 1024
                            || path.chars().any(char::is_control)
                            || !(path.ends_with(".yaml") || path.ends_with(".yml"))
                            || !paths.insert(path)
                    })
                || (paths.len() > 1 && self.path.len() > 1024)
            {
                return Err("expected up to 31 distinct additional YAML paths");
            }
            if account.templates.len() > 12
                || (!account.templates.is_empty() && account.create_pipelines.is_empty())
                || account.templates.iter().any(|p| {
                    let path = p.as_str();
                    path.len() > 1024
                        || path.chars().any(char::is_control)
                        || !path.strip_prefix("templates/").is_some_and(|file| {
                            !file.contains('/')
                                && (file.ends_with(".yaml") || file.ends_with(".yml"))
                        })
                        || !paths.insert(path)
                })
            {
                return Err(
                    "expected up to 12 distinct templates under templates/ and a creation destination",
                );
            }
        }
        let mut subjects = HashSet::new();
        if self.accounts.is_empty()
            || self
                .accounts
                .iter()
                .any(|a| !verify::subject(&a.subject) || !subjects.insert(&a.subject))
            || self.client_id.trim().is_empty()
        {
            return Err("expected OIDC issuer, client ID and distinct account subjects");
        }
        Ok(())
    }
}

#[derive(Deserialize)]
struct Metadata {
    issuer: String,
    authorization_endpoint: String,
    token_endpoint: String,
    jwks_uri: String,
    response_types_supported: Vec<String>,
    id_token_signing_alg_values_supported: Vec<String>,
    code_challenge_methods_supported: Option<Vec<String>>,
}

// The only cleartext exception is an explicit local test issuer. Never
// follow a discovery redirect or a signing-key URL from an ID token.
fn endpoint(raw: &str, issuer: Option<&Url>) -> Option<Url> {
    let url = Url::parse(raw).ok()?;
    if !url.username().is_empty()
        || url.password().is_some()
        || url.fragment().is_some()
        || url.query().is_some()
        || url.host().is_none()
    {
        return None;
    }
    if url.scheme() == "https"
        || (url.scheme() == "http"
            && url.host_str() == Some("127.0.0.1")
            && issuer.is_none_or(|i| i.origin() == url.origin()))
    {
        Some(url)
    } else {
        None
    }
}

pub(super) async fn read<T: DeserializeOwned>(request: RequestBuilder) -> Option<T> {
    decode(request.send().await.ok()?, 256 * 1024).await
}

pub(super) async fn decode<T: DeserializeOwned>(
    response: reqwest::Response,
    limit: usize,
) -> Option<T> {
    serde_json::from_slice(&read_bytes(response, limit).await?).ok()
}

pub(super) async fn read_bytes(response: reqwest::Response, limit: usize) -> Option<Vec<u8>> {
    if response.status() != StatusCode::OK {
        return None;
    }
    limited_body(response, limit).await
}

pub(super) async fn limited_body(mut response: reqwest::Response, limit: usize) -> Option<Vec<u8>> {
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await.ok()? {
        if bytes.len() + chunk.len() > limit {
            return None;
        }
        bytes.extend_from_slice(&chunk);
    }
    Some(bytes)
}

pub(crate) struct Provider {
    group_roles: roles::GroupRoles,
    pub(crate) http: Client,
    issuer: String,
    client_id: String,
    callback: String,
    authorize: Url,
    token: Url,
    keys: Url,
    pending: Mutex<HashMap<String, Pending>>,
    exchanges: Arc<Semaphore>,
}

struct Pending {
    binding: blake3::Hash,
    verifier: String,
    nonce: String,
    expires: Instant,
}

pub(super) fn random() -> String {
    let mut bytes = [0; 32];
    bytes[..16].copy_from_slice(Uuid::new_v4().as_bytes());
    bytes[16..].copy_from_slice(Uuid::new_v4().as_bytes());
    URL_SAFE_NO_PAD.encode(bytes)
}

impl Provider {
    pub(crate) async fn discover(config: Config, browser_origin: &str) -> Option<Self> {
        let issuer = endpoint(&config.issuer, None)?;
        // Use the Linux host's maintained CA bundle for provider requests.
        let pem = std::fs::read("/etc/ssl/certs/ca-certificates.crt").ok()?;
        let roots = reqwest::Certificate::from_pem_bundle(&pem).ok()?;
        if roots.is_empty() {
            return None;
        }
        let mut client = Client::builder().tls_built_in_root_certs(false);
        for root in roots {
            client = client.add_root_certificate(root);
        }
        let http = client
            .redirect(reqwest::redirect::Policy::none())
            .timeout(Duration::from_secs(10))
            .no_proxy()
            .build()
            .ok()?;
        let metadata: Metadata = read(http.get(format!(
            "{}/.well-known/openid-configuration",
            config.issuer.trim_end_matches('/')
        )))
        .await?;
        if metadata.issuer != config.issuer
            || !metadata
                .response_types_supported
                .iter()
                .any(|t| t == "code")
            || !metadata
                .id_token_signing_alg_values_supported
                .iter()
                .any(|a| a == "RS256")
            || metadata
                .code_challenge_methods_supported
                .is_some_and(|m| !m.iter().any(|v| v == "S256"))
        {
            return None;
        }
        Some(Self {
            http,
            group_roles: config.group_roles,
            issuer: config.issuer,
            client_id: config.client_id,
            callback: format!("{browser_origin}/api/oidc/callback"),
            authorize: endpoint(&metadata.authorization_endpoint, Some(&issuer))?,
            token: endpoint(&metadata.token_endpoint, Some(&issuer))?,
            keys: endpoint(&metadata.jwks_uri, Some(&issuer))?,
            pending: Mutex::default(),
            exchanges: Arc::new(Semaphore::new(8)),
        })
    }

    /// `None` means that no attempt of this browser matched, so its login
    /// cookie must survive. `Some(None)` is a matched attempt that failed.
    async fn complete(
        &self,
        host: &Host,
        headers: &HeaderMap,
        query: &str,
    ) -> Option<Option<String>> {
        let mut params = HashMap::new();
        let mut url = Url::parse(&self.callback).ok()?;
        url.set_query(Some(query));
        for (key, value) in url.query_pairs() {
            if params.insert(key, value).is_some() {
                return None;
            }
        }
        let state = params.get("state")?;
        let key = Host::cookie_key(headers, &binding_name(host))?;
        // Bind the transaction to this browser and consume it before exchange.
        let pending = {
            let mut requests = self.pending.lock().ok()?;
            let saved = requests.get(state.as_ref())?;
            if saved.binding != key {
                return None;
            }
            requests.remove(state.as_ref())?
        };
        Some(self.exchange(host, headers, &params, pending).await)
    }

    async fn exchange(
        &self,
        host: &Host,
        headers: &HeaderMap,
        params: &HashMap<Cow<'_, str>, Cow<'_, str>>,
        pending: Pending,
    ) -> Option<String> {
        if pending.expires <= Instant::now()
            || params.contains_key("error")
            || params.get("iss").is_some_and(|v| v != &self.issuer)
        {
            return None;
        }
        let code = params.get("code").filter(|c| !c.is_empty())?;
        let _permit = self.exchanges.clone().try_acquire_owned().ok()?;
        let tokens: verify::Tokens = read(self.http.post(self.token.clone()).form(&[
            ("grant_type", "authorization_code"),
            ("code", code.as_ref()),
            ("client_id", &self.client_id),
            ("redirect_uri", &self.callback),
            ("code_verifier", &pending.verifier),
        ]))
        .await?;
        // Fetch the configured issuer's current set so key rotation is effective.
        let keys = read(self.http.get(self.keys.clone())).await?;
        let (subject, lifetime, groups) =
            verify::identity(tokens, keys, &self.issuer, &self.client_id, &pending.nonce)?;
        let checkout = host.accounts.get(&blake3::hash(subject.as_bytes()))?;
        let role = self.group_roles.resolve(&groups)?;
        issue(host, headers, checkout, lifetime, role).ok()
    }
}

fn binding_name(host: &Host) -> String {
    format!("{}_login", host.cookie)
}

pub(super) async fn start(
    State(host): State<App>,
    headers: HeaderMap,
) -> Result<impl IntoResponse> {
    // A cross-site callback omits Strict cookies. Require explicit sign-out
    // here so replacing an account cannot leave the old session usable.
    match host.checkout(&headers) {
        Ok(_) => return Err(Error::Forbidden.into()),
        Err(Failure(Error::Unauthenticated)) => {}
        Err(err) => return Err(err),
    }
    let provider = host.provider.as_ref().ok_or(Error::Unavailable)?;
    let (state, binding, nonce, verifier) = (random(), random(), random(), random());
    let mut url = provider.authorize.clone();
    url.query_pairs_mut().extend_pairs([
        ("response_type", "code"),
        ("scope", "openid"),
        ("client_id", &provider.client_id),
        ("redirect_uri", &provider.callback),
        ("state", &state),
        ("nonce", &nonce),
        ("code_challenge_method", "S256"),
        (
            "code_challenge",
            &URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes())),
        ),
    ]);
    let mut pending = provider.pending.lock().map_err(|_| Error::Unavailable)?;
    let now = Instant::now();
    pending.retain(|_, value| value.expires > now);
    if pending.len() >= 256 {
        return Err(Error::Unavailable.into());
    }
    pending.insert(
        state,
        Pending {
            binding: blake3::hash(binding.as_bytes()),
            nonce,
            verifier,
            expires: now + Duration::from_secs(300),
        },
    );
    Ok((
        [(
            header::SET_COOKIE,
            format!(
                "{}={binding}; Path=/api/oidc/callback; Max-Age=300; HttpOnly; SameSite=Lax{}",
                binding_name(&host),
                host.cookie_flags()
            ),
        )],
        Json(json!({"url":url.as_str()})),
    ))
}

pub(super) async fn callback(
    State(host): State<App>,
    headers: HeaderMap,
    RawQuery(query): RawQuery,
) -> Response {
    let attempt = match (&host.provider, query) {
        (Some(provider), Some(q)) if q.len() <= 8192 && host.matches_host(&headers) => {
            provider.complete(&host, &headers, &q).await
        }
        _ => None,
    };
    let consumed = attempt.is_some();
    let session = attempt.flatten();
    let mut response = Redirect::to(if session.is_some() {
        "/"
    } else {
        "/?signin=failed"
    })
    .into_response();
    let out = response.headers_mut();
    out.insert(header::CACHE_CONTROL, "no-store".parse().unwrap());
    out.insert(header::REFERRER_POLICY, "no-referrer".parse().unwrap());
    // Another site can open this URL. Only a matched attempt may end the
    // sign-in that this browser has in progress.
    if consumed {
        out.append(
            header::SET_COOKIE,
            format!(
                "{}=; Path=/api/oidc/callback; Max-Age=0; HttpOnly; SameSite=Lax{}",
                binding_name(&host),
                host.cookie_flags()
            )
            .parse()
            .unwrap(),
        );
    }
    if let Some(cookie) = session {
        out.append(header::SET_COOKIE, cookie.parse().unwrap());
    }
    response
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cleartext_discovery_is_limited_to_the_local_test_issuer() {
        let local = endpoint("http://127.0.0.1:8180/realm", None).unwrap();
        let remote = endpoint("https://identity.example/realm", None).unwrap();
        assert!(endpoint("http://127.0.0.1:8180/token", Some(&local)).is_some());
        assert!(endpoint("http://127.0.0.1:8181/token", Some(&local)).is_none());
        assert!(endpoint("http://127.0.0.1:8180/token", Some(&remote)).is_none());
        for url in [
            "http://identity.example",
            "https://user@identity.example",
            "https://identity.example?query",
            "https://identity.example#fragment",
        ] {
            assert!(endpoint(url, None).is_none());
        }
    }

    #[tokio::test]
    async fn an_unmatched_callback_leaves_the_sign_in_attempt_alone() {
        let url = |path: &str| Url::parse(&format!("http://127.0.0.1:9/{path}")).unwrap();
        let provider = Provider {
            group_roles: roles::GroupRoles::default(),
            http: Client::new(),
            issuer: "http://127.0.0.1:9".into(),
            client_id: "klinx".into(),
            callback: "http://127.0.0.1:5555/api/oidc/callback".into(),
            authorize: url("authorize"),
            token: url("token"),
            keys: url("keys"),
            pending: Mutex::default(),
            exchanges: Arc::new(Semaphore::new(1)),
        };
        let host = Arc::new(Host::new("http://127.0.0.1:5555".into()).with_provider(provider));
        let (state, binding) = ("state", "browser");
        host.provider
            .as_ref()
            .unwrap()
            .pending
            .lock()
            .unwrap()
            .insert(
                state.into(),
                Pending {
                    binding: blake3::hash(binding.as_bytes()),
                    verifier: String::new(),
                    nonce: String::new(),
                    expires: Instant::now() + Duration::from_secs(60),
                },
            );
        let mut headers = HeaderMap::new();
        headers.insert(header::HOST, "127.0.0.1:5555".parse().unwrap());
        let cookie = format!("{}={binding}", binding_name(&host));
        headers.insert(header::COOKIE, cookie.parse().unwrap());
        let visit = |query: &str| {
            callback(
                State(host.clone()),
                headers.clone(),
                RawQuery(Some(query.to_owned())),
            )
        };
        let forged = visit("state=forged&error=denied").await;
        assert_eq!(forged.headers()[header::LOCATION], "/?signin=failed");
        assert!(forged.headers().get(header::SET_COOKIE).is_none());
        // The original attempt is still usable, and ending it clears the cookie.
        let denied = visit("state=state&error=denied").await;
        assert_eq!(denied.headers()[header::LOCATION], "/?signin=failed");
        let cleared = denied.headers()[header::SET_COOKIE].to_str().unwrap();
        assert!(cleared.starts_with(&format!("{}=;", binding_name(&host))));
        assert!(cleared.contains("Max-Age=0"));
    }

    #[test]
    fn isolated_visitor_requires_fixed_sample_services() {
        let sample = json!({
            "issuer":"https://127.0.0.1:18443", "client_id":"klinx",
            "public_origin":"https://demo.klinx.test:4175", "port":4175,
            "path":"order_fulfillment.yaml",
            "accounts":[{"subject":"visitor","root":"home","history":true}],
            "github":{"client_id":"fixture-client","test_origin":"http://127.0.0.1:18080","checkout_root":"checkouts"}
        });
        let accepted = |value| {
            let config: Config = serde_json::from_value(value).unwrap();
            config
                .validate()
                .and_then(|()| config.validate_visitor())
                .is_ok()
        };
        assert!(accepted(sample.clone()));
        let mut hosted = sample.clone();
        hosted["public_origin"] = json!("https://demo-klinx.rustpunk.rs");
        assert!(!accepted(hosted.clone()));
        hosted["port"] = json!(18700);
        assert!(accepted(hosted));
        for (pointer, replacement) in [
            ("/issuer", "https://identity.example"),
            ("/issuer", "http://127.0.0.1:18443"),
            ("/public_origin", "https://editor.example:4175"),
            ("/accounts/0/subject", "alice"),
            ("/github/client_id", "real"),
            ("/github/test_origin", "https://github.com"),
        ] {
            let mut invalid = sample.clone();
            *invalid.pointer_mut(pointer).unwrap() = json!(replacement);
            assert!(!accepted(invalid), "{pointer}");
        }
        let mut invalid = sample.clone();
        invalid["github"]["client_secret_file"] = json!("secret");
        assert!(!accepted(invalid));
        let mut invalid = sample;
        invalid["accounts"][0]["history"] = json!(false);
        assert!(!accepted(invalid));
    }

    #[test]
    fn proxy_requires_a_single_canonical_https_origin() {
        let mut config: Config = serde_json::from_value(json!({
            "issuer":"https://identity.example", "client_id":"klinx",
            "port":4175, "path":"pipeline.yaml",
            "accounts":[{"subject":"alice","root":"one"}]
        }))
        .unwrap();
        for invalid in [
            "",
            "http://example.org",
            "https://example.org/",
            "https://x@example.org",
            "https://example.org?q",
            "https://example.org#x",
            "https://example.org:0",
            "https://example.org:443",
            "https://example.org/app",
            "https://example.org\\other",
        ] {
            config.public_origin = Some(invalid.into());
            assert!(config.validate().is_err(), "{invalid}");
        }
        config.public_origin = Some("https://editor.example:8443".into());
        assert!(config.validate().is_ok());
        config.issuer = "http://127.0.0.1:9090".into();
        assert!(config.validate().is_err());
        config.public_origin = Some("https://127.0.0.1:8443".into());
        assert!(config.validate().is_ok());
        config.port = 0;
        assert!(config.validate().is_err());
    }

    #[test]
    fn creation_destinations_share_the_assignment_limit_and_namespace() {
        let mut config: Config = serde_json::from_value(json!({
            "issuer":"https://identity.example", "client_id":"klinx",
            "port":4175, "path":"pipeline.yaml",
            "accounts":[{"subject":"alice","root":"one","pipelines":["existing.yml"],"create_pipelines":["more/fresh.yaml"]}]
        })).unwrap();
        assert!(config.validate().is_ok());
        for bad in [
            "pipeline.yaml",
            "existing.yml",
            "more/fresh.yaml",
            "new.txt",
            "bad\nname.yml",
        ] {
            config.accounts[0]
                .create_pipelines
                .push(klinx_api::WorkspacePath::try_from(bad).unwrap());
            assert!(config.validate().is_err());
            config.accounts[0].create_pipelines.pop();
        }
        config.accounts[0].create_pipelines = (0..31)
            .map(|i| klinx_api::WorkspacePath::try_from(format!("new{i}.yml")).unwrap())
            .collect();
        assert!(config.validate().is_err());
        config.accounts[0].create_pipelines.pop();
        assert!(config.validate().is_ok());
    }

    #[test]
    fn templates_require_distinct_direct_children_and_a_destination() {
        let mut config: Config = serde_json::from_value(json!({
            "issuer":"https://identity.example", "client_id":"klinx",
            "port":4175, "path":"templates/initial.yaml",
            "accounts":[{"subject":"alice","root":"one","pipelines":["templates/assigned.yml"],
                "templates":["templates/team.yaml"]}]
        }))
        .unwrap();
        let path = |name: &str| klinx_api::WorkspacePath::try_from(name).unwrap();
        assert!(config.validate().is_err());
        config.accounts[0]
            .create_pipelines
            .push(path("templates/new.yml"));
        assert!(config.validate().is_ok());
        for bad in [
            "team.yml",
            "templates/sub/team.yml",
            "templates/team.yaml",
            "templates/assigned.yml",
            "templates/initial.yaml",
            "templates/new.yml",
            "templates/invalid.txt",
            "templates/bad\nname.yml",
        ] {
            config.accounts[0].templates.push(path(bad));
            assert!(config.validate().is_err(), "{bad}");
            config.accounts[0].templates.pop();
        }
        config.accounts[0].templates = (0..12)
            .map(|i| path(&format!("templates/{i}.yml")))
            .collect();
        assert!(config.validate().is_ok());
        config.accounts[0]
            .templates
            .push(path("templates/extra.yml"));
        assert!(config.validate().is_err());
    }

    #[test]
    fn ambiguous_subjects_cannot_select_a_checkout() {
        let config: Config = serde_json::from_value(json!({
            "issuer":"https://identity.example", "client_id":"klinx",
            "port":4175, "path":"pipeline.yaml",
            "accounts":[{"subject":"alice","root":"one"},{"subject":"alice","root":"two"}]
        }))
        .unwrap();
        assert!(config.validate().is_err());
    }
}
