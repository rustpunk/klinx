//! Trusted desktop checkout adapter. Local writers share one compare-and-replace
//! lock. Path checks here assume no hostile concurrent changes to the directory
//! tree. The hosted backend needs capability handles and explicit session checks.

use klinx_git::GitOps;
use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use tokio::sync::Notify;

use klinx_api::{
    CompileOutcome, CompileRequest, CompileResponse, ContentHash, Diagnostic, Document, DocumentId,
    Entry, EntryKind, EventBatch, EventRequest, FileChange, GitRequest, GitResponse, ListRequest,
    Query, SavedDocument, SearchHit, SearchRequest, Severity, WorkspaceBackend, WorkspaceError,
    WorkspaceId, WorkspacePath, WriteCondition, WriteRequest,
};
use klinx_core::pipeline_view::{
    PipelineView, derive_resolved_pipeline_view,
    layout_model::{CanvasLayoutEngine, apply_canvas_layout},
};
use uuid::Uuid;

pub(crate) mod branches;
mod catalogs;
pub(crate) mod native_plan;
mod snapshots;
use crate::{fs_watcher, search};
use native_plan::compile_active;

static LOCAL_WRITER: Mutex<()> = Mutex::new(());

struct Subscription {
    watcher: fs_watcher::Watch,
    cursor: String,
}

/// The desktop selects this location independently of workspace requests.
/// Looking up the previous session must not create application data.
pub(crate) struct SettingsRoot(PathBuf);

impl SettingsRoot {
    pub(crate) fn desktop() -> Option<Self> {
        dirs::data_dir().map(|directory| Self(directory.join("klinx")))
    }

    #[cfg(test)]
    pub(crate) fn fixture(directory: PathBuf) -> Self {
        Self(directory)
    }

    pub(crate) fn open(&self) -> Result<LocalBackend, WorkspaceError> {
        LocalBackend::open(&self.0)
    }

    pub(crate) fn open_for_write(&self) -> Result<LocalBackend, WorkspaceError> {
        fs::create_dir_all(&self.0).map_err(io_error)?;
        self.open()
    }
}

/// A local desktop user selects the root outside the workspace protocol.
pub(crate) struct LocalBackend {
    root: PathBuf,
    selected_root: PathBuf,
    id: WorkspaceId,
    subscription: Mutex<Option<Subscription>>,
    wake: Arc<Notify>,
    git_metadata: Vec<PathBuf>,
}

fn io_error(error: io::Error) -> WorkspaceError {
    match error.kind() {
        io::ErrorKind::NotFound => WorkspaceError::NotFound,
        io::ErrorKind::PermissionDenied => WorkspaceError::Forbidden,
        _ => WorkspaceError::Unavailable,
    }
}

fn hash(text: &str) -> ContentHash {
    ContentHash(blake3::hash(text.as_bytes()).to_hex().to_string())
}

fn workspace_path(relative: &Path) -> Result<WorkspacePath, WorkspaceError> {
    let value = relative.to_str().ok_or(WorkspaceError::InvalidPath)?;
    #[cfg(windows)]
    let value = value.replace('\\', "/");
    #[cfg(windows)]
    let value = value.as_str();
    WorkspacePath::try_from(value)
}

impl LocalBackend {
    /// Root selection precedes the workspace protocol and is desktop-only.
    pub(crate) fn pick_root() -> Option<PathBuf> {
        rfd::FileDialog::new()
            .set_title("Open Workspace")
            .pick_folder()
    }

    /// Show a native "Open File" dialog filtered to YAML files.
    ///
    /// Returns `None` if the user cancels.
    pub(crate) fn open_file_dialog(starting_dir: Option<&Path>) -> Option<PathBuf> {
        let mut dialog = rfd::FileDialog::new()
            .add_filter("Pipeline YAML", &["yaml", "yml"])
            .set_title("Open Pipeline");

        if let Some(dir) = starting_dir {
            dialog = dialog.set_directory(dir);
        }

        dialog.pick_file()
    }

    /// Show a native "Save As" dialog filtered to YAML files.
    ///
    /// Returns `None` if the user cancels.
    pub(crate) fn save_file_dialog(
        suggested_name: &str,
        starting_dir: Option<&Path>,
    ) -> Option<PathBuf> {
        let mut dialog = rfd::FileDialog::new()
            .add_filter("Pipeline YAML", &["yaml", "yml"])
            .set_title("Save Pipeline As")
            .set_file_name(suggested_name);

        if let Some(dir) = starting_dir {
            dialog = dialog.set_directory(dir);
        }

        dialog.save_file()
    }

    /// Preserve the nearest marker even if its manifest cannot be read.
    /// Falling through to a parent could silently change the selected workspace.
    pub(crate) fn discover_root(path: &Path) -> Option<PathBuf> {
        let dir = if path.is_file() { path.parent()? } else { path };
        dir.ancestors()
            .take(10)
            .find(|candidate| candidate.join("kiln.toml").exists())
            .map(Path::to_path_buf)
    }

    pub(crate) fn open(root: &Path) -> Result<Self, WorkspaceError> {
        let selected_root = std::path::absolute(root).map_err(io_error)?;
        let root = root.canonicalize().map_err(io_error)?;
        if !root.is_dir() {
            return Err(WorkspaceError::InvalidPath);
        }
        let key = blake3::hash(root.as_os_str().as_encoded_bytes())
            .to_hex()
            .to_string();
        Ok(Self {
            root,
            selected_root,
            id: WorkspaceId(key),
            subscription: Mutex::default(),
            wake: Arc::default(),
            git_metadata: Vec::new(),
        })
    }

    /// Only the trusted desktop status monitor observes repository metadata
    /// outside a selected subdirectory. No document access is granted there.
    pub(crate) fn open_monitor(root: &Path) -> Result<Self, WorkspaceError> {
        let mut backend = Self::open(root)?;
        if let Some(dirs) = klinx_git::GitCliOps::discover(&backend.root)
            .ok()
            .and_then(|ops| ops.desktop_metadata_dirs())
        {
            for dir in dirs {
                if !dir.starts_with(&backend.root) && !backend.git_metadata.contains(&dir) {
                    backend.git_metadata.push(dir);
                }
            }
        }
        Ok(backend)
    }

    /// Wait without polling. The subscription is installed by the first events call.
    pub(crate) async fn notified(&self) {
        self.wake.notified().await;
    }

    /// Desktop workspaces can be nested inside the user's checkout. Keep this
    /// native read separate from repository-root-only protocol operations.
    pub(crate) fn desktop_status(&self) -> Option<klinx_git::RepoStatus> {
        self.authorize(&self.id).ok()?;
        klinx_git::GitCliOps::discover(&self.root)
            .ok()?
            .status()
            .ok()
    }

    pub(crate) fn workspace_id(&self) -> &WorkspaceId {
        &self.id
    }

    pub(crate) fn document_id(&self, path: &Path) -> Result<DocumentId, WorkspaceError> {
        let relative = if path.is_absolute() {
            path.strip_prefix(&self.root)
                .or_else(|_| path.strip_prefix(&self.selected_root))
                .map_err(|_| WorkspaceError::Forbidden)?
        } else {
            path
        };
        Ok(DocumentId {
            workspace: self.workspace_id().clone(),
            path: workspace_path(relative)?,
        })
    }

    fn authorize(&self, id: &WorkspaceId) -> Result<(), WorkspaceError> {
        if id != &self.id || self.root.canonicalize().map_err(io_error)? != self.root {
            return Err(WorkspaceError::Forbidden);
        }
        Ok(())
    }

    // A missing final component is valid for creating a file or compiling an
    // unsaved document. Directory components must already exist.
    fn resolve(&self, path: &WorkspacePath) -> Result<PathBuf, WorkspaceError> {
        let mut result = self.root.clone();
        let mut parts = path.as_str().split('/').peekable();
        while let Some(part) = parts.next() {
            result.push(part);
            match result.symlink_metadata() {
                Ok(meta) if meta.is_symlink() => return Err(WorkspaceError::Forbidden),
                Ok(meta) if meta.is_file() && parts.peek().is_none() => {}
                Ok(meta) if meta.is_dir() => {}
                Ok(_) => return Err(WorkspaceError::InvalidPath),
                Err(e) if parts.peek().is_none() && e.kind() == io::ErrorKind::NotFound => {}
                Err(e) => return Err(io_error(e)),
            }
        }
        Ok(result)
    }

