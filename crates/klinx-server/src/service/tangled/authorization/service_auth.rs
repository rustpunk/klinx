//! Only the trusted PDS receives the linked access token. A knot receives
//! a short-lived service credential restricted to one repository and RPC.
use super::*;

#[derive(Clone, Copy)]
pub(in crate::service) enum Operation {
    UploadPack,
    ReceivePack,
}

impl Operation {
    pub(super) fn scope(self) -> &'static str {
        match self {
            Self::UploadPack => "rpc:org.tangled.git.uploadPack?aud=*",
            Self::ReceivePack => "rpc:org.tangled.git.receivePack?aud=*",
        }
    }

    fn method(self) -> &'static str {
        match self {
            Self::UploadPack => "org.tangled.git.uploadPack",
            Self::ReceivePack => "org.tangled.git.receivePack",
        }
    }
}

#[derive(Deserialize)]
struct Grant {
    token: String,
}

fn challenge(headers: &HeaderMap) -> bool {
    let mut challenges = headers.get_all(header::WWW_AUTHENTICATE).iter();
    let Some(value) = challenges.next().and_then(|h| h.to_str().ok()) else {
        return false;
    };
    let Some((scheme, args)) = value.split_once(' ') else {
        return false;
    };
    challenges.next().is_none()
        && scheme.eq_ignore_ascii_case("DPoP")
        && args
            .split(',')
            .any(|arg| arg.trim() == r#"error="use_dpop_nonce""#)
}

impl Provider {
    pub(in crate::service::tangled) async fn service_auth(
        &self,
        key: &blake3::Hash,
        credential: &Credential,
        repository_did: &str,
        operation: Operation,
    ) -> Option<String> {
        if !valid_did(repository_did)
            || repository_did == credential.did
            || credential.expires <= Instant::now()
        {
            return None;
        }
        self.discover(&credential.did).await?;
        let endpoint = format!("{}/xrpc/com.atproto.server.getServiceAuth", self.pds);
        // RFC 9449 resource-server nonces are distinct from those used
        // during authorization, even when both endpoints share an origin.
        let mut nonce = credential.pds_nonce.lock().await;
        let mut sealed = credential.sealed.clone();
        let access =
            std::str::from_utf8(self.key.open(&credential.iv, key.as_bytes(), &mut sealed)?)
                .ok()?;
        let mut auth = header::HeaderValue::from_str(&format!("DPoP {access}")).ok()?;
        auth.set_sensitive(true);
        for attempt in 0..2 {
            if credential.expires <= Instant::now() {
                return None;
            }
            let signature =
                credential
                    .proof
                    .sign("GET", &endpoint, nonce.as_deref(), Some(access))?;
            let response = self
                .client
                .get(&endpoint)
                .query(&[("aud", repository_did), ("lxm", operation.method())])
                .header(header::AUTHORIZATION, auth.clone())
                .header("DPoP", signature)
                .send()
                .await
                .ok()?;
            *nonce = Some(response_nonce(response.headers())?);
            if response.status() == StatusCode::UNAUTHORIZED
                && attempt == 0
                && challenge(response.headers())
            {
                continue;
            }
            if response.status() != StatusCode::OK
                || !response
                    .headers()
                    .get(header::CONTENT_TYPE)?
                    .to_str()
                    .ok()?
                    .split(';')
                    .next()?
                    .trim()
                    .eq_ignore_ascii_case("application/json")
            {
                return None;
            }
            let grant: Grant = oidc::decode(response, 16 * 1024).await?;
            let token = grant.token;
            return (credential.expires > Instant::now()
                && (1..=8192).contains(&token.len())
                && token != access
                && token
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_')))
            .then_some(token);
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_retry_an_explicit_dpop_nonce_challenge() {
        let mut headers = HeaderMap::new();
        for (value, expected) in [
            (
                r#"DPoP error="use_dpop_nonce", error_description="nonce required""#,
                true,
            ),
            (r#"Bearer error="use_dpop_nonce""#, false),
            (r#"DPoP error="invalid_token""#, false),
            (r#"DPoP error_description="use_dpop_nonce""#, false),
        ] {
            headers.insert(header::WWW_AUTHENTICATE, value.parse().unwrap());
            assert_eq!(challenge(&headers), expected);
        }
    }

    #[test]
    fn only_request_methods_covered_by_explicit_scopes() {
        for op in [Operation::UploadPack, Operation::ReceivePack] {
            assert_eq!(op.scope(), format!("rpc:{}?aud=*", op.method()));
        }
    }
}
