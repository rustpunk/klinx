//! Create one pipeline or source schema in an operator-assigned, unoccupied file.
//! Selection remains a separate session transition with its own receipt.
use super::*;
use klinx_api::{WorkspacePath, WriteCondition, v1::Create};
use klinx_core::templates::{BUNDLED_TEMPLATES, SCHEMA_STARTER, strip_template_block};

use compile::Description;

#[derive(serde::Serialize)]
pub(super) struct Starter {
    id: String,
    #[serde(flatten)]
    description: Description,
    #[serde(flatten)]
    origin: Option<Origin>,
}

#[derive(serde::Serialize)]
struct Origin {
    source: &'static str,
    path: WorkspacePath,
}

// Snapshot content once. Validate and copy these exact bytes even if a file
// changes while the worker is running. The ID alone never grants access.
fn workspace(active: &Checkout, selected: Option<&str>) -> Vec<(Starter, String)> {
    let mut candidates = Vec::new();
    for path in active.templates.iter() {
        let Ok(file) = active.store.read(&DocumentId {
            workspace: active.document.workspace.clone(),
            path: path.clone(),
        }) else {
            continue;
        };
        // Even worst-case JSON escaping fits the worker input limit for 12 entries.
        if file.text.len() > 96 * 1024 {
            continue;
        }
        let mut hash = blake3::Hasher::new();
        hash.update(path.as_str().as_bytes())
            .update(&[0])
            .update(file.text.as_bytes());
        let id = format!("workspace_{}", hash.finalize().to_hex());
        if selected.is_none_or(|requested| requested == id) {
            candidates.push((id, path.clone(), file.text));
        }
    }
    if candidates.is_empty() {
        return vec![];
    }
    let sources = candidates.iter().map(|(_, _, text)| text.clone()).collect();
    let descriptions = compile::descriptions(sources).unwrap_or_default();
    candidates
        .into_iter()
        .zip(descriptions)
        .filter_map(|((id, path, text), description)| {
            Some((
                Starter {
                    id,
                    description: description?,
                    origin: Some(Origin {
                        source: "workspace",
                        path,
                    }),
                },
                text,
            ))
        })
        .collect()
}

pub(super) fn templates(active: &Checkout) -> std::result::Result<Vec<Starter>, Error> {
    #[derive(Deserialize)]
    struct Metadata {
        _template: Description,
    }
    let mut entries = Vec::new();
    for &(id, yaml) in BUNDLED_TEMPLATES {
        let metadata: Metadata =
            clinker_plan::yaml::from_str(yaml).map_err(|_| Error::Unavailable)?;
        entries.push(Starter {
            id: id.into(),
            description: metadata._template,
            origin: None,
        });
    }
    entries.extend(workspace(active, None).into_iter().map(|(entry, _)| entry));
    Ok(entries)
}

// Bind confirmation to the exact scaffold shown in the picker across upgrades.
pub(super) fn schema_id() -> String {
    format!(
        "schema_{}",
        blake3::hash(SCHEMA_STARTER.as_bytes()).to_hex()
    )
}

enum Source {
    Template(String),
    Draft(String),
}

pub(super) async fn save_as(
    State(host): State<App>,
    headers: HeaderMap,
    Json(request): Json<klinx_api::v1::SaveAs>,
) -> Result<impl IntoResponse> {
    create_file(
        host,
        headers,
        request.document,
        request.path,
        Source::Draft(request.text),
    )
    .await
}

pub(super) async fn create(
    State(host): State<App>,
    headers: HeaderMap,
    Json(request): Json<Create>,
) -> Result<impl IntoResponse> {
    create_file(
        host,
        headers,
        request.document,
        request.path,
        Source::Template(request.template),
    )
    .await
}

async fn create_file(
    host: App,
    headers: HeaderMap,
    current: DocumentId,
    path: WorkspacePath,
    source: Source,
) -> Result<impl IntoResponse> {
    let active = host.checkout(&headers)?;
    if active.remote.is_some() || active.document != current || !active.creatable.contains(&path) {
        return Err(Error::Forbidden.into());
    }
    let schema = pipelines::schema_path(&path);
    match &source {
        // The fields of a pipeline can move to a file of their own, but no
        // pipeline is written in place of a schema, or the other way around.
        Source::Draft(text)
            if schema != pipelines::schema_path(&current.path)
                && !(schema && pipelines::lists_fields(text)) =>
        {
            return Err(Error::InvalidRequest.into());
        }
        Source::Template(id) if schema && id != &schema_id() => {
            return Err(Error::InvalidRequest.into());
        }
        _ => {}
    }
    let permit = if matches!(&source, Source::Template(id) if id.starts_with("workspace_")) {
        Some(
            host.searches
                .clone()
                .try_acquire_owned()
                .map_err(|_| Error::Unavailable)?,
        )
    } else {
        None
    };
    let document = DocumentId {
        workspace: current.workspace,
        path,
    };
    blocking(move || {
        let _permit = permit;
        let (text, operation) = match source {
            Source::Draft(text) => (text, audit::Operation::SaveAs),
            Source::Template(id) => {
                let text = if schema {
                    SCHEMA_STARTER.to_owned()
                } else if id.starts_with("workspace_") {
                    let (_, raw) = workspace(&active, Some(&id))
                        .pop()
                        .ok_or(Error::Forbidden)?;
                    strip_template_block(&raw)
                } else {
                    let (_, yaml) = BUNDLED_TEMPLATES
                        .iter()
                        .find(|(key, _)| *key == id)
                        .ok_or(Error::InvalidRequest)?;
                    strip_template_block(yaml)
                };
                (text, audit::Operation::Create)
            }
        };
        if !host
            .checkout(&headers)
            .is_ok_and(|c| Arc::ptr_eq(&active, &c))
        {
            return Err(Error::Forbidden);
        }
        audit::Target::new(active.owner, &document, None).run(operation, || {
            active.store.save(&WriteRequest {
                document,
                expected: WriteCondition::Create,
                text,
            })
        })
    })
    .await
}
