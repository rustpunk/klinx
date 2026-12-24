//! Paths outside the folder of a pipeline, as on a shared drive.
//!
//! A worker must neither look at nor touch those on this machine. Each is
//! moved into the private directory, where the engine treats it as any other,
//! and moved back wherever its name is shown.
use clinker_plan::config::{PipelineConfig, PipelineNode, SourceConfig};
use std::borrow::Cow;

/// Folders that stand for the top of the disk and for the one above. Names that
/// begin like these are reserved in a test.
const TOP: &str = "klinx_tap_top/";
const ABOVE: &str = "klinx_tap_above/";

/// Where a path is in the private directory. One that is there stays as it is.
pub(super) fn inside(path: &str) -> Cow<'_, str> {
    if let Some(rest) = path.strip_prefix('/') {
        return format!("{TOP}{}", rest.trim_start_matches('/')).into();
    }
    let (mut rest, mut levels) = (path, 0);
    loop {
        rest = rest.trim_start_matches("./");
        let Some(next) = rest.strip_prefix("../") else {
            break;
        };
        (rest, levels) = (next, levels + 1);
    }
    match levels {
        0 => path.into(),
        _ => format!("{}{rest}", ABOVE.repeat(levels)).into(),
    }
}

/// A text with the paths that such places stand for.
pub(super) fn outside(text: &str) -> String {
    text.replace(&format!("./{TOP}"), "/")
        .replace(TOP, "/")
        .replace(&format!("./{ABOVE}"), "../")
        .replace(ABOVE, "../")
}

fn at_top(path: &str) -> bool {
    path.starts_with('/')
}

/// Move the paths of a pipeline that begin at the top of the disk, and patterns
/// that begin above its folder. The engine allows those, but no single file
/// there. Tells whether there were any.
pub(super) fn move_in(config: &mut PipelineConfig) -> bool {
    let mut moved = false;
    let mut top = |path: &mut String| {
        if at_top(path) {
            *path = inside(path).into_owned();
            moved = true;
        }
    };
    let handling = &mut config.error_handling;
    if let Some(dlq) = &mut handling.dlq {
        let each = dlq.per_source.values_mut().filter_map(|s| s.path.as_mut());
        dlq.path.iter_mut().chain(each).for_each(&mut top);
    }
    if let Some(metrics) = &mut config.pipeline.metrics {
        metrics.spool_dir.iter_mut().for_each(&mut top);
    }
    for node in &mut config.nodes {
        match &mut node.value {
            PipelineNode::Source { config, .. } => source(&mut config.source, &mut top),
            PipelineNode::Sink { config, .. } => top(&mut config.sink.path),
            _ => {}
        }
    }
    for node in &mut config.nodes {
        if let PipelineNode::Source { config, .. } = &mut node.value {
            let source = &mut config.source;
            for pattern in source
                .glob
                .iter_mut()
                .chain(source.exclude.iter_mut().flatten())
            {
                if let Cow::Owned(place) = inside(pattern) {
                    *pattern = place;
                    moved = true;
                }
            }
        }
    }
    moved
}

fn source(source: &mut SourceConfig, top: &mut impl FnMut(&mut String)) {
    source.path.iter_mut().for_each(&mut *top);
    // They are read in the order of their paths, which moving only some of them
    // would change.
    if let Some(paths) = &mut source.paths
        && paths.iter().all(|path| at_top(path))
    {
        paths.iter_mut().for_each(top);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_path_elsewhere_has_a_place_and_gets_its_name_back() {
        for (path, place) in [
            (
                "/mnt/share/in/a_*.csv",
                "klinx_tap_top/mnt/share/in/a_*.csv",
            ),
            ("//share/a.csv", "klinx_tap_top/share/a.csv"),
            ("../in/*.csv", "klinx_tap_above/in/*.csv"),
            ("./../../*.csv", "klinx_tap_above/klinx_tap_above/*.csv"),
        ] {
            assert_eq!(inside(path), place);
        }
        for path in ["a.csv", "./in/a.csv", "..a/b.csv", "in/../a.csv", ""] {
            assert!(matches!(inside(path), Cow::Borrowed(same) if same == path));
        }
        for path in ["/mnt/share/in/a_*.csv", "../in/*.csv", "../../*.csv", "./a"] {
            assert_eq!(outside(&inside(path)), path);
            assert_eq!(
                outside(&format!("no ./{}", inside(path))),
                format!("no {}", if path == "./a" { "././a" } else { path })
            );
        }
    }
}
