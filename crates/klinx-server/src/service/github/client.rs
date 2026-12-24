//! Only operator-selected GitHub endpoints receive credentials. The disposable
//! provider has a fixed dummy secret and cannot load an operator credential.
use super::*;
use crate::crypto::Sealer;
use reqwest::{Client, Url};
use serde::Serialize;
use std::{
    fs,
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Config {
    client_id: String,
    pub(crate) client_secret_file: Option<PathBuf>,
    test_origin: Option<String>,
    pub(crate) checkout_root: Option<PathBuf>,
}

impl Config {
    pub(crate) fn is_visitor(&self) -> bool {
        self.client_id == "fixture-client"
            && self.client_secret_file.is_none()
            && self.test_origin.as_deref() == Some("http://127.0.0.1:18080")
            && self.checkout_root.is_some()
    }
}

pub(crate) struct Provider {
    client: Client,
    client_id: String,
    secret: String,
    callback: String,
    pub(in crate::service) origin: String,
    pub(super) pool: Option<checkout::Pool>,
    api: String,
    key: Sealer,
    slots: Semaphore,
}

#[derive(Deserialize)]
struct Token {
    access_token: String,
    token_type: String,
    scope: String,
    expires_in: Option<u64>,
}

#[derive(Deserialize)]
struct User {
    id: u64,
    login: String,
}

pub(in crate::service) struct Credential {
    pub(super) user_id: u64,
    nonce: [u8; 12],
    sealed: Vec<u8>,
    pub(super) login: String,
    pub(super) id: String,
    pub(super) expires: Instant,
}

#[derive(Deserialize)]
struct Repository {
    default_branch: Option<String>,
    id: u64,
    full_name: String,
    private: bool,
    permissions: Permissions,
}
#[derive(Deserialize)]
struct Permissions {
    #[serde(default)]
    pull: bool,
    push: bool,
}

#[derive(Serialize)]
pub(super) struct Summary {
    id: String,
    name: String,
    private: bool,
    push: bool,
}

fn load_secret(file: &Path, roots: &[PathBuf], assets: &Path) -> Option<String> {
    let path = file.canonicalize().ok()?;
    let meta = path.metadata().ok()?;
    if path.starts_with(assets)
        || roots.iter().any(|root| path.starts_with(root))
        || !meta.is_file()
        || meta.nlink() != 1
        || meta.mode() & 0o077 != 0
        || meta.len() > 4096
    {
        return None;
    }
    let secret = fs::read_to_string(path).ok()?;
    let secret = secret.trim();
    (!secret.is_empty() && secret.bytes().all(|c| c.is_ascii_graphic())).then(|| secret.to_owned())
}

pub(super) struct Access {
    pub(super) push: bool,
    pub(super) default_branch: Option<String>,
}

impl Provider {
    pub(crate) fn new(
        config: Config,
        local_issuer: bool,
        client: Client,
        browser_origin: &str,
        roots: &[PathBuf],
        assets: &Path,
    ) -> Option<Self> {
        let pool = match config.checkout_root {
            Some(path) => Some(checkout::Pool::open(
                &path,
                roots,
                assets,
                config.client_secret_file.as_deref(),
            )?),
            None => None,
        };
        let (origin, api, secret) = match (config.test_origin, config.client_secret_file) {
            (None, Some(file)) if !config.client_id.trim().is_empty() => (
                "https://github.com".into(),
                "https://api.github.com".into(),
                load_secret(&file, roots, assets)?,
            ),
            (Some(origin), None) if local_issuer && config.client_id == "fixture-client" => {
                let port = origin
                    .strip_prefix("http://127.0.0.1:")?
                    .parse::<u16>()
                    .ok()?;
                if port == 0 || origin != format!("http://127.0.0.1:{port}") {
                    return None;
                }
                (origin.clone(), origin, "fixture-secret".into())
            }
            _ => return None,
        };
        let key = Sealer::new()?;
        Some(Self {
            origin,
            pool,
            api,
            secret,
            client_id: config.client_id,
            client,
            callback: format!("{browser_origin}/api/github/callback"),
            key,
            slots: Semaphore::new(8),
        })
    }

    pub(super) fn authorize(&self, state: &str, challenge: &str) -> Result<String> {
        let mut url = Url::parse(&format!("{}/login/oauth/authorize", self.origin))
            .map_err(|_| Error::Unavailable)?;
        url.query_pairs_mut().extend_pairs([
            ("client_id", self.client_id.as_str()),
            ("redirect_uri", &self.callback),
            ("scope", "repo"),
            ("state", state),
            ("code_challenge_method", "S256"),
            ("code_challenge", challenge),
        ]);
        Ok(url.into())
    }

    fn get(&self, path: &str, token: &str) -> reqwest::RequestBuilder {
        self.client
            .get(format!("{}{path}", self.api))
            .header(header::USER_AGENT, "klinx-server")
            .header(header::ACCEPT, "application/vnd.github+json")
            .bearer_auth(token)
    }

    pub(super) async fn exchange(
        &self,
        key: &blake3::Hash,
        code: &str,
        verifier: &str,
    ) -> Option<Credential> {
        let _slot = self.slots.try_acquire().ok()?;
        let start = Instant::now();
        let token: Token = oidc::read(
            self.client
                .post(format!("{}/login/oauth/access_token", self.origin))
                .header(header::ACCEPT, "application/json")
                .header(header::USER_AGENT, "klinx-server")
                .form(&[
                    ("client_id", self.client_id.as_str()),
                    ("client_secret", &self.secret),
                    ("code", code),
                    ("redirect_uri", &self.callback),
                    ("code_verifier", verifier),
                ]),
        )
        .await?;
        let expires = start + Duration::from_secs(token.expires_in.unwrap_or(3600).min(3600));
        if expires <= Instant::now()
            || !token.token_type.eq_ignore_ascii_case("bearer")
            || token.scope != "repo"
            || token.access_token.is_empty()
            || token.access_token.len() > 4096
            || !token.access_token.bytes().all(|c| c.is_ascii_graphic())
        {
            return None;
        }
        let user: User = oidc::read(self.get("/user", &token.access_token)).await?;
        if user.id == 0 || !valid_name(&user.login) {
            return None;
        }
        if expires <= Instant::now() {
            return None;
        }
        let mut sealed = token.access_token.into_bytes();
        let nonce = self.key.seal(key.as_bytes(), &mut sealed)?;
        Some(Credential {
            user_id: user.id,
            sealed,
            nonce,
            id: Uuid::new_v4().simple().to_string(),
            login: user.login,
            expires,
        })
    }

    fn with_token<T>(
        &self,
        key: &blake3::Hash,
        credential: &Credential,
        action: impl FnOnce(&str) -> T,
    ) -> Result<T> {
        if credential.expires <= Instant::now() {
            return Err(Error::Forbidden.into());
        }
        let mut bytes = credential.sealed.clone();
        let token = self
            .key
            .open(&credential.nonce, key.as_bytes(), &mut bytes)
            .ok_or(Error::Forbidden)?;
        let result = action(std::str::from_utf8(token).map_err(|_| Error::Forbidden)?);
        bytes.fill(0);
        Ok(result)
    }

    pub(super) fn git_basic(&self, key: &blake3::Hash, credential: &Credential) -> Result<String> {
        self.with_token(key, credential, |token| {
            let mut input = b"x-access-token:".to_vec();
            input.extend_from_slice(token.as_bytes());
            let encoded = base64::engine::general_purpose::STANDARD.encode(&input);
            input.fill(0);
            encoded
        })
    }

    pub(super) async fn confirm(
        &self,
        key: &blake3::Hash,
        credential: &Credential,
        requested: &checkout::Repository,
    ) -> Result<Access> {
        let _slot = self.slots.try_acquire().map_err(|_| Error::Unavailable)?;
        if !requested
            .name
            .split_once('/')
            .is_some_and(|(owner, repo)| valid_name(owner) && valid_name(repo))
            || requested.id.parse::<u64>().unwrap_or_default() == 0
        {
            return Err(Error::InvalidRequest.into());
        }
        let request = self.with_token(key, credential, |token| {
            self.get(&format!("/repos/{}", requested.name), token)
        })?;
        let response = request.send().await.map_err(|_| Error::Unavailable)?;
        match response.status() {
            StatusCode::UNAUTHORIZED => return Err(Error::Unauthenticated.into()),
            StatusCode::NOT_FOUND | StatusCode::FORBIDDEN => return Err(Error::Forbidden.into()),
            StatusCode::OK => {}
            _ => return Err(Error::Unavailable.into()),
        }
        let repo: Repository = oidc::decode(response, 256 * 1024)
            .await
            .ok_or(Error::Unavailable)?;
        if repo.id.to_string() != requested.id
            || repo.full_name != requested.name
            || !repo.permissions.pull
        {
            return Err(Error::Forbidden.into());
        }
        Ok(Access {
            push: repo.permissions.push,
            default_branch: repo.default_branch,
        })
    }

    pub(super) async fn repositories(
        &self,
        key: &blake3::Hash,
        credential: &Credential,
        page: u32,
    ) -> Result<(Vec<Summary>, bool)> {
        let _slot = self.slots.try_acquire().map_err(|_| Error::Unavailable)?;
        let request = self.with_token(key, credential, |token| {
            self.get("/user/repos", token)
                .query(&[("per_page", 20), ("page", page)])
        })?;
        let response = request.send().await.map_err(|_| Error::Unavailable)?;
        if response.status() == StatusCode::UNAUTHORIZED {
            return Err(Error::Unauthenticated.into());
        }
        let more = page < 100
            && response
                .headers()
                .get_all(header::LINK)
                .iter()
                .any(|h| h.to_str().is_ok_and(|s| s.contains("rel=\"next\"")));
        let repos: Vec<Repository> = oidc::decode(response, 1024 * 1024)
            .await
            .ok_or(Error::Unavailable)?;
        if repos.len() > 20
            || repos.iter().any(|r| {
                !r.full_name
                    .split_once('/')
                    .is_some_and(|(owner, name)| valid_name(owner) && valid_name(name))
            })
        {
            return Err(Error::Unavailable.into());
        }
        Ok((
            repos
                .into_iter()
                .map(|r| Summary {
                    id: r.id.to_string(),
                    name: r.full_name,
                    private: r.private,
                    push: r.permissions.push,
                })
                .collect(),
            more,
        ))
    }
}

fn valid_name(name: &str) -> bool {
    !matches!(name, "" | "." | "..")
        && name.len() <= 128
        && name
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'.' | b'-' | b'_'))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn application_secret_must_be_private_and_outside_served_directories() {
        let dir = std::env::temp_dir().join(Uuid::new_v4().to_string());
        fs::create_dir(&dir).unwrap();
        let path = dir.join("secret");
        let web = dir.join("dist");
        fs::write(&path, "fixture-only\n").unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).unwrap();
        assert!(load_secret(&path, &[], &web).is_none());
        fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
        assert!(load_secret(&path, std::slice::from_ref(&dir), &web).is_none());
        assert!(load_secret(&path, &[], &dir).is_none());
        assert_eq!(
            load_secret(&path, &[], &web).as_deref(),
            Some("fixture-only")
        );
        fs::hard_link(&path, dir.join("alias")).unwrap();
        assert!(load_secret(&path, &[], &web).is_none());
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn mock_origin_cannot_redirect_real_credentials() {
        let configure = |origin: &str, local: bool, file: Option<PathBuf>| {
            Provider::new(
                Config {
                    client_id: "fixture-client".into(),
                    test_origin: Some(origin.into()),
                    checkout_root: None,
                    client_secret_file: file,
                },
                local,
                {
                    crate::crypto::ready().unwrap();
                    Client::new()
                },
                "http://127.0.0.1:5000",
                &[],
                Path::new("dist"),
            )
        };
        let origin = "http://127.0.0.1:9000";
        assert!(configure(origin, true, None).is_some());
        assert!(configure(origin, false, None).is_none());
        assert!(configure(origin, true, Some("client-secret".into())).is_none());
        for invalid in [
            "https://github.com",
            "http://127.0.0.1:9000/",
            "http://127.0.0.1:9000@example.org",
            "http://127.0.0.1:0",
        ] {
            assert!(configure(invalid, true, None).is_none());
        }
    }
}