    /// Invalidate pending compiles on a dependency edit, rename or removal.
    /// Deliberately conservative while the engine does not provide a read set.
    pub(crate) fn inputs_revision(&self) -> Result<String, WorkspaceError> {
        self.authorize(&self.id)?;
        let mut hash = blake3::Hasher::new();
        let mut buffer = [0; 8192];
        let mut pending = vec![self.root.clone()];
        while let Some(dir) = pending.pop() {
            let mut entries = fs::read_dir(dir)
                .map_err(io_error)?
                .collect::<Result<Vec<_>, _>>()
                .map_err(io_error)?;
            entries.sort_by_key(|entry| entry.file_name());
            for entry in entries {
                if entry.file_name().eq_ignore_ascii_case(".git") {
                    continue;
                }
                let kind = entry.file_type().map_err(io_error)?;
                if kind.is_symlink() {
                    return Err(WorkspaceError::Forbidden);
                }
                let path = entry.path();
                if kind.is_dir() {
                    pending.push(path);
                } else if kind.is_file()
                    && matches!(
                        path.extension().and_then(|ext| ext.to_str()),
                        Some("yaml" | "yml" | "toml" | "cxl")
                    )
                {
                    let id = self.document_id(&path)?;
                    hash.update(id.path.as_str().as_bytes());
                    hash.update(&[0]);
                    let mut content = blake3::Hasher::new();
                    let mut file = File::open(path).map_err(io_error)?;
                    loop {
                        let count = file.read(&mut buffer).map_err(io_error)?;
                        if count == 0 {
                            break;
                        }
                        content.update(&buffer[..count]);
                    }
                    hash.update(content.finalize().as_bytes());
                }
            }
        }
        Ok(hash.finalize().to_hex().to_string())
    }
}

impl WorkspaceBackend for LocalBackend {
    type View = PipelineView;

    fn read(&self, id: &DocumentId) -> Result<Document, WorkspaceError> {
        self.authorize(&id.workspace)?;
        let path = self.resolve(&id.path)?;
        let text = fs::read_to_string(path).map_err(io_error)?;
        Ok(Document {
            id: id.clone(),
            hash: hash(&text),
            text,
        })
    }

    fn write(&self, request: &WriteRequest) -> Result<SavedDocument, WorkspaceError> {
        let id = &request.document;
        self.authorize(&id.workspace)?;
        let _guard = LOCAL_WRITER
            .lock()
            .map_err(|_| WorkspaceError::Unavailable)?;
        let path = self.resolve(&id.path)?;
        let check = || match self.read(id) {
            Ok(file) => request.expected.check(Some(&file.hash)),
            Err(WorkspaceError::NotFound) => request.expected.check(None),
            Err(e) => Err(e),
        };
        check()?;
        let tmp = path.with_file_name(format!(".klinx-{}.tmp", Uuid::new_v4()));
        let mut file = File::create_new(&tmp).map_err(io_error)?;
        let replace = || -> Result<(), WorkspaceError> {
            if matches!(request.expected, WriteCondition::Match(_)) {
                let permissions = fs::metadata(&path).map_err(io_error)?.permissions();
                if permissions.readonly() {
                    return Err(WorkspaceError::Forbidden);
                }
                file.set_permissions(permissions).map_err(io_error)?;
            }
            file.write_all(request.text.as_bytes()).map_err(io_error)?;
            file.sync_all().map_err(io_error)?;
            drop(file);
            check()?;
            match request.expected {
                WriteCondition::Match(_) => fs::rename(&tmp, &path).map_err(io_error),
                WriteCondition::Create => fs::hard_link(&tmp, &path).map_err(|e| {
                    if e.kind() == io::ErrorKind::AlreadyExists {
                        WorkspaceError::Conflict {
                            current: self.read(id).ok().map(|file| file.hash),
                        }
                    } else {
                        io_error(e)
                    }
                }),
            }
        };
        let result = replace();
        if result.is_err() || request.expected == WriteCondition::Create {
            let _ = fs::remove_file(tmp);
        }
        result?;
        Ok(SavedDocument {
            document: id.clone(),
            hash: hash(&request.text),
        })
    }

    fn list(&self, request: &ListRequest) -> Result<Vec<Entry>, WorkspaceError> {
        self.authorize(&request.workspace)?;
        let root = match &request.directory {
            Some(path) => self.resolve(path)?,
            None => self.root.clone(),
        };
        let mut result = Vec::new();
        for entry in fs::read_dir(root).map_err(io_error)? {
            let entry = entry.map_err(io_error)?;
            if entry.file_name().eq_ignore_ascii_case(".git") {
                continue;
            }
            let kind = entry.file_type().map_err(io_error)?;
            if kind.is_dir() || kind.is_file() {
                let document = match self.document_id(&entry.path()) {
                    // One non-UTF-8 or non-portable name must not hide its siblings.
                    Err(WorkspaceError::InvalidPath) => continue,
                    other => other?,
                };
                result.push(Entry {
                    path: document.path,
                    kind: if kind.is_dir() {
                        EntryKind::Directory
                    } else {
                        EntryKind::File
                    },
                });
            }
        }
        result.sort_by(|a, b| a.path.as_str().cmp(b.path.as_str()));
        Ok(result)
    }

    fn git(&self, request: &GitRequest) -> Result<GitResponse, WorkspaceError> {
        self.authorize(&request.workspace)?;
        let ops =
            klinx_git::GitCliOps::discover(&self.root).map_err(|_| WorkspaceError::NotFound)?;
        // GitOps uses repository-relative paths, even for a nested workspace.
        if ops.root().canonicalize().map_err(io_error)? != self.root {
            return Err(WorkspaceError::Forbidden);
        }
        crate::local_git::execute(&ops, &request.operation)
    }

    fn events(&self, request: &EventRequest) -> Result<EventBatch, WorkspaceError> {
        self.authorize(&request.workspace)?;
        let mut subscription = self
            .subscription
            .lock()
            .map_err(|_| WorkspaceError::Unavailable)?;
        if subscription.is_none() {
            let watcher =
                fs_watcher::Watch::start(&self.root, &self.git_metadata, self.wake.clone())
                    .map_err(|_| WorkspaceError::Unavailable)?;
            *subscription = Some(Subscription {
                watcher,
                cursor: Uuid::new_v4().to_string(),
            });
        }
        let monitor = subscription.as_mut().ok_or(WorkspaceError::Unavailable)?;
        let mut changes = Vec::new();
        let stale = request
            .after
            .as_ref()
            .is_some_and(|cursor| cursor != &monitor.cursor);
        let batch = monitor.watcher.drain().ok_or(WorkspaceError::Unavailable)?;
        if batch.rescan || stale {
            changes = vec![FileChange::Rescan];
        } else {
            for path in batch.paths {
                let Ok(id) = self.document_id(&path) else {
                    changes = vec![FileChange::Rescan];
                    break;
                };
                match self
                    .resolve(&id.path)
                    .and_then(|path| path.try_exists().map_err(io_error))
                {
                    Ok(true) => changes.push(FileChange::Changed { path: id.path }),
                    Ok(false) => changes.push(FileChange::Removed { path: id.path }),
                    Err(_) => {
                        changes = vec![FileChange::Rescan];
                        break;
                    }
                }
            }
        }
        if !changes.is_empty() {
            monitor.cursor = Uuid::new_v4().to_string();
        }
        Ok(EventBatch {
            workspace: self.id.clone(),
            cursor: monitor.cursor.clone(),
            changes,
        })
    }

