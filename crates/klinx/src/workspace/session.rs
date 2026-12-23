//! One disk writer per desktop window. Only owned session metadata crosses threads.
use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, mpsc};
use std::thread;

use klinx_api::{WorkspaceBackend, WorkspaceError, WriteCondition, WriteRequest};

use super::{LAST_WORKSPACE_FILE, LocalBackend, SettingsRoot, WorkspaceState};

struct Snapshot {
    root: PathBuf,
    state: WorkspaceState,
}

#[derive(Default)]
struct Pending(Vec<Snapshot>);

impl Pending {
    fn push(&mut self, snapshot: Snapshot) {
        // Move a revisited workspace to the end so the tracker follows the latest selection.
        self.0.retain(|s| s.root != snapshot.root);
        self.0.push(snapshot);
    }
}

pub(crate) struct SessionWriter {
    pending: Arc<Mutex<Pending>>,
    worker: RefCell<Option<(mpsc::SyncSender<()>, thread::JoinHandle<()>)>>,
}

impl SessionWriter {
    pub(crate) fn new() -> Self {
        Self::start(SettingsRoot::desktop())
    }

    fn start(tracker: Option<SettingsRoot>) -> Self {
        let pending = Arc::new(Mutex::new(Pending::default()));
        let queue = pending.clone();
        let (wake, rx) = mpsc::sync_channel(1);
        let handle = thread::spawn(move || {
            while rx.recv().is_ok() {
                let batch = std::mem::take(&mut queue.lock().unwrap().0);
                for snapshot in batch {
                    if let Err(e) = save_state(&snapshot.root, &snapshot.state) {
                        eprintln!("[klinx] failed to save workspace state: {e}");
                    }
                    if let Some(settings) = tracker.as_ref()
                        && let Err(e) = save_tracker(settings, &snapshot.root)
                    {
                        eprintln!("[klinx] failed to remember workspace: {e}");
                    }
                }
            }
        });
        Self {
            pending,
            worker: RefCell::new(Some((wake, handle))),
        }
    }

    pub(crate) fn submit(&self, root: PathBuf, state: WorkspaceState) {
        let worker = self.worker.borrow();
        let Some((wake, _)) = worker.as_ref() else {
            return;
        };
        self.pending.lock().unwrap().push(Snapshot { root, state });
        // A full channel means the pending batch already has a wakeup.
        if let Err(mpsc::TrySendError::Disconnected(())) = wake.try_send(()) {
            eprintln!("[klinx] session writer unavailable");
        }
    }

    pub(crate) fn finish(&self) {
        if let Some((wake, handle)) = self.worker.borrow_mut().take() {
            drop(wake);
            if handle.join().is_err() {
                eprintln!("[klinx] session writer stopped unexpectedly");
            }
        }
    }
}

fn save_state(root: &Path, state: &WorkspaceState) -> Result<(), WorkspaceError> {
    let text = serde_json::to_string_pretty(state).map_err(|_| WorkspaceError::InvalidRequest)?;
    persist(&LocalBackend::open(root)?, ".kiln-state.json", text)
}

fn save_tracker(settings: &SettingsRoot, root: &Path) -> Result<(), WorkspaceError> {
    let text = serde_json::json!({"root":root.display().to_string()}).to_string();
    persist(&settings.open_for_write()?, LAST_WORKSPACE_FILE, text)
}

fn persist(backend: &LocalBackend, name: &str, text: String) -> Result<(), WorkspaceError> {
    let document = backend.document_id(Path::new(name))?;
    let expected = match backend.read(&document) {
        Ok(previous) if previous.text == text => return Ok(()),
        Ok(previous) => {
            if name == ".kiln-state.json"
                && serde_json::from_str::<serde_json::Value>(&previous.text)
                    .ok()
                    .and_then(|v| v.get("version")?.as_u64())
                    .is_some_and(|v| v > 1)
            {
                return Err(WorkspaceError::InvalidRequest);
            }
            WriteCondition::Match(previous.hash)
        }
        Err(WorkspaceError::NotFound) => WriteCondition::Create,
        Err(error) => return Err(error),
    };
    backend.write(&WriteRequest {
        document,
        text,
        expected,
    })?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn snapshot(root: &Path, theme: &str) -> Snapshot {
        Snapshot {
            root: root.to_owned(),
            state: WorkspaceState {
                version: 1,
                theme: Some(theme.into()),
                ..Default::default()
            },
        }
    }

    #[test]
    fn tracker_reads_do_not_create_settings_or_recreate_a_missing_workspace() {
        let root = std::env::temp_dir().join(format!("klinx-settings-{}", uuid::Uuid::new_v4()));
        let settings = SettingsRoot::fixture(root.join("data/klinx"));
        let missing = root.join("missing");
        assert_eq!(super::super::read_workspace_hint(&settings), None);
        assert!(!root.exists());
        save_tracker(&settings, &missing).unwrap();
        assert_eq!(
            super::super::read_workspace_hint(&settings),
            Some(missing.clone())
        );
        assert!(save_state(&missing, &WorkspaceState::default()).is_err());
        assert!(!missing.exists());
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn pending_sessions_coalesce_without_forgetting_workspace_order() {
        let mut pending = Pending::default();
        for (root, theme) in [("a", "oxide"), ("b", "arc"), ("a", "enamel")] {
            pending.push(snapshot(Path::new(root), theme));
        }
        assert_eq!(pending.0.len(), 2);
        assert_eq!(pending.0[0].root, Path::new("b"));
        assert_eq!(pending.0[1].root, Path::new("a"));
        assert_eq!(pending.0[1].state.theme.as_deref(), Some("enamel"));
    }

    #[test]
    fn shutdown_drains_latest_state_and_tracker_without_overwriting_future_versions() {
        let root = std::env::temp_dir().join(format!("klinx-writer-{}", uuid::Uuid::new_v4()));
        let tracker = root.join("settings").join(LAST_WORKSPACE_FILE);
        let first = root.join("first");
        let second = root.join("second");
        for dir in [&first, &second] {
            fs::create_dir_all(dir).unwrap();
        }
        let writer = SessionWriter::start(Some(SettingsRoot::fixture(root.join("settings"))));
        for _ in 0..50 {
            writer.submit(first.clone(), snapshot(&first, "oxide").state);
            writer.submit(second.clone(), snapshot(&second, "arc").state);
        }
        writer.submit(first.clone(), snapshot(&first, "enamel").state);
        writer.finish();
        for (dir, theme) in [(&first, "enamel"), (&second, "arc")] {
            let text = fs::read_to_string(dir.join(".kiln-state.json")).unwrap();
            let state: WorkspaceState = serde_json::from_str(&text).unwrap();
            assert_eq!(state.theme.as_deref(), Some(theme));
        }
        let saved: serde_json::Value =
            serde_json::from_str(&fs::read_to_string(tracker).unwrap()).unwrap();
        assert_eq!(saved["root"], first.to_str().unwrap());
        let future = r#"{"version":2,"custom":"keep"}"#;
        let path = first.join(".kiln-state.json");
        fs::write(&path, future).unwrap();
        assert_eq!(
            save_state(&first, &WorkspaceState::default()),
            Err(WorkspaceError::InvalidRequest)
        );
        assert_eq!(fs::read_to_string(path).unwrap(), future);
        fs::remove_dir_all(root).unwrap();
    }
}
