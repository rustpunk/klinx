//! Public-client AT Protocol OAuth. Access is limited to one short-lived
//! authorization, without refresh tokens or a shared provider account.
mod service_auth;
use super::{proof::Proof, *};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use serde::de::{DeserializeOwned, IgnoredAny};
pub(in crate::service) use service_auth::Operation;
use sha2::{Digest, Sha256};

#[derive(Deserialize)]
struct Pushed {
    request_uri: String,
    expires_in: u64,
    #[serde(flatten)]
    _extensions: HashMap<String, IgnoredAny>,
}

#[derive(Deserialize)]
struct Token {
    sub: String,
    access_token: String,
    token_type: String,
    expires_in: u64,
    scope: String,
    #[serde(flatten)]
    _extensions: HashMap<String, IgnoredAny>,
}

pub(super) struct Attempt {
    pub(super) state: String,
    pub(super) expires: Instant,
    verifier: String,
    nonce: String,
    proof: Proof,
    did: String,
    token_endpoint: String,
}

pub(in crate::service) struct Credential {
    pub(in crate::service) did: String,
    pub(super) expires: Instant,
    // Retain the DPoP key and encrypted access token together for this
    // session only. Neither is part of the browser-visible link status.
    proof: Proof,
    iv: [u8; 12],
    sealed: Vec<u8>,
    pds_nonce: tokio::sync::Mutex<Option<String>>,
}

fn scopes(scope: &str) -> bool {
    let mut granted: Vec<_> = scope.split(' ').collect();
    let mut requested = [
        "atproto",
        Operation::UploadPack.scope(),
        Operation::ReceivePack.scope(),
    ];
    granted.sort_unstable();
    requested.sort_unstable();
    granted == requested
}

fn response_nonce(headers: &HeaderMap) -> Option<String> {
    let mut nonces = headers.get_all("DPoP-Nonce").iter();
    let next = nonces.next()?.to_str().ok()?.to_owned();
    if nonces.next().is_some()
        || next.is_empty()
        || next.len() > 1024
        || !next.bytes().all(|b| b.is_ascii_graphic())
    {
        return None;
    }
    Some(next)
}

impl Provider {
    async fn post_form<T: DeserializeOwned>(
        &self,
        proof: &Proof,
        endpoint: &str,
        fields: &[(&str, &str)],
        mut nonce: Option<String>,
        success: StatusCode,
    ) -> Option<(T, String)> {
        // Retry once only for an explicit nonce challenge. A timeout or
        // other error must never cause another authorization code exchange.
        for attempt in 0..2 {
            let signature = proof.sign("POST", endpoint, nonce.as_deref(), None)?;
            let response = self
                .client
                .post(endpoint)
                .header("DPoP", signature)
                .form(fields)
                .send()
                .await
                .ok()?;
            let next = response_nonce(response.headers())?;
            let mime = response
                .headers()
                .get(header::CONTENT_TYPE)?
                .to_str()
                .ok()?
                .split(';')
                .next()?;
            if !mime.trim().eq_ignore_ascii_case("application/json") {
                return None;
            }
            let status = response.status();
            let bytes = oidc::limited_body(response, 32 * 1024).await?;
            if status == success {
                return Some((serde_json::from_slice(&bytes).ok()?, next));
            }
            #[derive(Deserialize)]
            struct Challenge {
                error: String,
            }
            if status != StatusCode::BAD_REQUEST
                || attempt != 0
                || serde_json::from_slice::<Challenge>(&bytes).ok()?.error != "use_dpop_nonce"
            {
                return None;
            }
            nonce = Some(next);
        }
        None
    }

    pub(super) async fn begin(&self, origin: &str, did: String) -> Option<(Attempt, String)> {
        let auth = self.discover(&did).await?;
        let client = format!("{origin}{CLIENT_PATH}");
        let verifier = oidc::random();
        let challenge = URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()));
        let state = oidc::random();
        let proof = Proof::new()?;
        let start = Instant::now();
        let (pushed, nonce): (Pushed, _) = self
            .post_form(
                &proof,
                &auth.pushed_authorization_request_endpoint,
                &[
                    ("client_id", &client),
                    ("response_type", "code"),
                    ("redirect_uri", &format!("{origin}/api/tangled/callback")),
                    ("scope", SCOPE),
                    ("login_hint", &did),
                    ("state", &state),
                    ("code_challenge_method", "S256"),
                    ("code_challenge", &challenge),
                ],
                None,
                StatusCode::CREATED,
            )
            .await?;
        let expires = start + Duration::from_secs(pushed.expires_in.min(300));
        if expires <= Instant::now()
            || pushed.request_uri.is_empty()
            || pushed.request_uri.len() > 2048
            || !pushed.request_uri.bytes().all(|b| b.is_ascii_graphic())
        {
            return None;
        }
        let mut url = Url::parse(&auth.authorization_endpoint).ok()?;
        url.query_pairs_mut()
            .append_pair("client_id", &client)
            .append_pair("request_uri", &pushed.request_uri);
        Some((
            Attempt {
                state,
                expires,
                verifier,
                nonce,
                proof,
                did,
                token_endpoint: auth.token_endpoint,
            },
            url.to_string(),
        ))
    }

    pub(super) async fn exchange(
        &self,
        origin: &str,
        key: &blake3::Hash,
        attempt: Attempt,
        code: &str,
    ) -> Option<Credential> {
        let auth = self.discover(&attempt.did).await?;
        let start = Instant::now();
        if auth.token_endpoint != attempt.token_endpoint || attempt.expires <= start {
            return None;
        }
        let (token, _): (Token, _) = self
            .post_form(
                &attempt.proof,
                &auth.token_endpoint,
                &[
                    ("client_id", &format!("{origin}{CLIENT_PATH}")),
                    ("redirect_uri", &format!("{origin}/api/tangled/callback")),
                    ("code", code),
                    ("code_verifier", &attempt.verifier),
                    ("grant_type", "authorization_code"),
                ],
                Some(attempt.nonce),
                StatusCode::OK,
            )
            .await?;
        let expires = start + Duration::from_secs(token.expires_in.min(3600));
        if token.sub != attempt.did
            || !scopes(&token.scope)
            || !token.token_type.eq_ignore_ascii_case("DPoP")
            || token.access_token.is_empty()
            || token.access_token.len() > 8192
            || !token.access_token.bytes().all(|b| b.is_ascii_graphic())
            || expires <= Instant::now()
        {
            return None;
        }
        let mut sealed = token.access_token.into_bytes();
        let nonce = self.key.seal(key.as_bytes(), &mut sealed)?;
        if self.discover(&token.sub).await?.token_endpoint != attempt.token_endpoint
            || expires <= Instant::now()
        {
            return None;
        }
        Some(Credential {
            did: token.sub,
            expires,
            proof: attempt.proof,
            iv: nonce,
            sealed,
            pds_nonce: Default::default(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn requires_exact_rpc_grants_in_any_order() {
        assert!(scopes(
            &SCOPE.split(' ').rev().collect::<Vec<_>>().join(" ")
        ));
        for other in [
            "atproto",
            "atproto transition:generic",
            &format!("{SCOPE} atproto"),
            &format!("{SCOPE} extra"),
        ] {
            assert!(!scopes(other));
        }
    }
}