    fn search(&self, request: &SearchRequest) -> Result<Vec<SearchHit>, WorkspaceError> {
        self.authorize(&request.workspace)?;
        let mut hits = Vec::new();
        match &request.query {
            Query::Text {
                query,
                regex,
                case_sensitive,
                whole_word,
            } => {
                let options = search::TextSearchOptions {
                    regex: *regex,
                    case_sensitive: *case_sensitive,
                    whole_word: *whole_word,
                };
                for result in search::checked_text_search(&self.root, query, &options)
                    .ok_or(WorkspaceError::InvalidRequest)?
                {
                    let document = match self.document_id(&result.abs_path) {
                        Err(WorkspaceError::InvalidPath) => continue,
                        result => result?,
                    };
                    for item in result.matches {
                        let number =
                            |n: usize| u32::try_from(n).map_err(|_| WorkspaceError::Unavailable);
                        hits.push(SearchHit::Text {
                            document: document.clone(),
                            line: number(item.line)?,
                            content: item.content,
                            start_byte: number(item.match_start)?,
                            end_byte: number(item.match_end)?,
                        });
                    }
                }
            }
            Query::Structural { query } => {
                let tags = search::parse_structural_query(query);
                for item in search::structural_search(&self.root, &tags) {
                    let document = match self.document_id(Path::new(&item.pipeline_path)) {
                        Err(WorkspaceError::InvalidPath) => continue,
                        result => result?,
                    };
                    hits.push(SearchHit::Stage {
                        document,
                        stage: item.stage_name,
                        stage_type: item.stage_type,
                        detail: item.matched_detail,
                    });
                }
            }
        }
        Ok(hits)
    }

    fn compile(
        &self,
        request: &CompileRequest,
    ) -> Result<CompileResponse<PipelineView>, WorkspaceError> {
        let identity = &request.identity;
        self.authorize(&identity.document.workspace)?;
        self.resolve(&identity.document.path)?;
        // The current desktop compiler has no channel parameter. Never claim
        // that base results were obtained by resolving an overlay.
        if identity.channel.is_some() || identity.draft_revision.is_empty() {
            return Err(WorkspaceError::InvalidRequest);
        }
        if identity.inputs_revision != self.inputs_revision()? {
            return Err(WorkspaceError::StaleInputs);
        }
        let mut diagnostics = Vec::new();
        let mut error = |message| {
            diagnostics.push(Diagnostic {
                message,
                severity: Severity::Error,
                range: None,
            })
        };
        let outcome = match crate::sync::parse_yaml(&request.text) {
            Ok(config) => {
                if config.pipeline.name != identity.target {
                    return Err(WorkspaceError::InvalidRequest);
                }
                let directory = Path::new(identity.document.path.as_str())
                    .parent()
                    .ok_or(WorkspaceError::InvalidPath)?;
                let result = compile_active(&config, &self.root, directory.to_path_buf());
                for diagnostic in result.diagnostics {
                    error(format!("{} {}", diagnostic.code, diagnostic.message));
                }
                let graph = result.plan.map(|plan| {
                    let mut view = derive_resolved_pipeline_view(&plan);
                    // CXL support sets have no guaranteed iteration order.
                    // Stabilize edges before assigning the parallel path array.
                    view.field_edges.sort_by(|a, b| {
                        a.to_node
                            .cmp(&b.to_node)
                            .then_with(|| a.to_field.cmp(&b.to_field))
                            .then_with(|| a.from_node.cmp(&b.from_node))
                            .then_with(|| a.from_field.cmp(&b.from_field))
                            .then_with(|| (a.kind as u8).cmp(&(b.kind as u8)))
                    });
                    apply_canvas_layout(view, CanvasLayoutEngine::PortAwareSugiyama).view
                });
                match graph {
                    Some(view) if diagnostics.is_empty() => CompileOutcome::Resolved(view),
                    Some(view) => CompileOutcome::Partial(view),
                    None => CompileOutcome::Rejected,
                }
            }
            Err(messages) => {
                for message in messages {
                    error(message);
                }
                CompileOutcome::Rejected
            }
        };
        if identity.inputs_revision != self.inputs_revision()? {
            return Err(WorkspaceError::StaleInputs);
        }
        Ok(CompileResponse {
            schema_version: klinx_api::CompileSchema::V1,
            identity: identity.clone(),
            draft_hash: hash(&request.text),
            engine_revision: engine_revision()?,
            outcome,
            diagnostics,
        })
    }
}

// Read the same pin as Cargo instead of maintaining a second revision constant.
fn engine_revision() -> Result<String, WorkspaceError> {
    static REVISION: std::sync::OnceLock<Option<String>> = std::sync::OnceLock::new();
    REVISION
        .get_or_init(|| {
            let manifest: toml::Value = toml::from_str(include_str!("../../../Cargo.toml")).ok()?;
            Some(
                manifest
                    .get("workspace")?
                    .get("dependencies")?
                    .get("clinker-plan")?
                    .get("rev")?
                    .as_str()?
                    .to_owned(),
            )
        })
        .clone()
        .ok_or(WorkspaceError::Unavailable)
}

#[cfg(test)]
mod tests {
    use super::*;
    use klinx_api::{CompileIdentity, GitOperation};

    struct Fixture(PathBuf);

    impl Fixture {
        fn create() -> Self {
            let root = std::env::temp_dir().join(format!("klinx-backend-{}", Uuid::new_v4()));
            fs::create_dir(&root).unwrap();
            Self(root.canonicalize().unwrap())
        }

        fn open(&self) -> LocalBackend {
            LocalBackend::open(&self.0).unwrap()
        }
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn desktop_channel_catalog_tracks_custom_roots_and_direct_overlays_only() {
        let fixture = Fixture::create();
        let backend = fixture.open();
        let root = &backend.root;
        assert!(backend.desktop_channels().is_none());
        let manifest = root.join("clinker.toml");
        fs::write(&manifest, "[workspace]\n[channel]\nroot = 'tenants'\n").unwrap();
        let tenant = root.join("tenants/south");
        fs::create_dir_all(tenant.join("nested")).unwrap();
        fs::write(
            tenant.join("channel.cfg.yaml"),
            "channel:\n  name: south\n  targets: [orders]\n",
        )
        .unwrap();
        for file in [
            "orders.channel.yaml",
            "ignored.yaml",
            "nested/extra.channel.yaml",
        ] {
            fs::write(tenant.join(file), "").unwrap();
        }
        let channels = backend.desktop_channels().unwrap();
        assert_eq!(channels.len(), 1);
        assert_eq!(channels[0].id, "south");
        assert_eq!(channels[0].dir, tenant);
        assert_eq!(
            channels[0].files,
            [
                tenant.join("channel.cfg.yaml"),
                tenant.join("orders.channel.yaml")
            ]
        );
        fs::write(&manifest, "[").unwrap();
        assert!(backend.desktop_channels().is_none());
    }

    #[test]
    fn desktop_schema_catalog_checks_unsaved_references_against_the_selected_workspace() {
        let fixture = Fixture::create();
        let backend = fixture.open();
        let root = &backend.root;
        fs::write(
            root.join("kiln.toml"),
            "[schema]\ndirectory = 'definitions'\n[pipelines]\ninclude = ['*.yaml']\n",
        )
        .unwrap();
        let folder = root.join("definitions");
        fs::create_dir(&folder).unwrap();
        let path = folder.join("orders.schema.yaml");
        fs::write(
            &path,
            "_schema:\n  name: orders\n  format: csv\nfields:\n  - name: id\n    type: int\n",
        )
        .unwrap();
        let pipeline = "pipeline:\n  name: orders\nnodes:\n  - type: source\n    name: orders\n    config:\n      name: orders\n      type: csv\n      path: ./orders.csv\n      schema: definitions/orders.schema.yaml\n";
        fs::write(root.join("orders.yaml"), pipeline).unwrap();
        let ws = crate::workspace::load_workspace(root).unwrap();
        let (index, errors) = ws.build_schema_index();
        assert!(errors.is_empty(), "{errors:?}");
        assert_eq!(
            index.schemas[&path].referencing_pipelines,
            [root.join("orders.yaml")]
        );
        let warnings = |text: &str| {
            LocalBackend::desktop_schema_warnings(
                &ws,
                &crate::sync::parse_yaml(text).unwrap(),
                &index,
            )
        };
        assert!(warnings(pipeline).is_empty());
        let missing = warnings(&pipeline.replace("orders.schema.yaml", "missing.schema.yaml"));
        assert_eq!(missing.len(), 1);
        assert!(missing[0].message.contains("missing.schema.yaml"));
        assert_eq!(
            fs::read_to_string(root.join("orders.yaml")).unwrap(),
            pipeline
        );
    }

