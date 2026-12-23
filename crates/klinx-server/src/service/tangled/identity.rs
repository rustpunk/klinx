//! Bind a resolved PLC identity to the operator's approved PDS. Handles are
//! optional and cannot establish account ownership.
use serde::{Deserialize, de::IgnoredAny};
use std::collections::HashMap;

const FRAGMENT: &str = "#atproto_pds";
const SERVICE: &str = "AtprotoPersonalDataServer";

// Flattening the extension fields requires JSON objects (no positional
// arrays) while still rejecting duplicate fields used for identification.
#[derive(Deserialize)]
struct Document {
    id: String,
    service: Vec<Service>,
    #[serde(flatten)]
    _other: HashMap<String, IgnoredAny>,
}

#[derive(Deserialize)]
struct Service {
    id: String,
    #[serde(rename = "type")]
    kind: String,
    #[serde(rename = "serviceEndpoint")]
    endpoint: String,
    #[serde(flatten)]
    _other: HashMap<String, IgnoredAny>,
}

/// Require one unambiguous service matching the prevalidated PDS origin.
/// Never use an endpoint from a DID document as a request destination.
pub(super) fn verify(did: &str, document: &[u8], pds_origin: &str) -> bool {
    if !super::valid_did(did) || document.len() > 256 * 1024 {
        return false;
    }
    let Ok(doc) = serde_json::from_slice::<Document>(document) else {
        return false;
    };
    if doc.id != did {
        return false;
    }
    let mut found = false;
    for service in doc.service {
        if service.kind != SERVICE && !service.id.ends_with(FRAGMENT) {
            continue;
        }
        if found
            || service.kind != SERVICE
            || !(service.id == FRAGMENT || service.id.strip_suffix(FRAGMENT) == Some(did))
            || service.endpoint != pds_origin
        {
            return false;
        }
        found = true;
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};

    const DID: &str = "did:plc:abcdefghijklmnopqrstuvwx";
    const ORIGIN: &str = "https://pds.example.org";

    fn pds(id: &str, endpoint: &str) -> Value {
        json!({"id":id, "type":SERVICE, "serviceEndpoint":endpoint})
    }

    fn accepts(did: &str, services: Value) -> bool {
        let doc = json!({"id":did, "service":services});
        verify(DID, &serde_json::to_vec(&doc).unwrap(), ORIGIN)
    }

    #[test]
    fn accepts_relative_or_qualified_pds_without_a_handle() {
        for id in [FRAGMENT.to_owned(), format!("{DID}{FRAGMENT}")] {
            assert!(accepts(
                DID,
                json!([
                    {"id":"#other", "type":"OtherService", "serviceEndpoint":"https://other.example.org"},
                    pds(&id, ORIGIN)
                ])
            ));
        }
    }

    #[test]
    fn rejects_missing_ambiguous_or_unbound_pds() {
        let other = "did:plc:abcdefghijklmnopqrstuvwy";
        let valid = pds(FRAGMENT, ORIGIN);
        assert!(!accepts(other, json!([valid])));
        for services in [
            json!([]),
            json!([valid, valid]),
            json!([
                valid,
                pds(&format!("{DID}{FRAGMENT}"), "https://different.example.org")
            ]),
            json!([pds(&format!("{other}{FRAGMENT}"), ORIGIN)]),
            json!([pds("#other", ORIGIN)]),
            json!([{"id":FRAGMENT,"type":"OtherService","serviceEndpoint":ORIGIN}]),
            json!([[FRAGMENT, SERVICE, ORIGIN]]),
        ] {
            assert!(!accepts(DID, services));
        }
        for endpoint in [
            "http://pds.example.org",
            "https://pds.example.org/path",
            "https://pds.example.org:9443",
            "https://pds.example.org@other.example.org",
            "https://pds.example.org?x",
        ] {
            assert!(!accepts(DID, json!([pds(FRAGMENT, endpoint)])));
        }
    }

    #[test]
    fn rejects_invalid_did_json_and_duplicate_identity_keys() {
        let invalid = "did:plc:wrong";
        let doc = json!({"id":invalid, "service":[pds(FRAGMENT, ORIGIN)]});
        assert!(!verify(invalid, &serde_json::to_vec(&doc).unwrap(), ORIGIN));
        assert!(!verify(DID, b"{", ORIGIN));
        let duplicate = format!(
            r#"{{"id":"{DID}","id":"{DID}","service":[{}]}}"#,
            pds(FRAGMENT, ORIGIN)
        );
        assert!(!verify(DID, duplicate.as_bytes(), ORIGIN));
        let duplicate = format!(
            r#"{{"id":"{DID}","service":[{{"id":"{FRAGMENT}","type":"{SERVICE}","serviceEndpoint":"https://other.example.org","serviceEndpoint":"{ORIGIN}"}}]}}"#
        );
        assert!(!verify(DID, duplicate.as_bytes(), ORIGIN));
    }
}
