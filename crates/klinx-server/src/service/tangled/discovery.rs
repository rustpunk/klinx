//! AT Protocol discovery confirms the operator's origins independently of OIDC.
use super::*;
use serde::de::IgnoredAny;

#[derive(Deserialize)]
struct Resource {
    resource: String,
    authorization_servers: Vec<String>,
    #[serde(flatten)]
    _extensions: HashMap<String, IgnoredAny>,
}

#[derive(Deserialize)]
pub(super) struct Authorization {
    issuer: String,
    pub(super) authorization_endpoint: String,
    pub(super) pushed_authorization_request_endpoint: String,
    pub(super) token_endpoint: String,
    response_types_supported: Vec<String>,
    grant_types_supported: Vec<String>,
    code_challenge_methods_supported: Vec<String>,
    token_endpoint_auth_methods_supported: Vec<String>,
    token_endpoint_auth_signing_alg_values_supported: Vec<String>,
    dpop_signing_alg_values_supported: Vec<String>,
    scopes_supported: Vec<String>,
    authorization_response_iss_parameter_supported: bool,
    require_pushed_authorization_requests: bool,
    client_id_metadata_document_supported: bool,
    #[serde(default = "registered")]
    require_request_uri_registration: bool,
    #[serde(flatten)]
    _extensions: HashMap<String, IgnoredAny>,
}

fn registered() -> bool {
    true
}

fn includes(values: &[String], item: &str) -> bool {
    values.iter().any(|s| s == item)
}

impl Authorization {
    fn valid(&self, issuer: &str) -> bool {
        let endpoint = |raw: &str| {
            Url::parse(raw).is_ok_and(|url| {
                matches!(url.scheme(), "https" | "http")
                    && url.origin().ascii_serialization() == issuer
                    && url.username().is_empty()
                    && url.password().is_none()
                    && url.query().is_none()
                    && url.fragment().is_none()
                    && url.as_str() == raw
            })
        };
        self.issuer == issuer
            && endpoint(&self.authorization_endpoint)
            && endpoint(&self.pushed_authorization_request_endpoint)
            && endpoint(&self.token_endpoint)
            && self.require_request_uri_registration
            && self.require_pushed_authorization_requests
            && self.authorization_response_iss_parameter_supported
            && self.client_id_metadata_document_supported
            && includes(&self.response_types_supported, "code")
            && includes(&self.grant_types_supported, "authorization_code")
            && includes(&self.grant_types_supported, "refresh_token")
            && includes(&self.code_challenge_methods_supported, "S256")
            && includes(&self.scopes_supported, "atproto")
            && includes(&self.token_endpoint_auth_methods_supported, "none")
            && includes(
                &self.token_endpoint_auth_methods_supported,
                "private_key_jwt",
            )
            && includes(
                &self.token_endpoint_auth_signing_alg_values_supported,
                "ES256",
            )
            && !includes(
                &self.token_endpoint_auth_signing_alg_values_supported,
                "none",
            )
            && includes(&self.dpop_signing_alg_values_supported, "ES256")
    }
}

impl Provider {
    async fn well_known<T: serde::de::DeserializeOwned>(
        &self,
        origin: &str,
        path: &str,
    ) -> Option<T> {
        let response = self
            .client
            .get(format!("{origin}/.well-known/{path}"))
            .send()
            .await
            .ok()?;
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
        oidc::decode(response, 64 * 1024).await
    }

    pub(super) async fn discover(&self, did: &str) -> Option<Authorization> {
        if !valid_did(did) || !identity::verify(did, &self.document(did).await?, &self.pds) {
            return None;
        }
        let resource: Resource = self
            .well_known(&self.pds, "oauth-protected-resource")
            .await?;
        if resource.resource != self.pds
            || resource.authorization_servers.as_slice() != [self.issuer.as_str()]
        {
            return None;
        }
        let auth: Authorization = self
            .well_known(&self.issuer, "oauth-authorization-server")
            .await?;
        auth.valid(&self.issuer).then_some(auth)
    }
}
