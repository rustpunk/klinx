/// Workspace system: kiln.toml manifest, .kiln-state.json persistence,
/// auto-detection via ancestor walk, auto-creation on first save.
///
/// kiln.toml is human-editable and version-controlled;
/// .kiln-state.json is machine-managed and gitignored.
use std::collections::HashMap;
#[cfg(test)]
use std::fs;
use std::path::{Path, PathBuf};

use crate::local_backend::{LocalBackend, SettingsRoot};
use klinx_api::{WorkspaceBackend, WriteCondition, WriteRequest};
use serde::{Deserialize, Serialize};

const LAST_WORKSPACE_FILE: &str = "last-workspace.json";

// ── Workspace manifest (kiln.toml) ──────────────────────────────────────

/// Parsed kiln.toml workspace manifest.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct WorkspaceManifest {
    #[serde(default)]
    pub workspace: WorkspaceConfig,
    #[serde(default)]
    pub pipelines: Option<PipelineDiscovery>,
    #[serde(default)]
    pub schema: Option<SchemaConfig>,
    #[serde(default)]
    pub compositions: Option<CompositionsConfig>,
    #[serde(default)]
    pub channels: Option<ChannelsConfig>,
    #[serde(default)]
    pub cli: Option<CliConfig>,
}

/// Channel configuration from `[channels]` in kiln.toml.
///
/// Channels are discovered from this workspace — the directory layout matches
/// the CLI's convention so `clinker run --channel` works against the same files.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ChannelsConfig {
    /// Directory for per-channel subdirectories (default: "channels").
    #[serde(default = "default_channels_dir")]
    pub directory: String,
    /// Subdirectory for channel group templates (default: "_groups").
    #[serde(default = "default_groups_dir")]
    pub groups_directory: String,
    /// Default channel ID selected on workspace open (optional).
    pub default: Option<String>,
}

impl Default for ChannelsConfig {
    fn default() -> Self {
        Self {
            directory: default_channels_dir(),
            groups_directory: default_groups_dir(),
            default: None,
        }
    }
}

fn default_channels_dir() -> String {
    "channels".to_string()
}

fn default_groups_dir() -> String {
    "_groups".to_string()
}

/// Composition configuration from `[compositions]` in kiln.toml.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CompositionsConfig {
    /// Directory for `.comp.yaml` files (default: "compositions").
    #[serde(default = "default_compositions_dir")]
    pub directory: String,
}

fn default_compositions_dir() -> String {
    "compositions".to_string()
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct WorkspaceConfig {
    pub name: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct PipelineDiscovery {
    #[serde(default)]
    pub include: Vec<String>,
    #[serde(default)]
    pub exclude: Vec<String>,
}

/// Schema configuration from `[schemas]` in kiln.toml.
///
/// Holds the directory for `.schema.yaml` files and the inference sample size.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SchemaConfig {
    /// Schema file directory (default: "schemas").
    #[serde(default = "default_schema_dir")]
    pub directory: String,
    /// Number of rows to sample during schema inference (default: 1000).
    #[serde(default = "default_infer_sample_rows")]
    pub infer_sample_rows: usize,
}

fn default_schema_dir() -> String {
    "schemas".to_string()
}

fn default_infer_sample_rows() -> usize {
    1000
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CliConfig {
    pub binary: Option<String>,
    #[serde(default)]
    pub env: HashMap<String, String>,
}

// ── IDE state (.kiln-state.json) ────────────────────────────────────────

/// Machine-managed IDE state persisted per workspace.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct WorkspaceState {
    #[serde(default = "default_version")]
    pub version: u32,
    #[serde(default)]
    pub window: Option<WindowGeometry>,
    #[serde(default)]
    pub navigation: Option<NavigationPersistence>,
    #[serde(default)]
    pub tabs: Option<TabsState>,
    #[serde(default)]
    pub pipelines: HashMap<String, PipelineEditorState>,
    #[serde(default)]
    pub last_open_directory: Option<String>,
    /// Search history and saved queries.
    #[serde(default)]
    pub search: Option<SearchState>,
    /// Active channel and recent channel list for session restoration.
    #[serde(default)]
    pub channels: Option<ChannelPersistence>,
    /// Visual theme: "oxide", "enamel", or "arc". Defaults to Oxide if missing.
    #[serde(default)]
    pub theme: Option<String>,
}

/// Persisted channel state — active selection and recent list.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct ChannelPersistence {
    /// Currently active channel ID (None = no channel).
    pub active: Option<String>,
    /// Recently selected channel IDs (most recent first).
    #[serde(default)]
    pub recent: Vec<String>,
}

