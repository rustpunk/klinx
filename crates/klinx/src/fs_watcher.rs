//! A workspace subscription coalesces paths until the backend drains them.
//! A burst that exceeds the bound becomes one invalidation of the whole tree.

use notify::{Event, RecommendedWatcher, RecursiveMode, Watcher};
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use tokio::sync::Notify;

const MAX_PATHS: usize = 1024;

#[derive(Default)]
pub(crate) struct Pending {
    pub paths: BTreeSet<PathBuf>,
    pub rescan: bool,
}

impl Pending {
    fn record(&mut self, root: &Path, external: &[PathBuf], event: notify::Result<Event>) {
        if self.rescan {
            return;
        }
        let Ok(event) = event else {
            self.rescan = true;
            return;
        };
        if event.need_rescan() || event.paths.is_empty() {
            self.rescan = true;
            return;
        }
        if event.kind.is_access() {
            return;
        }
        for path in event.paths {
            // Observe only published metadata. Git status takes an index lock
            // and must not wake the monitor for its own temporary files.
            let metadata = path
                .strip_prefix(root)
                .ok()
                .and_then(|p| p.strip_prefix(".git").ok())
                .or_else(|| external.iter().find_map(|dir| path.strip_prefix(dir).ok()));
            if let Some(metadata) = metadata {
                if metadata.as_os_str().is_empty()
                    || ["HEAD", "index", "packed-refs"]
                        .iter()
                        .any(|p| metadata == Path::new(p))
                    || (metadata.starts_with("refs")
                        && metadata.extension().is_none_or(|ext| ext != "lock"))
                {
                    self.rescan = true;
                    break;
                }
                continue;
            }
            if !path.starts_with(root) {
                self.rescan = true;
                break;
            }
            self.paths.insert(path);
            if self.paths.len() > MAX_PATHS {
                self.paths.clear();
                self.rescan = true;
                break;
            }
        }
    }
}

pub(crate) struct Watch {
    _watcher: RecommendedWatcher,
    pending: Arc<Mutex<Pending>>,
}

impl Watch {
    pub fn start(root: &Path, external: &[PathBuf], wake: Arc<Notify>) -> notify::Result<Self> {
        let pending = Arc::<Mutex<Pending>>::default();
        let queue = pending.clone();
        let base = root.to_path_buf();
        let metadata = external.to_vec();
        let mut watcher = notify::recommended_watcher(move |event| {
            let Ok(mut batch) = queue.lock() else { return };
            let empty = !batch.rescan && batch.paths.is_empty();
            batch.record(&base, &metadata, event);
            if empty && (batch.rescan || !batch.paths.is_empty()) {
                wake.notify_one();
            }
        })?;
        watcher.watch(root, RecursiveMode::Recursive)?;
        // Secondary watches are best effort. A missing or inaccessible refs
        // directory should not disable the selected workspace subscription.
        for dir in external {
            let _ = watcher.watch(dir, RecursiveMode::NonRecursive);
            let _ = watcher.watch(&dir.join("refs"), RecursiveMode::Recursive);
        }
        Ok(Self {
            _watcher: watcher,
            pending,
        })
    }

    pub fn drain(&self) -> Option<Pending> {
        Some(std::mem::take(&mut *self.pending.lock().ok()?))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use notify::event::{AccessKind, EventKind};

    #[test]
    fn ignore_reads_and_git_locks_but_invalidate_published_refs() {
        let root = Path::new("repo");
        let mut pending = Pending::default();
        pending.record(
            root,
            &[],
            Ok(Event::new(EventKind::Access(AccessKind::Read)).add_path(root.join("orders.yaml"))),
        );
        for name in [
            ".git/index.lock",
            ".git/objects/ab/content",
            ".git/refs/heads/main.lock",
        ] {
            pending.record(root, &[], Ok(Event::default().add_path(root.join(name))));
        }
        assert!(!pending.rescan && pending.paths.is_empty());
        for name in [".git/HEAD", ".git/refs/heads/main", ".git/index"] {
            pending.record(root, &[], Ok(Event::default().add_path(root.join(name))));
            assert!(pending.rescan && pending.paths.is_empty());
            pending = Pending::default();
        }
    }

    #[test]
    fn linked_metadata_only_invalidates_without_publishing_external_paths() {
        let root = Path::new("linked/pipelines");
        let external = [
            PathBuf::from("repo/.git/worktrees/linked"),
            PathBuf::from("repo/.git"),
        ];
        let mut pending = Pending::default();
        pending.record(
            root,
            &external,
            Ok(Event::default().add_path(external[0].join("index.lock"))),
        );
        assert!(!pending.rescan && pending.paths.is_empty());
        for path in [external[0].join("HEAD"), external[1].join("refs/heads/dev")] {
            pending.record(root, &external, Ok(Event::default().add_path(path)));
            assert!(pending.rescan && pending.paths.is_empty());
            pending = Pending::default();
        }
    }

    #[test]
    fn coalesce_paths_and_bound_bursts() {
        let root = Path::new("repo");
        let mut batch = Pending::default();
        for i in 0..MAX_PATHS * 2 {
            batch.record(
                root,
                &[],
                Ok(Event::default().add_path(root.join((i / 2).to_string()))),
            );
        }
        assert_eq!(batch.paths.len(), MAX_PATHS);
        assert!(!batch.rescan);
        batch.record(root, &[], Ok(Event::default().add_path(root.join("extra"))));
        assert!(batch.rescan && batch.paths.is_empty());
    }
}
