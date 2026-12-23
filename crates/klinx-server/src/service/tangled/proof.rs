//! RFC 9449 proofs. Each linking attempt owns a fresh key and keeps it
//! for the lifetime of that authorization, including nonce retries.
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD as B64};
use graviola::{hashing, key_agreement::p256::StaticPrivateKey, signing::ecdsa};
use reqwest::Url;
use serde_json::json;
use sha2::{Digest, Sha256};
use std::time::{SystemTime, UNIX_EPOCH};
use uuid::Uuid;

pub(super) struct Proof {
    key: ecdsa::SigningKey<ecdsa::P256>,
    header: String,
}

impl Proof {
    pub(super) fn new() -> Option<Self> {
        let private_key = StaticPrivateKey::new_random().ok()?;
        // An uncompressed SEC1 point. JWK coordinates retain their full
        // 32 bytes, including any leading zeroes.
        let point = private_key.public_key_uncompressed();
        let key = ecdsa::SigningKey { private_key };
        let point = point.strip_prefix(&[4])?;
        if point.len() != 64 {
            return None;
        }
        let (x, y) = point.split_at(32);
        let header = json!({
            "typ": "dpop+jwt",
            "alg": "ES256",
            "jwk": {"kty":"EC", "crv":"P-256", "x": B64.encode(x), "y": B64.encode(y)}
        });
        Some(Self {
            key,
            header: B64.encode(serde_json::to_vec(&header).ok()?),
        })
    }

    pub(super) fn sign(
        &self,
        method: &str,
        endpoint: &str,
        nonce: Option<&str>,
        access_token: Option<&str>,
    ) -> Option<String> {
        let mut url = Url::parse(endpoint).ok()?;
        if !matches!(method, "GET" | "POST")
            || !url.username().is_empty()
            || url.password().is_some()
            || !(url.scheme() == "https"
                || (url.scheme() == "http"
                    && url.host_str() == Some("127.0.0.1")
                    && url.port().is_some()))
        {
            return None;
        }
        url.set_query(None);
        url.set_fragment(None);
        let mut claims = json!({
            "jti": Uuid::new_v4().to_string(),
            "htm": method,
            "htu": url.as_str(),
            "iat": SystemTime::now().duration_since(UNIX_EPOCH).ok()?.as_secs()
        });
        if let Some(value) = nonce {
            if value.is_empty() || !value.bytes().all(|b| b.is_ascii_graphic()) {
                return None;
            }
            claims["nonce"] = json!(value);
        }
        if let Some(token) = access_token {
            if token.is_empty() || !token.bytes().all(|b| b.is_ascii_graphic()) {
                return None;
            }
            claims["ath"] = json!(B64.encode(Sha256::digest(token.as_bytes())));
        }
        let payload = B64.encode(serde_json::to_vec(&claims).ok()?);
        let input = format!("{}.{payload}", self.header);
        // JOSE uses the fixed-width R || S form instead of an ASN.1 sequence.
        let mut buffer = [0; 64];
        let signature = self
            .key
            .sign::<hashing::Sha256>(&[input.as_bytes()], &mut buffer)
            .ok()?;
        Some(format!("{input}.{}", B64.encode(signature)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::Value;

    fn verify(jwt: &str) -> (Value, Value) {
        let (input, signature) = jwt.rsplit_once('.').unwrap();
        let (header, payload) = input.split_once('.').unwrap();
        let header: Value = serde_json::from_slice(&B64.decode(header).unwrap()).unwrap();
        assert_eq!(header["typ"], "dpop+jwt");
        assert_eq!(header["alg"], "ES256");
        let jwk = &header["jwk"];
        assert_eq!(jwk["kty"], "EC");
        assert_eq!(jwk["crv"], "P-256");
        assert_eq!(jwk.as_object().unwrap().len(), 4);
        let mut point = vec![4];
        for coordinate in ["x", "y"] {
            let bytes = B64.decode(jwk[coordinate].as_str().unwrap()).unwrap();
            assert_eq!(bytes.len(), 32);
            point.extend(bytes);
        }
        let verifier = ecdsa::VerifyingKey::<ecdsa::P256>::from_x962_uncompressed(&point).unwrap();
        let signature = B64.decode(signature).unwrap();
        assert_eq!(signature.len(), 64);
        verifier
            .verify::<hashing::Sha256>(&[input.as_bytes()], &signature)
            .unwrap();
        let claims = serde_json::from_slice(&B64.decode(payload).unwrap()).unwrap();
        (header, claims)
    }

    #[test]
    fn authorization_and_resource_proofs_bind_to_one_attempt() {
        let key = Proof::new().unwrap();
        let par = "https://auth.example/par";
        let before = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_secs();
        let (header, first) = verify(&key.sign("POST", par, None, None).unwrap());
        let after = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_secs();
        assert!((before..=after).contains(&first["iat"].as_u64().unwrap()));
        assert_eq!(first["htm"], "POST");
        assert_eq!(first["htu"], par);
        assert!(first.get("nonce").is_none() && first.get("ath").is_none());
        let (retried, next) = verify(&key.sign("POST", par, Some("challenge"), None).unwrap());
        assert_eq!(header, retried);
        assert_ne!(first["jti"], next["jti"]);
        assert_eq!(next["nonce"], "challenge");

        let (same, resource) = verify(
            &key.sign(
                "GET",
                "https://pds.example/xrpc/read?input=1#section",
                Some("resource-nonce"),
                Some("sample-access-token"),
            )
            .unwrap(),
        );
        assert_eq!(header, same);
        assert_eq!(resource["htm"], "GET");
        assert_eq!(resource["htu"], "https://pds.example/xrpc/read");
        assert_eq!(resource["nonce"], "resource-nonce");
        assert_eq!(
            resource["ath"],
            "EN9PvSfRnJ9qwbHAFRGqM8bfRj3h6U719eaOb9oJDFo"
        );
        assert!(!resource.to_string().contains("sample-access-token"));
        let (other, _) = verify(&Proof::new().unwrap().sign("POST", par, None, None).unwrap());
        assert_ne!(other["jwk"], header["jwk"]);
    }

    #[test]
    fn only_sign_expected_requests() {
        let key = Proof::new().unwrap();
        for url in [
            "http://pds.example",
            "https://user@pds.example",
            "blob:https://auth.example/par",
        ] {
            assert!(key.sign("POST", url, None, None).is_none());
        }
        let url = "http://127.0.0.1:3000/token";
        assert!(key.sign("POST", url, None, None).is_some());
        assert!(key.sign("POST", url, Some("bad\nnonce"), None).is_none());
        assert!(key.sign("GET", url, None, Some("")).is_none());
    }
}