    #[test]
    fn discovery_counts_the_starting_directory_and_stops_at_the_nearest_marker() {
        let dir = Fixture::create();
        fs::write(dir.0.join("kiln.toml"), "").unwrap();
        let ninth = dir.0.join("a/b/c/d/e/f/g/h/i");
        let tenth = ninth.join("j");
        fs::create_dir_all(&tenth).unwrap();
        let file = ninth.join("orders.yaml");
        fs::write(&file, "").unwrap();
        assert_eq!(LocalBackend::discover_root(&file).as_ref(), Some(&dir.0));
        assert_eq!(LocalBackend::discover_root(&tenth), None);
        fs::create_dir(ninth.join("kiln.toml")).unwrap();
        assert_eq!(LocalBackend::discover_root(&tenth), Some(ninth.clone()));
        assert!(crate::workspace::load_workspace(&ninth).is_none());
        assert_eq!(
            LocalBackend::discover_root(&ninth.join("new.yaml")),
            Some(ninth)
        );
    }

    #[cfg(unix)]
    #[test]
    fn listing_skips_unrepresentable_names_without_hiding_valid_entries() {
        use std::os::unix::ffi::OsStrExt;
        let dir = Fixture::create();
        let backend = dir.open();
        let root = dir.0.join("pipelines");
        fs::create_dir(&root).unwrap();
        fs::write(root.join(std::ffi::OsStr::from_bytes(b"bad-\xff.yaml")), "").unwrap();
        fs::create_dir(root.join("non:portable")).unwrap();
        fs::write(root.join("visible.yaml"), "").unwrap();
        let entries = backend
            .list(&ListRequest {
                workspace: backend.workspace_id().clone(),
                directory: Some(WorkspacePath::try_from("pipelines").unwrap()),
            })
            .unwrap();
        assert_eq!(
            entries,
            [Entry {
                path: WorkspacePath::try_from("pipelines/visible.yaml").unwrap(),
                kind: EntryKind::File,
            }]
        );
    }

    #[cfg(unix)]
    #[test]
    fn search_skips_nonportable_names_in_both_modes() {
        use std::os::unix::ffi::OsStrExt;
        let dir = Fixture::create();
        let backend = dir.open();
        let yaml = include_str!("../../../examples/pipelines/order_fulfillment.yaml");
        for name in [
            std::ffi::OsStr::from_bytes(b"bad-\xff.yaml"),
            std::ffi::OsStr::new("bad:name.yaml"),
            std::ffi::OsStr::new("visible.yaml"),
        ] {
            fs::write(dir.0.join(name), yaml).unwrap();
        }
        for query in [
            Query::Text {
                query: "name: order_fulfillment".into(),
                regex: false,
                case_sensitive: true,
                whole_word: false,
            },
            Query::Structural {
                query: "input:orders".into(),
            },
        ] {
            let hits = backend
                .search(&SearchRequest {
                    workspace: backend.workspace_id().clone(),
                    query,
                })
                .unwrap();
            assert_eq!(hits.len(), 1);
            let (SearchHit::Text { document, .. } | SearchHit::Stage { document, .. }) = &hits[0];
            assert_eq!(document.path.as_str(), "visible.yaml");
        }
    }

    #[test]
    fn desktop_file_operations_retain_external_changes_and_preserve_authored_bytes() {
        use crate::file_ops::{compute_hash, read_pipeline_file, write_pipeline_file};
        let dir = Fixture::create();
        fs::write(dir.0.join("kiln.toml"), "").unwrap();
        fs::create_dir(dir.0.join("pipelines")).unwrap();
        let path = dir.0.join("pipelines/one.yaml");
        let original = "# 🧪\r\nname: old\r\n";
        write_pipeline_file(&path, original, None).unwrap();
        let opened = read_pipeline_file(&path).unwrap();
        assert_eq!(opened, original);
        let hash = Some(compute_hash(&opened));
        fs::write(&path, "external").unwrap();
        assert!(write_pipeline_file(&path, "draft", hash).is_err());
        assert_eq!(fs::read_to_string(&path).unwrap(), "external");
        write_pipeline_file(&path, "draft", Some(compute_hash("external"))).unwrap();
        assert_eq!(read_pipeline_file(&path).unwrap(), "draft");
    }

    #[test]
    fn local_writers_check_the_same_saved_revision_across_instances() {
        let dir = Fixture::create();
        let backend = dir.open();
        let other = dir.open();
        let id = backend.document_id(&dir.0.join("orders.yaml")).unwrap();
        let create = WriteRequest {
            document: id.clone(),
            text: "# 🧪\r\nvalue: one\r\n".into(),
            expected: WriteCondition::Create,
        };
        let saved = backend.write(&create).unwrap();
        assert_eq!(backend.read(&id).unwrap().text, create.text);
        assert_eq!(
            other.write(&create),
            Err(WorkspaceError::Conflict {
                current: Some(saved.hash.clone())
            })
        );
        let mut update = WriteRequest {
            expected: WriteCondition::Match(saved.hash),
            text: "# 🧪\r\nvalue: two\r\n".into(),
            ..create
        };
        let current = backend.write(&update).unwrap();
        update.text = "stale".into();
        assert_eq!(
            other.write(&update),
            Err(WorkspaceError::Conflict {
                current: Some(current.hash)
            })
        );
        assert_eq!(
            fs::read(dir.0.join("orders.yaml")).unwrap(),
            "# 🧪\r\nvalue: two\r\n".as_bytes()
        );
        let entries = backend
            .list(&ListRequest {
                workspace: backend.workspace_id().clone(),
                directory: None,
            })
            .unwrap();
        assert_eq!(
            entries,
            [Entry {
                path: id.path.clone(),
                kind: EntryKind::File
            }]
        );
        let foreign = Fixture::create();
        assert_eq!(foreign.open().read(&id), Err(WorkspaceError::Forbidden));
        assert_eq!(
            backend.document_id(&foreign.0.join("orders.yaml")),
            Err(WorkspaceError::Forbidden)
        );
    }

    const BASELINE: &str = include_str!("../../../examples/pipelines/order_fulfillment.yaml");
    const DRAFT: &str = include_str!("../tests/fixtures/order_fulfillment.draft.yaml");

    fn compile_order_fulfillment(text: &str, revision: &str) -> CompileResponse<PipelineView> {
        let dir = Fixture::create();
        let path = dir.0.join("order_fulfillment.yaml");
        fs::write(&path, BASELINE).unwrap();
        let mut backend = dir.open();
        // Only this sample is present, and its checkout ID is independent of
        // the temporary directory selected by the test runner.
        backend.id = WorkspaceId("sample".into());
        let response = backend
            .compile(&CompileRequest {
                identity: CompileIdentity {
                    document: backend.document_id(&path).unwrap(),
                    draft_revision: revision.into(),
                    inputs_revision: backend.inputs_revision().unwrap(),
                    target: "order_fulfillment".into(),
                    channel: None,
                },
                text: text.into(),
            })
            .unwrap();
        assert_eq!(fs::read_to_string(path).unwrap(), BASELINE);
        assert_eq!(response.draft_hash, hash(text));
        response
    }

    fn order_fulfillment_response(text: &str, revision: &str) -> String {
        let response = compile_order_fulfillment(text, revision);
        assert!(
            response.diagnostics.is_empty(),
            "{:?}",
            response.diagnostics
        );
        assert!(matches!(response.outcome, CompileOutcome::Resolved(_)));
        let mut wire = serde_json::to_string(&response).unwrap();
        wire.push('\n');
        wire
    }

