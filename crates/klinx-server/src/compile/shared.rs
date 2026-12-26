//! Shared steps that a pipeline runs from files of its own workspace. A client
//! sends those files along, because a worker sees nothing of the workspace.
use super::Schemas;
use clinker_plan::config::PipelineConfig;
use klinx_core::snapshot::{SharedProblem, SharedSteps, shared_steps};
use std::io::{self, Write};
use std::path::Path;

/// Find the shared steps of a draft among the files sent with it, and put them
/// where the engine looks for them. `root` is private to this worker.
pub(super) fn put(
    text: &str,
    config: &PipelineConfig,
    files: &Schemas,
    root: &Path,
) -> Result<SharedSteps, SharedProblem> {
    let steps = shared_steps(text, config, files)?;
    let write = |path: &str, text: &str| -> io::Result<()> {
        let place = root.join(path);
        std::fs::create_dir_all(place.parent().unwrap_or(root))?;
        std::fs::File::create_new(place)?.write_all(text.as_bytes())
    };
    for (path, file) in &steps.files {
        write(path, &file.text).map_err(|_| SharedProblem::Unfit(Some(path.clone())))?;
    }
    Ok(steps)
}

pub(super) fn message(problem: &SharedProblem) -> String {
    match problem {
        SharedProblem::Missing(path) => format!("Klinx could not open the shared steps in {path}."),
        SharedProblem::Unreadable { path, detail } => {
            format!("The file {path} does not hold shared steps that can be read. {detail}")
        }
        SharedProblem::Unfit(path) => format!(
            "{} shared steps in a way that cannot be checked here.",
            path.as_deref()
                .map_or("This pipeline runs".into(), |path| format!("{path} uses"))
        ),
    }
}
