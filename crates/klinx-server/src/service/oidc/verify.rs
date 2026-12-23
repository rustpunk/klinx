//! Deliberately narrow ID token profile: signed RS256, one audience, no
//! delegated clients. Access and refresh tokens are never browser credentials.
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD as B64};
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::time::{SystemTime, UNIX_EPOCH};

#[derive(Deserialize)]
pub(super) struct Tokens {
    id_token: String,
    access_token: String,
    token_type: String,
}
#[derive(Deserialize)]
pub(super) struct Keys {
    keys: Vec<Key>,
}
#[derive(Deserialize)]
struct Key {
    kid: Option<String>,
    kty: String,
    alg: Option<String>,
    #[serde(rename = "use")]
    usage: Option<String>,
    key_ops: Option<Vec<String>>,
    n: Option<String>,
    e: Option<String>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Header {
    alg: String,
    kid: String,
    typ: Option<String>,
}
#[derive(Deserialize)]
#[serde(untagged)]
enum Audience {
    Single(String),
    Multiple(Vec<String>),
}
#[derive(Deserialize)]
struct Claims {
    #[serde(default)]
    groups: serde_json::Value,
    iss: String,
    sub: String,
    aud: Audience,
    azp: Option<String>,
    exp: u64,
    iat: u64,
    nbf: Option<u64>,
    nonce: String,
    at_hash: Option<String>,
}

pub(super) fn subject(value: &str) -> bool {
    !value.is_empty() && value.len() <= 255 && value.bytes().all(|b| b.is_ascii_graphic())
}

impl Claims {
    fn validate(
        self,
        issuer: &str,
        client: &str,
        nonce: &str,
        access: &str,
        now: u64,
    ) -> Option<(String, u64, serde_json::Value)> {
        let aud = match self.aud {
            Audience::Single(v) => v,
            Audience::Multiple(mut values) if values.len() == 1 => values.pop()?,
            _ => return None,
        };
        if self.iss != issuer
            || aud != client
            || self.azp.is_some_and(|azp| azp != client)
            || !subject(&self.sub)
            || self.exp <= now
            || self.exp <= self.iat
            || self.nbf.is_some_and(|v| v > now)
            || self.iat > now + 60
            || self.iat < now.saturating_sub(360)
            || self.nonce != nonce
        {
            return None;
        }
        if let Some(hash) = self.at_hash
            && hash != B64.encode(&Sha256::digest(access.as_bytes())[..16])
        {
            return None;
        }
        Some((self.sub, (self.exp - now).min(3600), self.groups))
    }
}

pub(super) fn identity(
    tokens: Tokens,
    keys: Keys,
    issuer: &str,
    client: &str,
    nonce: &str,
) -> Option<(String, u64, serde_json::Value)> {
    if !tokens.token_type.eq_ignore_ascii_case("bearer") || tokens.access_token.is_empty() {
        return None;
    }
    let (message, signature) = tokens.id_token.rsplit_once('.')?;
    let (header, payload) = message.split_once('.')?;
    let header: Header = serde_json::from_slice(&B64.decode(header).ok()?).ok()?;
    if header.alg != "RS256"
        || header.kid.is_empty()
        || header.typ.is_some_and(|t| !t.eq_ignore_ascii_case("JWT"))
    {
        return None;
    }
    let mut candidates = keys
        .keys
        .into_iter()
        .filter(|key| key.kid.as_deref() == Some(&header.kid));
    let key = candidates.next()?;
    if candidates.next().is_some()
        || key.kty != "RSA"
        || key.alg.is_some_and(|a| a != "RS256")
        || key.usage.is_some_and(|u| u != "sig")
        || key
            .key_ops
            .is_some_and(|ops| !ops.iter().any(|o| o == "verify"))
    {
        return None;
    }
    if !crate::crypto::verify_rs256(
        &B64.decode(key.n?).ok()?,
        &B64.decode(key.e?).ok()?,
        message.as_bytes(),
        &B64.decode(signature).ok()?,
    ) {
        return None;
    }
    let claims: Claims = serde_json::from_slice(&B64.decode(payload).ok()?).ok()?;
    claims.validate(
        issuer,
        client,
        nonce,
        &tokens.access_token,
        SystemTime::now().duration_since(UNIX_EPOCH).ok()?.as_secs(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn strict_audience_time_and_access_hash() {
        let valid = || Claims {
            groups: serde_json::json!(["test"]),
            iss: "issuer".into(),
            sub: "abc".into(),
            aud: Audience::Multiple(vec!["client".into()]),
            azp: Some("client".into()),
            exp: 1400,
            iat: 999,
            nbf: None,
            nonce: "n".into(),
            at_hash: Some(B64.encode(&Sha256::digest(b"access")[..16])),
        };
        let check = |v: Claims| v.validate("issuer", "client", "n", "access", 1000);
        assert_eq!(
            check(valid()),
            Some(("abc".into(), 400, serde_json::json!(["test"])))
        );
        for invalid in [
            Claims {
                azp: Some("other".into()),
                ..valid()
            },
            Claims {
                nbf: Some(1001),
                ..valid()
            },
            Claims {
                iat: 1061,
                ..valid()
            },
            Claims {
                iat: 639,
                ..valid()
            },
            Claims {
                exp: 1000,
                ..valid()
            },
            Claims {
                at_hash: Some("wrong".into()),
                ..valid()
            },
            Claims {
                aud: Audience::Multiple(vec!["client".into(), "other".into()]),
                ..valid()
            },
        ] {
            assert!(check(invalid).is_none());
        }
    }
}