    #[test]
    fn browser_fixture_matches_native_order_fulfillment_compilation() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures");
        for (text, revision, name) in [
            (BASELINE, "sample-1", "order_fulfillment.json"),
            (DRAFT, "sample-2", "order_fulfillment.draft.json"),
        ] {
            let actual = order_fulfillment_response(text, revision);
            assert!(
                actual == order_fulfillment_response(text, revision),
                "non-deterministic native export"
            );
            let path = root.join(name);
            if std::env::var("KLINX_UPDATE_BROWSER_FIXTURE").as_deref() == Ok("1") {
                fs::write(&path, &actual).unwrap();
            }
            let saved = fs::read_to_string(path).unwrap();
            assert!(
                actual == saved,
                "Review the native graph before regenerating {name}"
            );
        }
    }

    #[test]
    fn order_fulfillment_missing_order_ref() {
        let invalid = BASELINE.replacen(
            concat!(
                r#"        emit order_ref = "ORD-" + order_id.to_string().pad_left(8, "0")"#,
                "\n"
            ),
            "",
            1,
        );
        assert_ne!(invalid, BASELINE);
        assert!(invalid.contains("emit order_ref = orders.order_ref"));
        let result = compile_order_fulfillment(&invalid, "missing-order-ref");
        assert!(matches!(result.outcome, CompileOutcome::Rejected));
        assert_eq!(result.diagnostics, [Diagnostic {
            severity: Severity::Error,
            message: r#"E308 combine "product_lookup" cxl body references unknown field `orders.order_ref`"#.into(),
            range: None,
        }]);
    }

    #[test]
    fn compile_wire_preserves_routed_graph_typed_lineage_and_authoring_identity() {
        use klinx_core::pipeline_view::FieldEdgeKind;
        let dir = Fixture::create();
        let backend = dir.open();
        let request = CompileRequest {
            identity: CompileIdentity {
                document: backend.document_id(Path::new("unsaved.yaml")).unwrap(),
                draft_revision: "draft-42".into(),
                inputs_revision: backend.inputs_revision().unwrap(),
                target: "customer_etl".into(),
                channel: None,
            },
            text: include_str!("../../../examples/pipelines/customer_etl.yaml").into(),
        };
        let response = backend.compile(&request).unwrap();
        let bytes = serde_json::to_vec(&response).unwrap();
        let decoded: CompileResponse<PipelineView> = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(decoded, response);
        // FieldEdge equality deliberately excludes precision annotations.
        assert_eq!(serde_json::to_vec(&decoded).unwrap(), bytes);
        assert!(decoded.is_current(
            &request.identity,
            &hash(&request.text),
            &engine_revision().unwrap()
        ));
        let CompileOutcome::Resolved(view) = &decoded.outcome else {
            panic!("unexpected diagnostics: {:?}", decoded.diagnostics);
        };
        assert_eq!(view.connection_paths.len(), view.connections.len());
        assert!(
            view.connection_paths
                .iter()
                .any(|path| path.points.len() >= 2)
        );
        assert_eq!(view.field_edge_paths.len(), view.field_edges.len());
        assert!(
            view.field_edge_paths
                .iter()
                .any(|path| path.points.len() >= 2)
        );
        assert!(
            view.field_edges
                .iter()
                .any(|edge| edge.kind == FieldEdgeKind::Passthrough)
        );
        assert!(view.field_edges.iter().any(|edge| {
            edge.kind == FieldEdgeKind::Derive
                && edge.from_field == "lifetime_value"
                && edge.to_field == "tier"
                && view.stages[edge.to_node]
                    .fields
                    .iter()
                    .any(|row| row.name == "tier" && row.ty.is_some())
        }));
        let mut wire: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(wire["schema_version"], "v1");
        assert_eq!(wire["outcome"]["state"], "resolved");
        assert!(
            wire["outcome"]["view"]["field_edges"]
                .as_array()
                .unwrap()
                .iter()
                .any(|edge| edge["kind"] == "derive"
                    && edge["precision"].is_string()
                    && edge["precision_reason"].is_string())
        );
        wire["schema_version"] = "v2".into();
        assert!(serde_json::from_value::<CompileResponse<PipelineView>>(wire).is_err());
    }

    #[test]
    fn local_compile_uses_unsaved_text_and_rejects_stale_inputs_and_unresolved_channels() {
        let dir = Fixture::create();
        let backend = dir.open();
        let path = dir.0.join("example.yaml");
        fs::write(&path, "# unchanged").unwrap();
        let mut request = CompileRequest {
            identity: CompileIdentity {
                document: backend.document_id(&path).unwrap(),
                draft_revision: "unsaved-1".into(),
                inputs_revision: backend.inputs_revision().unwrap(),
                target: "customer_etl".into(),
                channel: None,
            },
            text: include_str!("../../../examples/pipelines/customer_etl.yaml").into(),
        };
        let result = backend.compile(&request).unwrap();
        assert!(result.is_current(
            &request.identity,
            &hash(&request.text),
            &engine_revision().unwrap()
        ));
        let CompileOutcome::Resolved(view) = result.outcome else {
            panic!("unexpected diagnostics: {:?}", result.diagnostics);
        };
        assert!(view.stages.iter().any(|stage| stage.id == "final_flag"));
        assert_eq!(fs::read_to_string(&path).unwrap(), "# unchanged");

        request.identity.channel = Some("west".into());
        assert!(matches!(
            backend.compile(&request),
            Err(WorkspaceError::InvalidRequest)
        ));
        request.identity.channel = None;
        request.text = "pipeline: [".into();
        request.identity.draft_revision = "unsaved-2".into();
        let result = backend.compile(&request).unwrap();
        assert!(matches!(result.outcome, CompileOutcome::Rejected));
        assert!(!result.diagnostics.is_empty());
        fs::write(dir.0.join("other.comp.yaml"), "# changed").unwrap();
        assert!(matches!(
            backend.compile(&request),
            Err(WorkspaceError::StaleInputs)
        ));
    }

    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn workspace_events_wake_for_creation_and_removal_on_the_same_subscription() {
        let dir = Fixture::create();
        let backend = dir.open();
        let mut request = EventRequest {
            workspace: backend.workspace_id().clone(),
            after: None,
        };
        request.after = Some(backend.events(&request).unwrap().cursor);
        let file = dir.0.join("orders.yaml");
        let path = backend.document_id(&file).unwrap().path;
        for change in [
            FileChange::Changed { path: path.clone() },
            FileChange::Removed { path },
        ] {
            if matches!(change, FileChange::Changed { .. }) {
                fs::write(&file, "# order").unwrap();
            } else {
                fs::remove_file(&file).unwrap();
            }
            tokio::time::timeout(std::time::Duration::from_secs(5), async {
                loop {
                    backend.notified().await;
                    let batch = backend.events(&request).unwrap();
                    if !batch.changes.is_empty() {
                        assert_ne!(request.after.as_ref(), Some(&batch.cursor));
                        request.after = Some(batch.cursor);
                        if batch.changes.contains(&change) {
                            break;
                        }
                    }
                }
            })
            .await
            .expect("live workspace change");
        }
    }

    #[test]
    fn event_cursors_from_a_previous_subscription_invalidate_saved_evidence() {
        let dir = Fixture::create();
        let backend = dir.open();
        let mut request = EventRequest {
            workspace: backend.workspace_id().clone(),
            after: None,
        };
        let initial = backend.events(&request).unwrap();
        request.after = Some(initial.cursor);
        let reopened = dir.open();
        let batch = reopened.events(&request).unwrap();
        assert!(batch.changes.contains(&FileChange::Rescan));
        assert_ne!(Some(batch.cursor), request.after);
        let other = Fixture::create();
        assert_eq!(
            other.open().events(&request),
            Err(WorkspaceError::Forbidden)
        );
    }

