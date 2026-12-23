//! Public repository discovery. These records cannot authorize a Git operation.
use super::valid_did;
use serde::{Deserialize, de::IgnoredAny};
use serde_json::{Value, json};
use std::collections::HashMap;

const KNOT: &str = "https://knot1.tangled.sh";

// Typed fields reject duplicate identity keys. Tangled's manifest lexicon
// defines absent visibility as public. A present null is not an omission.
fn public() -> String {
    "public".to_owned()
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Repository {
    uri: String,
    knot: String,
    default_branch: String,
    value: Manifest,
    #[serde(flatten)]
    _other: HashMap<String, IgnoredAny>,
}

#[derive(Deserialize)]
struct Manifest {
    #[serde(rename = "$type")]
    kind: String,
    #[serde(default = "public")]
    visibility: String,
    #[serde(rename = "createdAt")]
    _created_at: String,
    declaration: Declaration,
    #[serde(flatten)]
    _other: HashMap<String, IgnoredAny>,
}

#[derive(Deserialize)]
struct Declaration {
    name: String,
    owner: String,
    #[serde(flatten)]
    _other: HashMap<String, IgnoredAny>,
}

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

fn valid_name(name: &str) -> bool {
    (1..=100).contains(&name.len())
        && !matches!(name, "." | "..")
        && !name.eq_ignore_ascii_case("self")
        && !name.to_ascii_lowercase().ends_with(".git")
        && name
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'.' | b'_' | b'-'))
}

fn valid_branch(branch: &str) -> bool {
    let object_id =
        matches!(branch.len(), 40 | 64) && branch.bytes().all(|c| c.is_ascii_hexdigit());
    (1..=240).contains(&branch.len())
        && !branch.starts_with('-')
        && !branch.ends_with('.')
        && !branch.contains("..")
        && !matches!(branch, "HEAD" | "@")
        && !object_id
        && branch.split('/').all(|part| {
            !part.is_empty()
                && !part.starts_with('.')
                && !part.ends_with(".lock")
                && part
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'.' | b'_' | b'-'))
        })
}

/// Match the Bobbin manifest and PLC service to the requested repository.
/// Only return the fields needed for selection, excluding free-form provider data.
pub(super) fn verify(did: &str, manifest: &[u8], plc: &[u8]) -> Option<Value> {
    if !valid_did(did) {
        return None;
    }
    let repo: Repository = serde_json::from_slice(manifest).ok()?;
    let doc: Document = serde_json::from_slice(plc).ok()?;
    let declaration = repo.value.declaration;
    if doc.id != did
        || repo.uri != format!("at://{did}/org.tangled.repo.manifest/self")
        || repo.value.visibility != "public"
        || repo.value.kind != "org.tangled.repo.manifest"
        || repo.knot != "knot1.tangled.sh"
        || !valid_did(&declaration.owner)
        || declaration.owner == did
        || !valid_name(&declaration.name)
        || !valid_branch(&repo.default_branch)
    {
        return None;
    }
    let absolute = format!("{did}#tangled_knot");
    let mut knots = doc
        .service
        .iter()
        .filter(|s| s.id == "#tangled_knot" || s.id == absolute || s.kind == "TangledKnot");
    let knot = knots.next()?;
    if knots.next().is_some()
        || (knot.id != "#tangled_knot" && knot.id != absolute)
        || knot.kind != "TangledKnot"
        || knot.endpoint != KNOT
    {
        return None;
    }
    Some(json!({
        "repository_did": did,
        "owner_did": declaration.owner,
        "name": declaration.name,
        "default_branch": repo.default_branch,
        "knot": KNOT,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    const DID: &str = "did:plc:abcdefghijklmnopqrstuvwx";
    const OWNER: &str = "did:plc:abcdefghijklmnopqrstuvwy";

    fn sample() -> (Value, Value) {
        let repo = json!({
            "uri": format!("at://{DID}/org.tangled.repo.manifest/self"),
            "defaultBranch": "release/stable",
            "knot": "knot1.tangled.sh",
            "value": {
                "$type": "org.tangled.repo.manifest",
                "createdAt": "2026-01-01T00:00:00Z",
                "description": "ignored",
                "declaration": {"owner": OWNER, "name": "Orders_2"},
            }
        });
        let doc = json!({"id": DID, "service": [
            {"id": "#atproto_pds", "type": "AtprotoPersonalDataServer", "serviceEndpoint": KNOT},
            {"id": "#tangled_knot", "type": "TangledKnot", "serviceEndpoint": KNOT}
        ]});
        (repo, doc)
    }

    fn check(repo: &Value, doc: &Value) -> Option<Value> {
        verify(DID, repo.to_string().as_bytes(), doc.to_string().as_bytes())
    }

    #[test]
    fn public_view_requires_matching_knot_and_returns_only_selection_fields() {
        let (mut repo, mut doc) = sample();
        let expected = json!({"repository_did": DID, "owner_did": OWNER,
            "name": "Orders_2", "default_branch": "release/stable", "knot": KNOT});
        assert_eq!(check(&repo, &doc).unwrap(), expected);
        repo["value"]["visibility"] = json!("public");
        doc["service"][1]["id"] = json!(format!("{DID}#tangled_knot"));
        assert_eq!(check(&repo, &doc).unwrap(), expected);
        let duplicate = doc["service"][1].clone();
        doc["service"].as_array_mut().unwrap().push(duplicate);
        assert!(check(&repo, &doc).is_none());
    }

    #[test]
    fn rejects_private_ambiguous_and_mismatched_metadata() {
        let (repo, doc) = sample();
        for (pointer, value) in [
            (
                "/uri",
                json!(format!("at://{OWNER}/org.tangled.repo.manifest/self")),
            ),
            ("/knot", json!("knot1.tangled.sh.invalid")),
            ("/value/$type", json!("org.tangled.repo.declaration")),
            ("/value/declaration/owner", json!("not-a-did")),
            ("/value/declaration/owner", json!(DID)),
            ("/value/declaration/name", json!("../other")),
            ("/defaultBranch", json!("heads/../main")),
        ] {
            let mut changed = repo.clone();
            *changed.pointer_mut(pointer).unwrap() = value;
            assert!(check(&changed, &doc).is_none(), "{pointer}");
        }
        for visibility in [
            json!("private"),
            json!("unlisted"),
            json!({"public":null}),
            Value::Null,
            json!(false),
        ] {
            let mut changed = repo.clone();
            changed["value"]["visibility"] = visibility;
            assert!(check(&changed, &doc).is_none());
        }
        let duplicate = repo.to_string().replace(
            "\"value\":{",
            "\"value\":{\"visibility\":\"private\",\"visibility\":\"public\",",
        );
        assert!(verify(DID, duplicate.as_bytes(), doc.to_string().as_bytes()).is_none());
        for (pointer, value) in [
            ("/id", json!(OWNER)),
            ("/service/1/id", json!(format!("{OWNER}#tangled_knot"))),
            ("/service/1/type", json!("AtprotoPersonalDataServer")),
            (
                "/service/1/serviceEndpoint",
                json!("https://knot1.tangled.sh/other"),
            ),
            ("/service", json!([])),
        ] {
            let mut changed = doc.clone();
            *changed.pointer_mut(pointer).unwrap() = value;
            assert!(check(&repo, &changed).is_none(), "{pointer}");
        }
    }
}