/// Persisted navigation state — active context, pipeline layout mode, focus mode.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct NavigationPersistence {
    /// Active context: "pipeline", "channels", "git", "docs", "runs".
    pub active_context: String,
    /// Pipeline layout mode: "canvas", "hybrid", "editor".
    pub pipeline_layout_mode: String,
    /// Whether the activity bar is visible (focus mode toggle).
    pub activity_bar_visible: bool,
}

/// Persisted search state — recent and saved queries.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct SearchState {
    /// Last 10 search queries.
    #[serde(default)]
    pub recent: Vec<crate::search::SearchHistoryEntry>,
    /// User-saved queries with labels.
    #[serde(default)]
    pub saved: Vec<crate::search::SearchHistoryEntry>,
}

fn default_version() -> u32 {
    1
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct WindowGeometry {
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
    pub maximized: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct TabsState {
    pub open: Vec<String>,
    pub active: Option<String>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct PipelineEditorState {
    #[serde(default)]
    pub canvas_positions: HashMap<String, CanvasPosition>,
    #[serde(default)]
    pub canvas_viewport: Option<ViewportState>,
    pub selected_stage: Option<String>,
    pub active_test_profile: Option<String>,
    pub inspector_drawer: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CanvasPosition {
    pub x: f64,
    pub y: f64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ViewportState {
    pub pan_x: f64,
    pub pan_y: f64,
    pub zoom: f64,
}

// ── Workspace (combined manifest + state) ───────────────────────────────

/// A loaded workspace with its root directory, manifest, and IDE state.
#[derive(Clone, Debug)]
pub struct Workspace {
    /// Directory containing kiln.toml.
    pub root: PathBuf,
    /// Parsed kiln.toml.
    pub manifest: WorkspaceManifest,
    /// Parsed .kiln-state.json (or defaults).
    pub state: WorkspaceState,
}

impl Workspace {
    /// Display name: workspace.name from manifest, or directory name.
    pub fn display_name(&self) -> String {
        self.manifest.workspace.name.clone().unwrap_or_else(|| {
            self.root
                .file_name()
                .map(|n| n.to_string_lossy().to_string())
                .unwrap_or_else(|| "workspace".to_string())
        })
    }

    /// Schema directory path, resolved from manifest or default.
    pub fn schema_dir(&self) -> String {
        self.manifest
            .schema
            .as_ref()
            .map(|s| s.directory.clone())
            .unwrap_or_else(|| "schemas".to_string())
    }

    /// Pipeline include globs from manifest.
    pub fn pipeline_include_globs(&self) -> Vec<String> {
        self.manifest
            .pipelines
            .as_ref()
            .map(|p| p.include.clone())
            .unwrap_or_default()
    }

    /// Pipeline exclude globs from manifest.
    pub fn pipeline_exclude_globs(&self) -> Vec<String> {
        self.manifest
            .pipelines
            .as_ref()
            .map(|p| p.exclude.clone())
            .unwrap_or_default()
    }

    /// Build the schema index for this workspace.
    ///
    /// Discovers `.schema.yaml` files, parses them, resolves pipeline
    /// references, and builds a `SchemaIndex`. Returns the index and
    /// any parse errors encountered.
    pub fn build_schema_index(
        &self,
    ) -> (
        clinker_schema::SchemaIndex,
        Vec<(PathBuf, clinker_schema::SchemaParseError)>,
    ) {
        LocalBackend::desktop_schema_index(self)
    }
}

// ── Public API ──────────────────────────────────────────────────────────

/// Walk ancestor directories looking for kiln.toml.
///
/// Stops at the first kiln.toml found, or after 10 levels.
/// Returns the workspace root (directory containing kiln.toml) if found.
pub fn detect_workspace(file_path: &Path) -> Option<PathBuf> {
    LocalBackend::discover_root(file_path)
}

/// Load a workspace from its root directory.
///
/// Reads kiln.toml and .kiln-state.json (if present).
pub fn load_workspace(root: &Path) -> Option<Workspace> {
    let backend = LocalBackend::open(root).ok()?;
    let read = |name: &str| {
        let id = backend.document_id(Path::new(name)).ok()?;
        backend.read(&id).ok().map(|document| document.text)
    };
    let manifest = toml::from_str(&read("kiln.toml")?).unwrap_or_default();
    let state = read(".kiln-state.json")
        .and_then(|content| serde_json::from_str::<WorkspaceState>(&content).ok())
        .filter(|state| state.version <= 1)
        .unwrap_or_default();

    Some(Workspace {
        root: root.to_path_buf(),
        manifest,
        state,
    })
}

/// Auto-create a minimal kiln.toml in the given directory.
///
/// Silent creation as a side effect of saving.
/// Returns true if created, false if already exists or on error.
pub fn auto_create_workspace(dir: &Path) -> bool {
    let Ok(backend) = LocalBackend::open(dir) else {
        return false;
    };
    let Ok(document) = backend.document_id(Path::new("kiln.toml")) else {
        return false;
    };

    let content = "# kiln.toml \u{2014} Klinx workspace\n\
                   # Created automatically. Edit freely or delete to disable workspace features.\n";

    if backend
        .write(&WriteRequest {
            document,
            text: content.to_owned(),
            expected: WriteCondition::Create,
        })
        .is_err()
    {
        return false;
    }

    // Append .kiln-state.json to .gitignore if it exists
    append_gitignore(&backend);

    true
}

/// Append .kiln-state.json to .gitignore if not already covered.
///
/// Only appends if .gitignore already exists.
fn append_gitignore(backend: &LocalBackend) {
    let Ok(document) = backend.document_id(Path::new(".gitignore")) else {
        return;
    };
    let Ok(snapshot) = backend.read(&document) else {
        return;
    };
    let content = snapshot.text;
    // Check if already covered
    if content.lines().any(|line| {
        let trimmed = line.trim();
        trimmed == ".kiln-state.json" || trimmed == ".kiln-state.json/"
    }) {
        return;
    }

    // Append
    let addition = "\n# Klinx IDE state (user-specific, not version-controlled)\n\
                    .kiln-state.json\n";
    let _ = backend.write(&WriteRequest {
        document,
        text: format!("{content}{addition}"),
        expected: WriteCondition::Match(snapshot.hash),
    });
}

// ── Channel discovery ──────────────────────────────────────────────────

use crate::state::ChannelState;

/// Channel selection belongs to the session. The backend supplies the catalog.
pub fn discover_channels(ws: &Workspace) -> Option<ChannelState> {
    let channels = LocalBackend::open(&ws.root).ok()?.desktop_channels()?;
    Some(ChannelState {
        channels,
        active_channel: None,
        recent_channels: Vec::new(),
    })
}

// ── Last workspace tracking (OS app data dir) ───────────────────────────

mod session;
pub(crate) use session::SessionWriter;

/// The tracker is only a hint. Loading the manifest validates the root.
fn last_workspace_hint() -> Option<PathBuf> {
    read_workspace_hint(&SettingsRoot::desktop()?)
}

fn read_workspace_hint(settings: &SettingsRoot) -> Option<PathBuf> {
    let backend = settings.open().ok()?;
    let id = backend.document_id(Path::new(LAST_WORKSPACE_FILE)).ok()?;
    let content = backend.read(&id).ok()?.text;
    let parsed: serde_json::Value = serde_json::from_str(&content).ok()?;
    let root_str = parsed.get("root")?.as_str()?;
    Some(PathBuf::from(root_str))
}

// ── Session save/restore helpers ────────────────────────────────────────

use crate::file_ops;
use crate::state::{KilnTheme, NavigationContext, PipelineLayoutMode};
use crate::tab::TabEntry;

/// Build a WorkspaceState from current app state for persistence.
#[allow(clippy::too_many_arguments)]
pub fn build_state_snapshot(
    tabs: &[TabEntry],
    active_file: Option<&str>,
    context: NavigationContext,
    pipeline_layout: PipelineLayoutMode,
    activity_bar_visible: bool,
    channel_state: &Option<ChannelState>,
    theme: KilnTheme,
    window: Option<WindowGeometry>,
) -> WorkspaceState {
    let open_paths: Vec<String> = tabs
        .iter()
        .filter_map(|t| t.file_path.as_ref())
        .map(|p| p.display().to_string())
        .collect();

    let channels = channel_state.as_ref().map(|cs| ChannelPersistence {
        active: cs.active_channel.clone(),
        recent: cs.recent_channels.clone(),
    });

    WorkspaceState {
        version: 1,
        window,
        navigation: Some(NavigationPersistence {
            active_context: context.as_data_attr().to_string(),
            pipeline_layout_mode: pipeline_layout.as_data_attr().to_string(),
            activity_bar_visible,
        }),
        tabs: Some(TabsState {
            open: open_paths,
            active: active_file.map(|s| s.to_string()),
        }),
        pipelines: HashMap::new(),
        last_open_directory: None,
        search: None,
        channels,
        theme: Some(theme.as_data_attr().to_string()),
    }
}

/// Restore tabs from a WorkspaceState. Returns the tabs and which should be active.
pub fn restore_tabs(state: &WorkspaceState) -> (Vec<TabEntry>, Option<String>) {
    let Some(ref tabs_state) = state.tabs else {
        return (Vec::new(), None);
    };

    let mut tabs = Vec::new();
    for path_str in &tabs_state.open {
        let path = PathBuf::from(path_str);
        if let Ok(yaml) = file_ops::read_pipeline_file(&path) {
            tabs.push(TabEntry::from_file(path, yaml));
        }
    }

    (tabs, tabs_state.active.clone())
}

/// Parse navigation state from persisted data.
///
/// Reads the `navigation` field first (new format). Falls back to the
/// `layout.preset` field for backwards compatibility with old state files
/// that used the flat `LayoutPreset` enum.
pub fn parse_navigation_state(state: &WorkspaceState) -> (NavigationContext, PipelineLayoutMode) {
    // New format: explicit navigation section
    if let Some(ref nav) = state.navigation {
        let context = match nav.active_context.as_str() {
            "pipeline" => NavigationContext::Pipeline,
            "channels" => NavigationContext::Channels,
            "git" => NavigationContext::Git,
            "docs" => NavigationContext::Docs,
            "runs" => NavigationContext::Runs,
            _ => NavigationContext::Pipeline,
        };
        let layout = match nav.pipeline_layout_mode.as_str() {
            "canvas" => PipelineLayoutMode::Canvas,
            "hybrid" => PipelineLayoutMode::Hybrid,
            "editor" => PipelineLayoutMode::Editor,
            _ => PipelineLayoutMode::Hybrid,
        };
        return (context, layout);
    }

    (NavigationContext::Pipeline, PipelineLayoutMode::Hybrid)
}

/// Show a native directory picker and try to open it as a workspace.
pub fn open_workspace_dialog() -> Option<Workspace> {
    load_workspace(&LocalBackend::pick_root()?)
}

// ── Session restore (single entry point for app startup) ────────────────

use crate::tab::TabId;

/// Everything needed to initialize the app from a restored session.
pub struct SessionInit {
    pub tabs: Vec<TabEntry>,
    pub active_tab_id: Option<TabId>,
    pub workspace: Option<Workspace>,
    pub context: NavigationContext,
    pub pipeline_layout: PipelineLayoutMode,
    pub theme: Option<KilnTheme>,
}

/// Restore the previous session on app startup.
///
/// Priority order:
/// 1. `--workspace <path>` CLI argument (highest priority)
/// 2. Last-used workspace (from `~/.local/share/klinx/last-workspace.json`)
/// 3. Workspace detected from CWD (ancestor walk for `kiln.toml`)
/// 4. Defaults (empty tabs, no workspace, Pipeline context, Hybrid layout)
pub fn restore_session() -> SessionInit {
    // 1. Try CLI --workspace arg
    if let Some(ws_path) = crate::cli_workspace()
        && let Some(init) = try_restore_from_workspace_root(ws_path)
    {
        return init;
    }

    // 2. Try last-used workspace
    if let Some(init) = try_restore_from_last_workspace() {
        return init;
    }

    // 3. Try CWD workspace detection
    if let Ok(cwd) = std::env::current_dir()
        && let Some(ws_root) = detect_workspace(&cwd)
        && let Some(init) = try_restore_from_workspace_root(&ws_root)
    {
        return init;
    }

    // 4. Defaults
    SessionInit {
        tabs: Vec::new(),
        active_tab_id: None,
        workspace: None,
        context: NavigationContext::Pipeline,
        pipeline_layout: PipelineLayoutMode::Hybrid,
        theme: None,
    }
}

fn try_restore_from_last_workspace() -> Option<SessionInit> {
    let ws_root = last_workspace_hint()?;
    try_restore_from_workspace_root(&ws_root)
}

fn try_restore_from_workspace_root(ws_root: &Path) -> Option<SessionInit> {
    let ws = load_workspace(ws_root)?;

    // Extract navigation state before moving ws
    let (context, pipeline_layout) = parse_navigation_state(&ws.state);
    let theme = ws
        .state
        .theme
        .as_deref()
        .map(KilnTheme::from_str_or_default);

    let (restored_tabs, active_path) = restore_tabs(&ws.state);

    if restored_tabs.is_empty() {
        return Some(SessionInit {
            tabs: Vec::new(),
            active_tab_id: None,
            workspace: Some(ws),
            context,
            pipeline_layout,
            theme,
        });
    }

    // Find the active tab by matching the saved active path
    let active_tab_id = active_path
        .as_ref()
        .and_then(|ap| {
            restored_tabs
                .iter()
                .find(|t| {
                    t.file_path
                        .as_ref()
                        .map(|p| p.display().to_string())
                        .as_deref()
                        == Some(ap)
                })
                .map(|t| t.id)
        })
        .or_else(|| restored_tabs.first().map(|t| t.id));

    Some(SessionInit {
        tabs: restored_tabs,
        active_tab_id,
        workspace: Some(ws),
        context,
        pipeline_layout,
        theme,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn workspace_creation_preserves_existing_files_and_only_extends_existing_ignore_rules() {
        let root = std::env::temp_dir().join(format!("klinx-create-{}", uuid::Uuid::new_v4()));
        fs::create_dir(&root).unwrap();
        let ignore = root.join(".gitignore");
        let manifest = root.join("kiln.toml");
        assert!(auto_create_workspace(&root));
        assert!(load_workspace(&root).is_some());
        assert!(!ignore.exists());

        fs::write(&manifest, "# authored").unwrap();
        fs::write(&ignore, "build/\r\n# keep").unwrap();
        assert!(!auto_create_workspace(&root));
        assert_eq!(fs::read_to_string(&manifest).unwrap(), "# authored");
        assert_eq!(fs::read_to_string(&ignore).unwrap(), "build/\r\n# keep");

        fs::remove_file(&manifest).unwrap();
        assert!(auto_create_workspace(&root));
        let updated = fs::read_to_string(&ignore).unwrap();
        assert!(updated.starts_with("build/\r\n# keep\n"));
        assert!(updated.ends_with("\n.kiln-state.json\n"));
        fs::remove_file(&manifest).unwrap();
        assert!(auto_create_workspace(&root));
        assert_eq!(fs::read_to_string(&ignore).unwrap(), updated);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn workspace_metadata_requires_a_manifest_and_tolerates_unavailable_state() {
        let root = std::env::temp_dir().join(format!("klinx-metadata-{}", uuid::Uuid::new_v4()));
        fs::create_dir(&root).unwrap();
        let manifest = root.join("kiln.toml");
        let state = root.join(".kiln-state.json");
        assert!(load_workspace(&root).is_none());
        fs::write(&manifest, "[workspace]\nname = 'Orders'").unwrap();
        let ws = load_workspace(&root).unwrap();
        assert_eq!(ws.manifest.workspace.name.as_deref(), Some("Orders"));
        assert_eq!(ws.root, root);
        assert!(ws.state.theme.is_none());
        for invalid in ["{", r#"{"version":2,"theme":"arc"}"#] {
            fs::write(&state, invalid).unwrap();
            assert!(load_workspace(&root).unwrap().state.theme.is_none());
        }
        fs::write(&manifest, "[").unwrap();
        fs::write(&state, r#"{"version":1,"theme":"arc"}"#).unwrap();
        let ws = load_workspace(&root).unwrap();
        assert!(ws.manifest.workspace.name.is_none());
        assert_eq!(ws.state.theme.as_deref(), Some("arc"));
        #[cfg(unix)]
        {
            use std::os::unix::fs::symlink;
            fs::rename(&state, root.join("other.json")).unwrap();
            symlink("other.json", &state).unwrap();
            assert!(load_workspace(&root).unwrap().state.theme.is_none());
            fs::rename(&manifest, root.join("other.toml")).unwrap();
            symlink("other.toml", &manifest).unwrap();
            assert!(load_workspace(&root).is_none());
        }
        fs::remove_dir_all(root).unwrap();
    }
}