    #[test]
    fn invalid_regex_is_distinct_from_no_matches() {
        let dir = Fixture::create();
        let backend = dir.open();
        let search = |query: &str| {
            backend.search(&SearchRequest {
                workspace: backend.workspace_id().clone(),
                query: Query::Text {
                    query: query.to_owned(),
                    regex: true,
                    case_sensitive: false,
                    whole_word: false,
                },
            })
        };
        assert_eq!(search("["), Err(WorkspaceError::InvalidRequest));
        assert_eq!(search("[a-z]"), Ok(Vec::new()));
    }

    fn fixture_git(root: &Path, args: &[&str]) {
        let output = std::process::Command::new("git")
            .args([
                "-c",
                "user.name=Fixture",
                "-c",
                "user.email=test@example.invalid",
                "-c",
                "commit.gpgsign=false",
            ])
            .args(args)
            .current_dir(root)
            .output()
            .unwrap();
        assert!(output.status.success(), "{:?}", output.stderr);
    }

    #[test]
    fn desktop_pr_checks_original_source_and_remote_before_dispatch() {
        use super::branches::BranchSource;
        use klinx_git::{PrParams, ProviderKind};
        let dir = Fixture::create();
        let root = &dir.0;
        let nested = root.join("pipelines");
        fs::create_dir(&nested).unwrap();
        let git = |args: &[&str]| fixture_git(root, args);
        git(&["init", "-q", "-b", "master"]);
        git(&["commit", "-qm", "base", "--allow-empty"]);
        git(&["checkout", "-qb", "feat/workflow"]);
        let source = BranchSource::capture(&nested, "feat/workflow").unwrap();
        let params = PrParams {
            source_branch: "feat/workflow".into(),
            target_branch: "main".into(),
            title: "Workflow".into(),
            body: String::new(),
            draft: true,
        };
        let no_origin = source.pull_request_source(&nested).unwrap();
        assert_eq!(no_origin.provider, ProviderKind::Unknown);
        assert!(no_origin.validate(&nested, &params).is_err());
        git(&[
            "remote",
            "add",
            "origin",
            "https://github.com/example/test.git",
        ]);
        let review = source.pull_request_source(&nested).unwrap();
        assert_eq!(review.target, "master");
        assert_eq!(review.provider, ProviderKind::GitHub);
        assert!(review.validate(&nested, &params).is_ok());
        assert!(review.validate(root, &params).is_err());
        assert!(
            review
                .validate(
                    &nested,
                    &PrParams {
                        title: " ".into(),
                        ..params.clone()
                    }
                )
                .is_err()
        );
        git(&[
            "remote",
            "set-url",
            "origin",
            "https://github.com/example/other.git",
        ]);
        assert!(review.validate(&nested, &params).is_err());
        let current = source.pull_request_source(&nested).unwrap();
        git(&["commit", "-qm", "advanced", "--allow-empty"]);
        assert!(current.validate(&nested, &params).is_err());
    }

    #[test]
    fn desktop_blame_checks_nested_file_bytes_and_repeated_authors() {
        use super::branches::BranchSource;
        use crate::file_ops::compute_hash;
        let dir = Fixture::create();
        let root = &dir.0;
        let nested = root.join("pipelines");
        fs::create_dir(&nested).unwrap();
        let git = |args: &[&str]| fixture_git(root, args);
        git(&["init", "-q", "-b", "main"]);
        let file = nested.join("orders.yaml");
        let hex = "0123456789abcdef0123456789abcdef01234567 1 99";
        let original = format!("start\nmiddle\n{hex}\n");
        fs::write(&file, &original).unwrap();
        fs::write(root.join("orders.yaml"), "other file\n").unwrap();
        git(&["add", "."]);
        git(&["commit", "-qm", "base"]);
        let edited = original.replace("middle", "edited");
        fs::write(&file, &edited).unwrap();
        git(&[
            "commit",
            "--author=Example雪 <other@example.invalid>",
            "-qam",
            "middle",
        ]);
        let source = BranchSource::capture(&nested, "main").unwrap();
        let lines = source.blame(&nested, &file, compute_hash(&edited)).unwrap();
        assert_eq!(lines.len(), 3);
        assert_eq!(lines[0].author, "Fixture");
        assert_eq!(lines[1].author, "Example雪");
        assert_eq!(lines[2].author, "Fixture");
        assert_eq!(lines[2].summary, "base");
        assert_eq!(lines[2].line, 3);
        assert!(
            source
                .blame(
                    &nested,
                    &root.join("orders.yaml"),
                    compute_hash("other file\n")
                )
                .is_err()
        );
        fs::write(&file, &original).unwrap();
        assert!(source.blame(&nested, &file, compute_hash(&edited)).is_err());
        assert_eq!(
            source
                .blame(&nested, &file, compute_hash(&original))
                .unwrap()[1]
                .commit_id,
            "00000000"
        );
    }

    #[test]
    fn desktop_conflicts_only_read_unmerged_entries() {
        use super::branches::BranchSource;
        let dir = Fixture::create();
        let root = &dir.0;
        let nested = root.join("pipelines");
        fs::create_dir(&nested).unwrap();
        let git = |args: &[&str]| fixture_git(root, args);
        git(&["init", "-q", "-b", "main"]);
        let file = nested.join("orders.yaml");
        fs::write(&file, "base\n").unwrap();
        git(&["add", "."]);
        git(&["commit", "-qm", "base"]);
        git(&["checkout", "-qb", "other"]);
        fs::write(&file, "other\n").unwrap();
        git(&["commit", "-qam", "other"]);
        git(&["checkout", "-q", "main"]);
        fs::write(&file, "main\n").unwrap();
        git(&["commit", "-qam", "main"]);
        let result = std::process::Command::new("git")
            .args([
                "-c",
                "user.name=Fixture",
                "-c",
                "user.email=test@example.invalid",
                "-c",
                "merge.conflictStyle=merge",
                "-c",
                "rerere.enabled=false",
                "merge",
                "other",
            ])
            .current_dir(root)
            .output()
            .unwrap();
        assert!(!result.status.success());
        let source = BranchSource::capture(&nested, "main").unwrap();
        let entries = source.conflicts(&nested).unwrap();
        assert_eq!(entries.len(), 1);
        let path = entries[0].path.clone();
        assert_eq!(path.as_str(), "pipelines/orders.yaml");
        assert_eq!(entries[0].conflict_count, 1);
        let text = source.conflict_text(&nested, path.clone()).unwrap();
        assert_eq!(text, fs::read_to_string(&file).unwrap());
        assert!(text.contains("<<<<<<<"));
        let files = LocalBackend::open(root)
            .unwrap()
            .desktop_status()
            .unwrap()
            .files;
        let refused = source.commit(&nested, &files, "merge".into(), false);
        assert!(refused.unwrap_err().contains("conflict markers"));
        // Refusing must not stage the file, which would hide the conflict.
        assert_eq!(source.conflicts(&nested).unwrap().len(), 1);
        fs::write(&file, [0xff]).unwrap();
        assert!(source.conflict_text(&nested, path.clone()).is_err());
        assert_eq!(source.conflicts(&nested).unwrap()[0].conflict_count, 0);
        fs::write(&file, "resolved\n").unwrap();
        assert_eq!(
            source.conflict_text(&nested, path.clone()).unwrap(),
            "resolved\n"
        );
        git(&["add", "pipelines/orders.yaml"]);
        assert!(source.conflicts(&nested).unwrap().is_empty());
        assert!(source.conflict_text(&nested, path).is_err());
    }

