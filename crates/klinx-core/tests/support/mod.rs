//! Native-only composition fixtures for the filesystem-based planner.
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};

pub(crate) struct Composition(PathBuf);

impl Composition {
    pub(crate) fn new(name: &str, yaml: &str) -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let root = loop {
            let id = NEXT.fetch_add(1, Ordering::Relaxed);
            let path =
                std::env::temp_dir().join(format!("klinx-composition-{}-{id}", std::process::id()));
            match std::fs::create_dir(&path) {
                Ok(()) => break Self(path),
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(e) => panic!("create composition fixture: {e}"),
            }
        };
        std::fs::write(root.0.join(name), yaml).expect("write composition fixture");
        root
    }

    pub(crate) fn context(&self) -> clinker_plan::config::CompileContext {
        clinker_plan::config::CompileContext::new(self.0.clone())
    }
}

impl Drop for Composition {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}
