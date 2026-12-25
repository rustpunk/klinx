//! Browse only operator assignments or regular YAML entries in a linked index.
//! Never enumerate the checkout directory or accept a filesystem root.
use super::*;
use klinx_api::v1::{Catalog, Reference, Search, Selection};
use klinx_api::{
    ContentHash, Query, SavedDocument, SearchHit, WorkspaceId, WorkspacePath, WriteCondition,
    WriteRequest,
};
use klinx_git::GitOps;
use serde_json::Value;

// Retain only the last committed transition for this session. Never cache
// document contents or let a lost response authorize a second switch.
pub(super) struct Receipt {
    request_id: Uuid,
    from: DocumentId,
    git_ref: Option<Reference>,
}

enum Operation {
    List,
    Contracts(Vec<WorkspacePath>),
    Schemas(Vec<WorkspacePath>),
    SchemaUses(Vec<WorkspacePath>),
    SchemaCheck(
        WorkspacePath,
        String,
        Vec<PipelineDraft>,
        Vec<(String, String)>,
    ),
    Search(TextSearch, String, bool),
    Stages(String, String),
    Channels(channels::Query),
    Channel(String),
    Select(WorkspacePath, Option<Uuid>),
    Recover,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct SavedSources {
    document: DocumentId,
    paths: Vec<WorkspacePath>,
    git_ref: Option<Reference>,
}

pub(super) fn validate_contract_paths(
    document: &DocumentId,
    paths: &[WorkspacePath],
) -> std::result::Result<(), Error> {
    let folder = document
        .path
        .as_str()
        .rsplit_once('/')
        .map(|(base, _)| base);
    if !(1..=8).contains(&paths.len()) {
        return Err(Error::InvalidRequest);
    }
    for (i, path) in paths.iter().enumerate() {
        let name = path.as_str();
        if path == &document.path
            || paths[..i].contains(path)
            || name.len() > 4096
            || !name.ends_with(".comp.yaml")
        {
            return Err(Error::InvalidRequest);
        }
        if folder.is_some_and(|base| {
            !name
                .strip_prefix(base)
                .is_some_and(|rest| rest.starts_with('/'))
        }) {
            return Err(Error::Forbidden);
        }
    }
    Ok(())
}

// Read through the same catalog, reference and account checks as selection.
// Keep the active document and its saved baseline unchanged.
pub(super) async fn saved_contracts(
    State(host): State<App>,
    headers: HeaderMap,
    Json(request): Json<SavedSources>,
) -> Result<Json<Value>> {
    let checkout = host.checkout(&headers)?;
    if checkout.document != request.document {
        return Err(Error::Forbidden.into());
    }
    validate_contract_paths(&request.document, &request.paths)?;
    browse(
        host,
        headers,
        Catalog {
            workspace: request.document.workspace,
            git_ref: request.git_ref,
        },
        Operation::Contracts(request.paths),
    )
    .await
}

pub(super) fn schema_path(path: &WorkspacePath) -> bool {
    schema_name(path.as_str())
}

fn schema_name(path: &str) -> bool {
    let name = path.to_ascii_lowercase();
    name.ends_with(".schema.yaml") || name.ends_with(".schema.yml")
}

/// Whether a text starts as a list, as a schema does and a pipeline does not.
pub(super) fn lists_fields(text: &str) -> bool {
    text.lines()
        .map(str::trim_start)
        .find(|line| !line.is_empty() && !line.starts_with('#'))
        .is_some_and(|line| line.starts_with("- ") || line.starts_with('['))
}

pub(super) async fn schema_uses(
    State(host): State<App>,
    headers: HeaderMap,
    Json(request): Json<SavedSources>,
) -> Result<Json<Value>> {
    schema_request(host, headers, request, Operation::SchemaUses).await
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct SchemaDraft {
    document: DocumentId,
    path: WorkspacePath,
    text: String,
    git_ref: Option<Reference>,
    /// Drafts of pipelines that are to be saved along with it.
    #[serde(default)]
    pipelines: Vec<PipelineDraft>,
    /// Fields that get another name in all of them, as (old, new).
    #[serde(default)]
    renames: Vec<(String, String)>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PipelineDraft {
    path: WorkspacePath,
    text: String,
}

/// Whether each path is a pipeline and none is given twice.
fn distinct_pipelines<'a>(paths: impl ExactSizeIterator<Item = &'a WorkspacePath>) -> bool {
    let count = paths.len();
    let known: std::collections::BTreeSet<_> = paths.map(WorkspacePath::as_str).collect();
    count <= compile::stages::MAX_USES
        && known.len() == count
        && !known
            .iter()
            .any(|path| path.len() > 4096 || schema_name(path))
}

/// Compile every pipeline that uses a schema file, with it as saved and as
/// drafted, so its effect is known before it is saved.
pub(super) async fn schema_check(
    State(host): State<App>,
    headers: HeaderMap,
    Json(request): Json<SchemaDraft>,
) -> Result<Json<Value>> {
    if request.text.len() > 128 * 1024
        || !distinct_pipelines(request.pipelines.iter().map(|draft| &draft.path))
        || request.renames.len() > 100
    {
        return Err(Error::InvalidRequest.into());
    }
    let sources = SavedSources {
        document: request.document,
        paths: vec![request.path],
        git_ref: request.git_ref,
    };
    schema_request(host, headers, sources, move |mut paths| {
        Operation::SchemaCheck(
            paths.remove(0),
            request.text,
            request.pipelines,
            request.renames,
        )
    })
    .await
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct SchemaSave {
    document: DocumentId,
    expected: ContentHash,
    text: String,
    git_ref: Option<Reference>,
    pipelines: Vec<PipelineSave>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PipelineSave {
    path: WorkspacePath,
    expected: ContentHash,
    text: String,
}

/// Save a schema file and the pipelines that change with it, or nothing.
pub(super) async fn schema_save(
    State(host): State<App>,
    headers: HeaderMap,
    Json(request): Json<SchemaSave>,
) -> Result<Json<SavedDocument>> {
    if !schema_path(&request.document.path)
        || !distinct_pipelines(request.pipelines.iter().map(|one| &one.path))
    {
        return Err(Error::InvalidRequest.into());
    }
    let checkout = host.checkout(&headers)?;
    let guard = github::actions::review_lock(&checkout).await?;
    let active = github::checkout::accessible(&host, &headers).await?;
    if !Arc::ptr_eq(&active, &checkout) || checkout.document != request.document {
        return Err(Error::Forbidden.into());
    }
    let saved = blocking(move || {
        let _guard = guard;
        if github::actions::reference(&checkout)? != request.git_ref {
            return Err(Error::StaleInputs);
        }
        let known = catalog(&host, &checkout)?;
        if (request.pipelines.iter())
            .any(|one| !known.contains(&one.path) && !created(&checkout, &one.path))
        {
            return Err(Error::Forbidden);
        }
        if !host
            .checkout(&headers)
            .is_ok_and(|c| Arc::ptr_eq(&c, &checkout))
        {
            return Err(Error::Forbidden);
        }
        let workspace = &request.document.workspace;
        let write = |document, expected, text| WriteRequest {
            document,
            expected: WriteCondition::Match(expected),
            text,
        };
        let mut writes: Vec<_> = (request.pipelines.into_iter())
            .map(|one| {
                let document = DocumentId {
                    workspace: workspace.clone(),
                    path: one.path,
                };
                write(document, one.expected, one.text)
            })
            .collect();
        writes.push(write(
            request.document.clone(),
            request.expected,
            request.text,
        ));
        save_all(&checkout, &writes)
    })
    .await?;
    Ok(saved)
}

/// Write every file, or put back those already written when one fails. The
/// reply is for the last. A file that changed meanwhile stops it at the start.
fn save_all(
    checkout: &Checkout,
    writes: &[WriteRequest],
) -> std::result::Result<SavedDocument, Error> {
    let mut before = Vec::with_capacity(writes.len());
    for one in writes {
        let current = checkout.store.read(&one.document)?;
        one.expected.check(Some(&current.hash))?;
        before.push(current.text);
    }
    let mut done: Vec<SavedDocument> = Vec::with_capacity(writes.len());
    let save = |request: &WriteRequest| {
        checkout
            .audit_target_of(&request.document)
            .run(audit::Operation::Save, || checkout.store.save(request))
    };
    for one in writes {
        match save(one) {
            Ok(saved) => done.push(saved),
            Err(error) => {
                for (written, text) in done.into_iter().zip(before).rev() {
                    // Someone can have changed it again. Their text stays.
                    let _ = save(&WriteRequest {
                        document: written.document,
                        text,
                        expected: WriteCondition::Match(written.hash),
                    });
                }
                return Err(error);
            }
        }
    }
    done.pop().ok_or(Error::InvalidRequest)
}

/// Whether a path set aside for a new file has one.
fn created(checkout: &Checkout, path: &WorkspacePath) -> bool {
    checkout.remote.is_none()
        && checkout.creatable.contains(path)
        && checkout
            .store
            .vacant(&DocumentId {
                workspace: checkout.document.workspace.clone(),
                path: path.clone(),
            })
            .is_ok_and(|vacant| !vacant)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct ChannelSearch {
    document: DocumentId,
    git_ref: Option<Reference>,
    query: channels::Query,
}

pub(super) async fn channels(
    State(host): State<App>,
    headers: HeaderMap,
    Json(request): Json<ChannelSearch>,
) -> Result<Json<Value>> {
    if host.checkout(&headers)?.document != request.document {
        return Err(Error::Forbidden.into());
    }
    if !request.query.valid() {
        return Err(Error::InvalidRequest.into());
    }
    let catalog = Catalog {
        workspace: request.document.workspace,
        git_ref: request.git_ref,
    };
    browse(host, headers, catalog, Operation::Channels(request.query)).await
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct ChannelChoice {
    document: DocumentId,
    git_ref: Option<Reference>,
    id: String,
}

/// Choose a channel. The reply names the state of its files, which a compile
/// request repeats, so a result always is for the files the user knows of.
pub(super) async fn channel(
    State(host): State<App>,
    headers: HeaderMap,
    Json(request): Json<ChannelChoice>,
) -> Result<Json<Value>> {
    if host.checkout(&headers)?.document != request.document {
        return Err(Error::Forbidden.into());
    }
    if request.id.len() > 512 {
        return Err(Error::InvalidRequest.into());
    }
    let catalog = Catalog {
        workspace: request.document.workspace,
        git_ref: request.git_ref,
    };
    browse(host, headers, catalog, Operation::Channel(request.id)).await
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct ChannelSave {
    document: DocumentId,
    id: String,
    expected: WriteCondition,
    text: String,
}

pub(super) async fn channel_save(
    State(host): State<App>,
    headers: HeaderMap,
    Json(request): Json<ChannelSave>,
) -> Result<Json<SavedDocument>> {
    let ChannelSave {
        document,
        id,
        expected,
        text,
    } = request;
    channel_write(host, headers, document, move |checkout| {
        channels::save(checkout, &id, text, expected, &compile::channels::read)
    })
    .await
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct ChannelCreate {
    document: DocumentId,
    id: String,
    labels: Vec<(String, String)>,
}

/// Add a channel that runs the open pipeline.
pub(super) async fn channel_create(
    State(host): State<App>,
    headers: HeaderMap,
    Json(request): Json<ChannelCreate>,
) -> Result<Json<Value>> {
    channel_write(host, headers, request.document, move |checkout| {
        channels::create(
            checkout,
            &request.id,
            &request.labels,
            &compile::channels::read,
        )?;
        Ok(json!({ "id": request.id }))
    })
    .await
}

/// Change the files of channels in an account's own checkout. A linked
/// repository commits one pipeline at a time and has no place for them yet.
async fn channel_write<T: serde::Serialize + Send + 'static>(
    host: App,
    headers: HeaderMap,
    document: DocumentId,
    write: impl FnOnce(&Checkout) -> std::result::Result<T, Error> + Send + 'static,
) -> Result<Json<T>> {
    let checkout = host.checkout(&headers)?;
    let guard = github::actions::review_lock(&checkout).await?;
    let active = github::checkout::accessible(&host, &headers).await?;
    if !Arc::ptr_eq(&active, &checkout)
        || checkout.document != document
        || checkout.remote.is_some()
    {
        return Err(Error::Forbidden.into());
    }
    let slot = (host.compilers.clone())
        .try_acquire_owned()
        .map_err(|_| Error::Unavailable)?;
    blocking(move || {
        let _held = (guard, slot);
        if !host
            .checkout(&headers)
            .is_ok_and(|c| Arc::ptr_eq(&c, &checkout))
        {
            return Err(Error::Forbidden);
        }
        write(&checkout)
    })
    .await
}

pub(super) async fn schemas(
    State(host): State<App>,
    headers: HeaderMap,
    Json(request): Json<SavedSources>,
) -> Result<Json<Value>> {
    schema_request(host, headers, request, Operation::Schemas).await
}

async fn schema_request(
    host: App,
    headers: HeaderMap,
    request: SavedSources,
    operation: impl FnOnce(Vec<WorkspacePath>) -> Operation,
) -> Result<Json<Value>> {
    if host.checkout(&headers)?.document != request.document {
        return Err(Error::Forbidden.into());
    }
    if !(1..=16).contains(&request.paths.len())
        || request.paths.iter().enumerate().any(|(i, path)| {
            path.as_str().len() > 4096 || request.paths[..i].contains(path) || !schema_path(path)
        })
    {
        return Err(Error::InvalidRequest.into());
    }
    browse(
        host,
        headers,
        Catalog {
            workspace: request.document.workspace,
            git_ref: request.git_ref,
        },
        operation(request.paths),
    )
    .await
}

pub(super) async fn list(
    State(host): State<App>,
    headers: HeaderMap,
    Json(request): Json<Catalog>,
) -> Result<Json<Value>> {
    browse(host, headers, request, Operation::List).await
}

fn valid_search(query: &str) -> bool {
    !query.is_empty() && query.len() <= 256 && !query.contains(['\r', '\n', '\0'])
}

pub(super) async fn search(
    State(host): State<App>,
    headers: HeaderMap,
    Json(request): Json<Search>,
) -> Result<Response> {
    if request.path_filter.len() > 4096 || request.path_filter.contains(['\r', '\n', '\0']) {
        return Err(Error::InvalidRequest.into());
    }
    let filter = request.path_filter.to_lowercase();
    let op = match request.query {
        Query::Text {
            query,
            regex: false,
            case_sensitive,
            whole_word,
        } if valid_search(&query) => Operation::Search(
            TextSearch::new(query, case_sensitive, whole_word),
            filter,
            request.all_occurrences,
        ),
        Query::Structural { query }
            if valid_search(&query) && klinx_core::stage_search::valid_query(&query) =>
        {
            Operation::Stages(query, filter)
        }
        _ => return Err(Error::InvalidRequest.into()),
    };
    let checkout = authorized_catalog(&host, &headers, &request.workspace)?;
    jobs::respond(
        host.clone(),
        headers.clone(),
        checkout,
        "search",
        browse(
            host,
            headers,
            Catalog {
                workspace: request.workspace,
                git_ref: request.git_ref,
            },
            op,
        ),
    )
    .await
}

pub(super) async fn select(
    State(host): State<App>,
    headers: HeaderMap,
    Json(request): Json<Selection>,
) -> Result<Response> {
    let request_id = request
        .request_id
        .as_deref()
        .map(Uuid::try_parse)
        .transpose()
        .map_err(|_| Error::InvalidRequest)?;
    let current = host.checkout(&headers)?;
    let op = if request.recover || current.document != request.document {
        let key = host.key(&headers).ok_or(Error::Unauthenticated)?;
        let sessions = host.sessions.lock().map_err(|_| Error::Unavailable)?;
        let session = sessions.get(&key).ok_or(Error::Unauthenticated)?;
        let receipt = session.selection.as_ref().ok_or(Error::Forbidden)?;
        if !Arc::ptr_eq(&current, &session.checkout)
            || request_id != Some(receipt.request_id)
            || request.document != receipt.from
            || request.path != current.document.path
            || request.git_ref != receipt.git_ref
        {
            return Err(Error::Forbidden.into());
        }
        // Chromium can replay a POST on a fresh connection after losing
        // the reply. Only an exact receipt match may prompt read-back.
        if !request.recover {
            return Ok((
                StatusCode::CONFLICT,
                [("x-klinx-selection", "replayed")],
                Json(Error::StaleInputs),
            )
                .into_response());
        }
        Operation::Recover
    } else {
        Operation::Select(request.path, request_id)
    };
    browse(
        host,
        headers,
        Catalog {
            workspace: current.document.workspace.clone(),
            git_ref: request.git_ref,
        },
        op,
    )
    .await
    .map(IntoResponse::into_response)
}

pub(super) fn catalog(
    host: &Host,
    checkout: &Checkout,
) -> std::result::Result<Arc<[WorkspacePath]>, Error> {
    let Some(remote) = &checkout.remote else {
        return Ok(checkout.pipelines.clone());
    };
    let git = checkout.git.as_ref().ok_or(Error::Forbidden)?;
    git.verify_hosted_origin(remote.transport(host)?)
        .map_err(|_| Error::Forbidden)?;
    let paths: Vec<_> = git
        .tracked_yaml_paths_in(remote.workspace_folder.as_ref().map(WorkspacePath::as_str))
        .map_err(|_| Error::Unavailable)?
        .into_iter()
        .filter_map(|path| WorkspacePath::try_from(path).ok())
        .filter(|path| github::checkout::in_folder(remote.workspace_folder.as_ref(), path))
        .collect();
    if !paths.contains(&checkout.document.path) {
        return Err(Error::StaleInputs);
    }
    Ok(paths.into())
}

fn authorized_catalog(
    host: &Host,
    headers: &HeaderMap,
    workspace: &WorkspaceId,
) -> Result<Arc<Checkout>> {
    let checkout = host.checkout(headers)?;
    if &checkout.document.workspace != workspace
        || (checkout.remote.is_none()
            && checkout.pipelines.len() < 2
            && checkout.creatable.is_empty()
            && checkout.channels.is_none())
    {
        return Err(Error::Forbidden.into());
    }
    Ok(checkout)
}

async fn browse(
    host: App,
    headers: HeaderMap,
    request: Catalog,
    op: Operation,
) -> Result<Json<Value>> {
    let key = host.key(&headers).ok_or(Error::Unauthenticated)?;
    let checkout = authorized_catalog(&host, &headers, &request.workspace)?;
    let role = host.role(&headers)?;
    let permit = host
        .searches
        .clone()
        .try_acquire_owned()
        .map_err(|_| Error::Unavailable)?;
    // A watcher can briefly hold the checkout while sampling HEAD. Wait
    // before checking the grant and reading the catalog. Never replay a
    // selection or release the guard during a detached blocking scan.
    let guard = github::actions::review_lock(&checkout).await?;
    let active = github::checkout::accessible(&host, &headers).await?;
    if !Arc::ptr_eq(&active, &checkout) {
        return Err(Error::StaleInputs.into());
    }
    let app = host.clone();
    let (_guard, data, next) = tokio::task::spawn_blocking(move || {
        let _permit = permit;
        if github::actions::reference(&active)? != request.git_ref {
            return Err(Error::StaleInputs);
        }
        let mut paths = catalog(&app, &active)?;
        let mut available = Vec::new();
        if active.remote.is_none() && !active.creatable.is_empty() {
            let mut saved = paths.to_vec();
            for path in active.creatable.iter() {
                let id = DocumentId {
                    workspace: request.workspace.clone(),
                    path: path.clone(),
                };
                match active.store.vacant(&id) {
                    Ok(true) if role == Role::Editor => available.push(path),
                    Ok(false) => saved.push(path.clone()),
                    // Unavailable destinations must not hide the rest of the catalog.
                    _ => {}
                }
            }
            paths = saved.into();
        }
        // Narrow the authorized catalog before either search spends its scan budget.
        if let Operation::Search(_, filter, _) | Operation::Stages(_, filter) = &op
            && !filter.is_empty()
        {
            paths = paths
                .iter()
                .filter(|path| path.as_str().to_lowercase().contains(filter))
                .cloned()
                .collect();
        }
        let (data, next) = match op {
            Operation::SchemaUses(requested) => {
                if requested.iter().any(|path| !paths.contains(path)) {
                    return Err(Error::Forbidden);
                }
                let _slot = app.compilers.clone().try_acquire_owned().map_err(|_| Error::Unavailable)?;
                let folder = active.remote.as_ref().and_then(|remote| remote.workspace_folder.as_ref());
                let targets = schema_targets(folder, &requested)?;
                let batch = scan_sources(&active, &paths, 0)?;
                let result = compile::stages::find_schema_uses(targets, batch.sources).map_err(|_| Error::Unavailable)?;
                let mut uses = Vec::new();
                for (schema, file) in result.pairs {
                    let schema = requested.get(schema).ok_or(Error::Unavailable)?;
                    let (document, _) = batch.identities.get(file).ok_or(Error::Unavailable)?;
                    uses.push(json!({"schema":schema,"pipeline":document.path}));
                }
                (json!({"document":active.document,"uses":uses,"partial":batch.partial || result.partial}), None)
            }
            Operation::SchemaCheck(path, draft, changed, renames) => {
                if !paths.contains(&path)
                    || changed.iter().any(|one| !paths.contains(&one.path))
                {
                    return Err(Error::Forbidden);
                }
                let _slot = app
                    .compilers
                    .clone()
                    .try_acquire_owned()
                    .map_err(|_| Error::Unavailable)?;
                let folder = active
                    .remote
                    .as_ref()
                    .and_then(|remote| remote.workspace_folder.as_ref());
                let mut saved = std::collections::BTreeMap::new();
                let mut remaining = 512 * 1024usize;
                let mut partial = false;
                for path in paths.iter().filter(|path| schema_path(path)) {
                    let id = DocumentId {
                        workspace: request.workspace.clone(),
                        path: path.clone(),
                    };
                    let text = active.store.read(&id).map(|found| found.text);
                    match text.ok().filter(|text| text.len() <= remaining) {
                        Some(text) => {
                            remaining -= text.len();
                            let name = schema_targets(folder, std::slice::from_ref(path))?;
                            saved.extend(name.into_iter().map(|name| (name, text.clone())));
                        }
                        None => partial = true,
                    }
                }
                let target = schema_targets(folder, std::slice::from_ref(&path))?.remove(0);
                let mut size = 0;
                for one in &changed {
                    let text = serde_json::to_vec(&one.text).map_err(|_| Error::Unavailable)?;
                    size += text.len() + 32;
                }
                let batch = scan_sources(&active, &paths, size)?;
                let drafts = changed
                    .into_iter()
                    .filter_map(|one| {
                        let mut all = batch.identities.iter();
                        Some((all.position(|(id, _)| id.path == one.path)?, one.text))
                    })
                    .collect();
                // The worker takes the texts. The reply needs those it names.
                let texts = batch.sources.clone();
                let check = compile::stages::SchemaCheck {
                    target,
                    draft,
                    saved,
                    sources: batch.sources,
                    drafts,
                    renames,
                };
                let found =
                    compile::stages::check_schema(check).map_err(|_| Error::Unavailable)?;
                let mut uses = Vec::new();
                for one in found.uses {
                    let (document, hash) =
                        batch.identities.get(one.file).ok_or(Error::Unavailable)?;
                    let text = texts.get(one.file).ok_or(Error::Unavailable)?;
                    uses.push(json!({
                        "text": text, "hash": hash, "kept": one.kept,
                        "pipeline": document.path, "steps": one.steps,
                        "was": one.was, "now": one.now, "unchecked": one.unchecked,
                    }));
                }
                let partial = partial || batch.partial || found.partial;
                (
                    json!({"document": active.document, "problem": found.problem, "uses": uses, "partial": partial}),
                    None,
                )
            }
            Operation::Schemas(requested) => {
                if requested.iter().any(|path| !paths.contains(path)) {
                    return Err(Error::Forbidden);
                }
                let mut documents = Vec::new();
                let mut remaining = 512 * 1024;
                for path in requested {
                    let id = DocumentId {
                        workspace: request.workspace.clone(),
                        path,
                    };
                    if let Ok(saved) = active.store.read(&id)
                        && saved.text.len() <= remaining.min(128 * 1024)
                    {
                        remaining -= saved.text.len();
                        documents.push(saved);
                    }
                }
                (
                    json!({"document":active.document, "documents":documents}),
                    None,
                )
            }
            Operation::Contracts(requested) => {
                if requested.iter().any(|path| !paths.contains(path)) {
                    return Err(Error::Forbidden);
                }
                let mut documents = Vec::with_capacity(requested.len());
                let mut remaining = 1024 * 1024usize;
                for path in requested {
                    let saved = active.store.read(&DocumentId {
                        workspace: request.workspace.clone(),
                        path,
                    })?;
                    remaining = remaining
                        .checked_sub(saved.text.len())
                        .ok_or(Error::InvalidRequest)?;
                    documents.push(saved);
                }
                (json!(documents), None)
            }
            Operation::List => {
                let mut listing = json!({"workspace":request.workspace,"paths":paths.as_ref()});
                let (schemas, pipelines): (Vec<_>, Vec<_>) =
                    available.into_iter().partition(|path| schema_path(path));
                if !schemas.is_empty() {
                    listing["schema_starter"] = json!({
                        "paths": schemas, "id": starters::schema_id(),
                        "text": klinx_core::templates::SCHEMA_STARTER,
                    });
                }
                if !pipelines.is_empty() {
                    listing["creatable"] = json!(pipelines);
                    listing["templates"] = json!(starters::templates(&active)?);
                }
                (listing, None)
            }
            Operation::Search(query, _, all) => (matches_in(&active, &paths, &query, all), None),
            Operation::Stages(query, _) => {
                let _slot = app
                    .compilers
                    .clone()
                    .try_acquire_owned()
                    .map_err(|_| Error::Unavailable)?;
                (stages_in(&active, &paths, query)?, None)
            }
            Operation::Channels(query) => {
                let _slot = (app.compilers.clone())
                    .try_acquire_owned()
                    .map_err(|_| Error::Unavailable)?;
                let mut page = channels::list(&active, &query, &compile::channels::read)?;
                page["document"] = json!(active.document);
                (page, None)
            }
            Operation::Channel(id) => {
                let _slot = (app.compilers.clone())
                    .try_acquire_owned()
                    .map_err(|_| Error::Unavailable)?;
                let chosen = channels::select(&active, &id, &compile::channels::read)?;
                let mut about = channels::about(&active, &id, &compile::channels::read)?;
                about["inputs_revision"] = json!(chosen.revision());
                about["file"] = channels::own(&active, &chosen)?;
                about["document"] = json!(active.document);
                (about, None)
            }
            Operation::Recover => (opened_locked(&app, &active, role)?, None),
            Operation::Select(path, request_id) => {
                if !paths.contains(&path) {
                    return Err(Error::Forbidden);
                }
                let workspace = WorkspaceId(Uuid::new_v4().to_string());
                let next = Arc::new(Checkout {
                    store: active.store.rebind(workspace.clone())?,
                    owner: active.owner,
                    git: active.git.clone(),
                    remote: active.remote.clone(),
                    templates: active.templates.clone(),
                    creatable: active.creatable.clone(),
                    pipelines: active.pipelines.clone(),
                    channels: active.channels.clone(),
                    document: DocumentId { workspace, path },
                });
                let receipt = request_id.map(|request_id| Receipt {
                    request_id,
                    from: active.document.clone(),
                    git_ref: request.git_ref,
                });
                (opened_locked(&app, &next, role)?, Some((next, receipt)))
            }
        };
        Ok((guard, data, next))
    })
    .await
    .map_err(|_| Error::Unavailable)??;
    // A scan can outlive a grant. Hold the repository lock until the result
    // is authorized so another tab cannot move HEAD between check and switch.
    if !Arc::ptr_eq(
        &checkout,
        &github::checkout::accessible(&host, &headers).await?,
    ) {
        return Err(Error::StaleInputs.into());
    }
    if let Some((next, receipt)) = next {
        let mut sessions = host.sessions.lock().map_err(|_| Error::Unavailable)?;
        let session = sessions
            .get_mut(&key)
            .filter(|s| s.expires > Instant::now())
            .ok_or(Error::Unauthenticated)?;
        github::checkout::expire(session);
        if !Arc::ptr_eq(&checkout, &session.checkout) {
            return Err(Error::StaleInputs.into());
        }
        if next.remote.is_none() {
            session.home = next.clone();
        }
        session.expired_document = None;
        session.selection = receipt;
        session.checkout = next;
    }
    Ok(Json(data))
}

// Clinker resolves external source schemas against the workspace root.
fn schema_targets(
    folder: Option<&WorkspacePath>,
    requested: &[WorkspacePath],
) -> std::result::Result<Vec<String>, Error> {
    requested
        .iter()
        .map(|path| match folder {
            Some(base) => path
                .as_str()
                .strip_prefix(base.as_str())
                .and_then(|rest| rest.strip_prefix('/'))
                .map(str::to_owned)
                .ok_or(Error::Forbidden),
            None => Ok(path.as_str().to_owned()),
        })
        .collect()
}

struct ScanSources {
    identities: Vec<(DocumentId, klinx_api::ContentHash)>,
    sources: Vec<String>,
    partial: bool,
}

// Leave headroom for the query or selected schema names in the 8 MiB worker job,
// and for what else goes with it.
fn scan_sources(
    checkout: &Checkout,
    paths: &[WorkspacePath],
    besides: usize,
) -> std::result::Result<ScanSources, Error> {
    let workspace = &checkout.document.workspace;
    let mut identities = Vec::new();
    let mut sources = Vec::new();
    let mut remaining = (7 * 1024 * 1024usize).saturating_sub(besides);
    let mut partial = false;
    for path in paths {
        // A schema is a declaration document and has no pipeline stages.
        if schema_path(path) {
            continue;
        }
        if remaining == 0 {
            partial = true;
            break;
        }
        let document = DocumentId {
            workspace: workspace.clone(),
            path: path.clone(),
        };
        let Ok(saved) = checkout.store.read(&document) else {
            remaining = remaining.saturating_sub(1024 * 1024);
            partial = true;
            continue;
        };
        let bytes = serde_json::to_vec(&saved.text)
            .map_err(|_| Error::Unavailable)?
            .len()
            + 1;
        let Some(next) = remaining.checked_sub(bytes) else {
            partial = true;
            break;
        };
        remaining = next;
        sources.push(saved.text);
        identities.push((document, saved.hash));
    }
    Ok(ScanSources {
        identities,
        sources,
        partial,
    })
}

fn stages_in(
    checkout: &Checkout,
    paths: &[WorkspacePath],
    query: String,
) -> std::result::Result<Value, Error> {
    let workspace = &checkout.document.workspace;
    let ScanSources {
        identities,
        sources,
        partial,
    } = scan_sources(checkout, paths, 0)?;
    let result = compile::stages::search(query, sources).map_err(|_| Error::Unavailable)?;
    let mut hits = Vec::new();
    for hit in result.hits {
        let (document, hash) = identities.get(hit.file).ok_or(Error::Unavailable)?;
        hits.push(json!({"kind":"stage","document":document,"hash":hash,"stage":hit.stage,"stage_type":hit.stage_type,"detail":hit.detail}));
    }
    Ok(json!({"workspace":workspace,"hits":hits,"truncated":partial||result.truncated}))
}

struct TextSearch {
    needle: String,
    case_sensitive: bool,
    whole_word: bool,
}

impl TextSearch {
    fn new(needle: String, case_sensitive: bool, whole_word: bool) -> Self {
        Self {
            needle: if case_sensitive {
                needle
            } else {
                lowercase(&needle)
            },
            case_sensitive,
            whole_word,
        }
    }

    fn accepts(&self, line: &str, start: usize, end: usize) -> bool {
        let token = |ch: char| ch == '_' || ch.is_alphanumeric();
        !self.whole_word || (!line[..start].ends_with(token) && !line[end..].starts_with(token))
    }
}

fn lowercase(text: &str) -> String {
    text.chars().flat_map(char::to_lowercase).collect()
}

fn matches_in(
    checkout: &Checkout,
    paths: &[WorkspacePath],
    query: &TextSearch,
    all: bool,
) -> Value {
    let workspace = &checkout.document.workspace;
    let mut hits = Vec::new();
    let mut truncated = false;
    let mut folded = String::new();
    let mut offsets = Vec::new();
    let mut remaining: usize = 32 * 1024 * 1024;
    'files: for path in paths {
        let document = DocumentId {
            workspace: workspace.clone(),
            path: path.clone(),
        };
        if remaining == 0 {
            truncated = true;
            break;
        }
        let Ok(saved) = checkout.store.read(&document) else {
            // Invalid UTF-8 can cost a full file read.
            remaining = remaining.saturating_sub(1024 * 1024);
            truncated = true;
            continue;
        };
        if saved.text.len() > remaining {
            truncated = true;
            break;
        }
        remaining -= saved.text.len();
        for (i, line) in saved.text.lines().enumerate() {
            if line.len() > 2048 {
                // Never allocate a folded copy or an offset table for an oversized line.
                truncated |= !query.case_sensitive || line.contains(&query.needle);
                continue;
            }
            let direct = query.case_sensitive || line.is_ascii();
            let haystack = if query.case_sensitive {
                line
            } else {
                folded.clear();
                if direct {
                    folded.push_str(line);
                    folded.make_ascii_lowercase();
                } else {
                    // A scalar can change byte width or expand. Map only complete
                    // character boundaries back into the original source line.
                    offsets.clear();
                    for (index, ch) in line.char_indices() {
                        offsets.push((folded.len(), index));
                        folded.extend(ch.to_lowercase());
                    }
                    offsets.push((folded.len(), line.len()));
                }
                &folded
            };
            let original = |at| {
                if direct {
                    return Some(at);
                }
                offsets
                    .binary_search_by_key(&at, |&(pos, _)| pos)
                    .ok()
                    .map(|idx| offsets[idx].1)
            };
            let mut cursor = 0;
            while let Some(found) = haystack[cursor..].find(&query.needle) {
                let at = cursor + found;
                let limit = at + query.needle.len();
                // Rejected candidates may overlap a later whole word.
                cursor = haystack.ceil_char_boundary(at + 1);
                let (Some(start), Some(end)) = (original(at), original(limit)) else {
                    continue;
                };
                if !query.accepts(line, start, end) {
                    continue;
                }
                cursor = limit;
                if hits.len() == 100 {
                    truncated = true;
                    break 'files;
                }
                hits.push(SearchHit::Text {
                    document: document.clone(),
                    line: (i + 1) as u32,
                    content: line.to_owned(),
                    start_byte: start as u32,
                    end_byte: end as u32,
                });
                if !all {
                    break;
                }
            }
        }
    }
    json!({"workspace":workspace,"hits":hits,"truncated":truncated})
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn search_reports_partial_scans_and_limits_matching_lines() {
        let root = std::env::temp_dir().join(Uuid::new_v4().to_string());
        fs::create_dir(&root).unwrap();
        let workspace = WorkspaceId("search".into());
        let path = WorkspacePath::try_from("example.yml").unwrap();
        let checkout = Checkout {
            store: Storage::open(&root, workspace.clone()).unwrap(),
            git: None,
            owner: None,
            remote: None,
            templates: Arc::default(),
            creatable: Arc::default(),
            pipelines: Arc::default(),
            channels: None,
            document: DocumentId {
                workspace,
                path: path.clone(),
            },
        };
        let file = root.join(path.as_str());
        let exact = TextSearch::new("match".into(), true, false);
        fs::write(&file, "match ".repeat(101)).unwrap();
        let result = matches_in(&checkout, std::slice::from_ref(&path), &exact, true);
        assert_eq!(result["hits"].as_array().unwrap().len(), 100);
        assert_eq!(result["truncated"], true);
        fs::write(&file, "match\n".repeat(101)).unwrap();
        let result = matches_in(&checkout, std::slice::from_ref(&path), &exact, false);
        assert_eq!(result["hits"].as_array().unwrap().len(), 100);
        assert_eq!(result["truncated"], true);
        fs::write(&file, format!("{}match\nmatch", "x".repeat(2048))).unwrap();
        let result = matches_in(&checkout, std::slice::from_ref(&path), &exact, false);
        assert_eq!(result["hits"][0]["line"], 2);
        assert_eq!(result["truncated"], true);

        // A large repository can contain many unreadable entries. A failed
        // read consumes a full file allowance and cannot bypass the scan cap.
        let mut paths: Vec<_> = (0..32)
            .map(|i| WorkspacePath::try_from(format!("{i}.yaml")).unwrap())
            .collect();
        paths.push(path);
        let result = matches_in(&checkout, &paths, &exact, false);
        assert_eq!(result["hits"], json!([]));
        assert_eq!(result["truncated"], true);
        fs::remove_file(file).unwrap();
        fs::remove_dir(root).unwrap();
    }
}