    #[test]
    fn desktop_stash_rechecks_identity_when_messages_match() {
        use super::branches::BranchSource;
        use klinx_api::StashAction::{Apply, Drop, Pop};
        let dir = Fixture::create();
        let root = &dir.0;
        let git = |args: &[&str]| fixture_git(root, args);
        git(&["init", "-q", "-b", "main"]);
        let file = root.join("demo.yaml");
        fs::write(&file, "base").unwrap();
        git(&["add", "."]);
        git(&["commit", "-qm", "base"]);
        let source = BranchSource::capture(root, "main").unwrap();
        let save = |text: &str| {
            fs::write(&file, text).unwrap();
            git(&["stash", "push", "-qm", "same"]);
            source.stashes(root).unwrap()[0].clone()
        };
        let first = save("first");
        let second = save("second");
        assert_eq!(first.message, second.message);
        assert_ne!(first.id, second.id);
        for action in [Apply, Pop, Drop] {
            assert!(
                source
                    .stash(root, first.clone(), action)
                    .unwrap_err()
                    .contains("changed")
            );
        }
        assert_eq!(source.stashes(root).unwrap().len(), 2);
        assert_eq!(fs::read_to_string(&file).unwrap(), "base");
        source.stash(root, second.clone(), Apply).unwrap();
        assert_eq!(fs::read_to_string(&file).unwrap(), "second");
        assert_eq!(source.stashes(root).unwrap().len(), 2);
        source.stash(root, second, Drop).unwrap();
        fs::write(&file, "base").unwrap();
        source.stash(root, first, Pop).unwrap();
        assert_eq!(fs::read_to_string(&file).unwrap(), "first");
        assert!(source.stashes(root).unwrap().is_empty());
    }

    #[test]
    fn desktop_review_scopes_history_and_literal_diffs_to_checkout() {
        use super::branches::BranchSource;
        let dir = Fixture::create();
        let root = &dir.0;
        let nested = root.join("pipelines");
        fs::create_dir(&nested).unwrap();
        let git = |args: &[&str]| fixture_git(root, args);
        git(&["init", "-q", "-b", "main"]);
        let unborn = BranchSource::capture(&nested, "main").unwrap();
        assert!(unborn.history(&nested).unwrap().is_empty());
        let file = Path::new("pipelines/order[2].yaml");
        fs::write(root.join(file), "old\n").unwrap();
        fs::write(nested.join("order2.yaml"), "other\n").unwrap();
        git(&["add", "."]);
        git(&["commit", "-qm", "first"]);
        let source = BranchSource::capture(&nested, "main").unwrap();
        assert!(unborn.history(&nested).is_err());
        assert_eq!(source.history(&nested).unwrap()[0].subject, "first");
        fs::write(root.join(file), "new\n").unwrap();
        fs::write(nested.join("order2.yaml"), "unrelated\n").unwrap();
        let diff = source.diff(&nested, file).unwrap();
        assert!(diff.contains("+new"));
        assert!(!diff.contains("unrelated"));
        assert!(source.diff(&nested, Path::new("../other")).is_err());
        assert!(source.history(root).is_err());
        git(&["add", "."]);
        assert!(source.diff(&nested, file).unwrap().is_empty());
        git(&["commit", "-qm", "second"]);
        assert!(source.diff(&nested, file).is_err());
        assert!(source.history(&nested).is_err());
    }

    #[test]
    fn desktop_commit_checks_reviewed_files_and_distinguishes_push_failure() {
        use super::branches::BranchSource;
        let dir = Fixture::create();
        let root = &dir.0;
        let git = |args: &[&str]| {
            let result = std::process::Command::new("git")
                .current_dir(root)
                .args(args)
                .output()
                .unwrap();
            assert!(result.status.success(), "{:?}", result.stderr);
            String::from_utf8(result.stdout).unwrap().trim().to_owned()
        };
        git(&["init", "-q", "-b", "main"]);
        git(&["config", "user.name", "Fixture"]);
        git(&["config", "user.email", "test@example.invalid"]);
        git(&["config", "commit.gpgsign", "false"]);
        git(&[
            "remote",
            "add",
            "origin",
            root.join("absent.git").to_str().unwrap(),
        ]);
        git(&["config", "branch.main.remote", "origin"]);
        git(&["config", "branch.main.merge", "refs/heads/main"]);
        fs::write(root.join("one"), "base").unwrap();
        git(&["add", "one"]);
        git(&["commit", "-qm", "base"]);
        let source = BranchSource::capture(root, "main").unwrap();
        let repository = LocalBackend::open(root).unwrap();
        let files = || repository.desktop_status().unwrap().files;
        fs::write(root.join("one"), "edited").unwrap();
        let original = files();
        fs::write(root.join("two"), "new").unwrap();
        let commit = |message: &str| source.commit(root, &files(), message.to_string(), false);
        assert!(
            source
                .commit(root, &original, "stale".into(), false)
                .is_err()
        );
        assert!(commit("  ").is_err());
        assert_eq!(git(&["diff", "--cached", "--name-only"]), "");
        fs::write(root.join(".git/index.lock"), "").unwrap();
        assert!(commit("locked").unwrap_err().contains("stage"));
        fs::remove_file(root.join(".git/index.lock")).unwrap();
        git(&["config", "commit.gpgsign", "true"]);
        git(&["config", "gpg.program", "missing-fixture-signing-tool"]);
        assert!(commit("retry").unwrap_err().contains("not confirmed"));
        assert_eq!(git(&["log", "-1", "--format=%s"]), "base");
        git(&["config", "commit.gpgsign", "false"]);
        let result = commit("retry").unwrap();
        assert!(!result.push_failed);
        assert_eq!(result.id, git(&["rev-parse", "HEAD"]));
        assert!(files().is_empty());
        fs::write(root.join("two"), "again").unwrap();
        assert!(commit("stale").is_err());
        let current = BranchSource::capture(root, "main").unwrap();
        let result = current
            .commit(root, &files(), "local".into(), true)
            .unwrap();
        assert!(result.push_failed);
        assert_eq!(result.id, git(&["rev-parse", "HEAD"]));
        assert_eq!(git(&["log", "--format=%s"]), "local\nretry\nbase");
    }

    #[test]
    fn desktop_remote_actions_recheck_checkout_and_keep_fetch_pull_push_separate() {
        use super::branches::{BranchSource, RemoteAction};
        let dir = Fixture::create();
        let root = dir.0.join("repo");
        let nested = root.join("pipelines");
        let peer = dir.0.join("peer");
        let remote = dir.0.join("origin.git");
        fs::create_dir_all(&nested).unwrap();
        let git = |cwd: &Path, args: &[&str]| {
            let result = std::process::Command::new("git")
                .args([
                    "-c",
                    "user.name=Fixture",
                    "-c",
                    "user.email=test@example.invalid",
                    "-c",
                    "commit.gpgSign=false",
                ])
                .args(args)
                .current_dir(cwd)
                .output()
                .unwrap();
            assert!(result.status.success(), "{:?}", result.stderr);
            String::from_utf8(result.stdout).unwrap().trim().to_owned()
        };
        git(
            &dir.0,
            &["init", "--bare", "-q", "-b", "main", "origin.git"],
        );
        git(&root, &["init", "-q", "-b", "main"]);
        git(&root, &["commit", "--allow-empty", "-qm", "base"]);
        git(
            &root,
            &["remote", "add", "origin", remote.to_str().unwrap()],
        );
        git(&root, &["push", "-qu", "origin", "main"]);
        git(&dir.0, &["clone", "-q", "origin.git", "peer"]);
        git(&peer, &["commit", "--allow-empty", "-qm", "advance"]);
        git(&peer, &["push", "-q"]);
        let head = |cwd: &Path| git(cwd, &["rev-parse", "HEAD"]);
        let original = head(&root);
        let source = BranchSource::capture(&nested, "main").unwrap();
        assert!(BranchSource::capture(&nested, "wrong").is_err());
        assert!(source.remote(&root, RemoteAction::Fetch).is_err());
        source.remote(&nested, RemoteAction::Fetch).unwrap();
        assert_eq!(head(&root), original);
        assert_eq!(git(&root, &["rev-parse", "origin/main"]), head(&peer));
        source.remote(&nested, RemoteAction::Pull).unwrap();
        assert_eq!(head(&root), head(&peer));
        git(&root, &["commit", "--allow-empty", "-qm", "local"]);
        assert!(source.remote(&nested, RemoteAction::Push).is_err());
        assert_eq!(head(&remote), head(&peer));
        let current = BranchSource::capture(&nested, "main").unwrap();
        current.remote(&nested, RemoteAction::Push).unwrap();
        assert_eq!(head(&remote), head(&root));
        git(&root, &["remote", "remove", "origin"]);
        let failure = current.remote(&nested, RemoteAction::Push).unwrap_err();
        assert!(failure.starts_with("Push failed."));
        assert!(!failure.contains(dir.0.to_str().unwrap()));
    }

    #[test]
    fn desktop_branch_picker_validates_the_original_checkout_and_does_not_replay() {
        use super::branches::BranchMenu;
        let dir = Fixture::create();
        let nested = dir.0.join("pipelines");
        fs::create_dir(&nested).unwrap();
        let git = |args: &[&str]| {
            let result = std::process::Command::new("git")
                .args([
                    "-c",
                    "user.name=Fixture",
                    "-c",
                    "user.email=test@example.invalid",
                    "-c",
                    "commit.gpgSign=false",
                ])
                .args(args)
                .current_dir(&dir.0)
                .output()
                .unwrap();
            assert!(result.status.success(), "{:?}", result.stderr);
            String::from_utf8(result.stdout).unwrap().trim().to_owned()
        };
        git(&["init", "-q", "-b", "main"]);
        git(&["commit", "--allow-empty", "-qm", "initial"]);
        git(&["branch", "next"]);
        let original = BranchMenu::load(&nested).unwrap();
        git(&["commit", "--allow-empty", "-qm", "advance main"]);
        assert!(
            original
                .source
                .apply(&nested, "stale".into(), true)
                .is_err()
        );
        let previous = BranchMenu::load(&nested).unwrap();
        git(&["branch", "-f", "next", "HEAD"]);
        assert!(
            previous
                .source
                .apply(&nested, "next".into(), false)
                .is_err()
        );
        assert_eq!(git(&["branch", "--show-current"]), "main");
        git(&["switch", "--detach", "HEAD~1"]);
        let detached = BranchMenu::load(&nested).unwrap();
        git(&["switch", "--detach", "main"]);
        assert!(
            detached
                .source
                .apply(&nested, "stale".into(), true)
                .is_err()
        );
        assert_eq!(git(&["branch", "--list", "stale"]), "");
        git(&["switch", "main"]);
        let menu = BranchMenu::load(&nested).unwrap();
        assert!(
            menu.branches
                .iter()
                .any(|b| b.name == "main" && b.is_current)
        );
        assert!(menu.source.apply(&dir.0, "next".into(), false).is_err());
        assert!(menu.source.apply(&nested, "unknown".into(), false).is_err());
        let edit = nested.join("order.yaml");
        fs::write(&edit, "# local").unwrap();
        assert!(
            menu.source
                .apply(&nested, "next".into(), false)
                .unwrap_err()
                .contains("Stash")
        );
        assert_eq!(git(&["branch", "--show-current"]), "main");
        menu.source.apply(&nested, "draft".into(), true).unwrap();
        assert_eq!(fs::read_to_string(&edit).unwrap(), "# local");
        assert!(menu.source.apply(&nested, "replay".into(), true).is_err());
        assert_eq!(git(&["branch", "--list", "replay"]), "");
        fs::remove_file(edit).unwrap();
        let fresh = BranchMenu::load(&nested).unwrap();
        fresh.source.apply(&nested, "next".into(), false).unwrap();
        assert_eq!(git(&["branch", "--show-current"]), "next");
        assert!(fresh.source.apply(&nested, "main".into(), false).is_err());
    }

    #[test]
    fn historical_yaml_reads_only_the_authorized_commit_and_preserves_local_edits() {
        let dir = Fixture::create();
        let nested = dir.0.join("workspace");
        fs::create_dir(&nested).unwrap();
        let path = "orders [1].yaml";
        let file = dir.0.join(path);
        fixture_git(&dir.0, &["init", "--quiet"]);
        fs::write(&file, "committed: café\n").unwrap();
        fs::write(dir.0.join("large.yml"), vec![b'a'; 1024 * 1024 + 1]).unwrap();
        fixture_git(&dir.0, &["add", "."]);
        fixture_git(&dir.0, &["commit", "-qm", "Initial pipelines"]);
        fs::write(&file, "staged").unwrap();
        fixture_git(&dir.0, &["add", "."]);
        fs::write(&file, "working").unwrap();

        let repo = LocalBackend::open_repository(&nested).unwrap();
        let request = |operation| GitRequest {
            workspace: repo.id.clone(),
            operation,
        };
        let GitResponse::Log(log) = repo.git(&request(GitOperation::Log { limit: 1 })).unwrap()
        else {
            panic!("expected commit history")
        };
        let revision = &log[0].id;
        let snapshot = |file: &str, id: &str| {
            request(GitOperation::YamlAtCommit {
                path: WorkspacePath::try_from(file).unwrap(),
                commit: id.into(),
            })
        };
        let read = snapshot(path, revision);
        assert_eq!(
            repo.git(&read),
            Ok(GitResponse::YamlAtCommit("committed: café\n".into()))
        );
        assert!(repo.git(&snapshot(path, "HEAD")).is_err());
        assert!(repo.git(&snapshot("large.yml", revision)).is_err());
        let child = LocalBackend::open(&nested).unwrap();
        assert_eq!(child.git(&read), Err(WorkspaceError::Forbidden));
        let scoped = GitRequest {
            workspace: child.id.clone(),
            ..read
        };
        assert_eq!(child.git(&scoped), Err(WorkspaceError::Forbidden));
        assert_eq!(repo.git(&scoped), Err(WorkspaceError::Forbidden));
        assert_eq!(fs::read_to_string(file).unwrap(), "working");
        let GitResponse::Diff(diff) = repo
            .git(&request(GitOperation::Diff {
                path: WorkspacePath::try_from(path).unwrap(),
            }))
            .unwrap()
        else {
            panic!("expected working diff")
        };
        assert!(diff.contains("-staged") && diff.contains("+working"));
    }

    #[test]
    fn nested_workspace_does_not_authorize_parent_repository() {
        let dir = Fixture::create();
        assert!(
            std::process::Command::new("git")
                .args(["init", "--quiet"])
                .current_dir(&dir.0)
                .status()
                .unwrap()
                .success()
        );
        let nested = dir.0.join("workspace");
        fs::create_dir(&nested).unwrap();
        let backend = LocalBackend::open(&nested).unwrap();
        assert_eq!(
            backend.git(&GitRequest {
                workspace: backend.workspace_id().clone(),
                operation: GitOperation::Status,
            }),
            Err(WorkspaceError::Forbidden)
        );
    }

    #[cfg(unix)]
    #[test]
    fn local_search_and_file_operations_do_not_follow_symlinks() {
        use std::os::unix::fs::symlink;
        let dir = Fixture::create();
        let external = Fixture::create();
        let secret = external.0.join("secret.yaml");
        fs::write(&secret, "private").unwrap();
        symlink(&secret, dir.0.join("link.yaml")).unwrap();
        symlink(&external.0, dir.0.join("pipelines")).unwrap();
        let backend = dir.open();
        for relative in ["link.yaml", "pipelines/secret.yaml"] {
            let document = backend.document_id(Path::new(relative)).unwrap();
            assert_eq!(backend.read(&document), Err(WorkspaceError::Forbidden));
            assert_eq!(
                backend.write(&WriteRequest {
                    document,
                    text: "changed".into(),
                    expected: WriteCondition::Match(hash("private")),
                }),
                Err(WorkspaceError::Forbidden)
            );
        }
        assert_eq!(fs::read_to_string(secret).unwrap(), "private");
        assert_eq!(backend.inputs_revision(), Err(WorkspaceError::Forbidden));
        let hits = backend
            .search(&SearchRequest {
                workspace: backend.workspace_id().clone(),
                query: Query::Text {
                    query: "private".into(),
                    case_sensitive: false,
                    regex: false,
                    whole_word: false,
                },
            })
            .unwrap();
        assert!(hits.is_empty());
    }
}
