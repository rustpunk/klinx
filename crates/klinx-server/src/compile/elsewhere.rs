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
/// The same for a drive of Windows, which its letter follows, and for a shared
/// folder, which the names of the computer and the folder follow.
const DRIVE: &str = "klinx_tap_drive_";
const SHARE: &str = "klinx_tap_share/";

/// The place of a path that Windows takes from the top of a drive or a share.
/// `Z:a.csv` is none, because it goes by the folder a program is in.
fn of_windows(path: &str) -> Option<String> {
    let plain = path.replace('\\', "/");
    if let Some(share) = path.strip_prefix(r"\\") {
        let named = share.starts_with(|c: char| c.is_alphanumeric());
        return named.then(|| format!("{SHARE}{}", &plain[2..]));
    }
    let letter = path.chars().next().filter(char::is_ascii_alphabetic)?;
    let rest = plain[1..].strip_prefix(":/")?;
    Some(format!("{DRIVE}{letter}/{}", rest.trim_start_matches('/')))
}

/// Where a path is in the private directory. One that is there stays as it is.
pub(super) fn inside(path: &str) -> Cow<'_, str> {
    if let Some(place) = of_windows(path) {
        return place.into();
    }
    if let Some(rest) = path.strip_prefix('/') {
        return format!("{TOP}{}", rest.trim_start_matches('/')).into();
    }
    if path.contains('\\') && !path.starts_with('\\') {
        let plain = path.replace('\\', "/");
        return inside(&plain).into_owned().into();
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
#[cfg(any(test, feature = "debugger"))]
pub(super) fn outside(text: &str) -> String {
    put_back(text, r"\")
}

/// The same for a JSON document, where a backslash is written twice.
pub(super) fn outside_json(text: &str) -> String {
    put_back(text, r"\\")
}

fn put_back(text: &str, slash: &str) -> String {
    let text = text
        .replace(&format!("./{TOP}"), "/")
        .replace(TOP, "/")
        .replace(&format!("./{ABOVE}"), "../")
        .replace(ABOVE, "../");
    let mut result = String::with_capacity(text.len());
    let mut rest = text.as_str();
    while let Some(at) = [DRIVE, SHARE].iter().filter_map(|m| rest.find(m)).min() {
        let (before, found) = rest.split_at(at);
        result.push_str(before.strip_suffix("./").unwrap_or(before));
        // The path ends where a message goes on.
        let ends = |c: char| "\"'`\\,;:()\n".contains(c);
        let (path, after) = found.split_at(found.find(ends).unwrap_or(found.len()));
        let path = match path.strip_prefix(DRIVE) {
            Some(drive) => drive.replacen('/', ":/", 1),
            None => path.replacen(SHARE, "//", 1),
        };
        result.push_str(&path.replace('/', slash));
        rest = after;
    }
    result + rest
}

/// The name of a file for the rules of a test. The functions that take a path
/// apart go by `/` on this machine, so the last part of a Windows path follows
/// one. `shown` writes it as Windows does.
#[cfg(any(test, feature = "debugger"))]
pub(super) fn for_rules(place: &str) -> String {
    let mut name = outside(place);
    if (place.contains(DRIVE) || place.contains(SHARE))
        && let Some(at) = name.rfind('\\')
    {
        name.replace_range(at..=at, "/");
    }
    name
}

/// JSON with the names that `for_rules` gave these places written as they are.
#[cfg(any(test, feature = "debugger"))]
pub(super) fn shown(json: Vec<u8>, places: &[String]) -> Vec<u8> {
    let names = places.iter().filter_map(|place| {
        let (used, real) = (for_rules(place), outside(place));
        (used != real).then(|| [used, real].map(|name| name.replace('\\', r"\\")))
    });
    let names: Vec<_> = names.collect();
    if names.is_empty() {
        return json;
    }
    match String::from_utf8(json) {
        Ok(text) => {
            let write = |text: String, [used, real]: &[String; 2]| text.replace(used, real);
            names.iter().fold(text, write).into_bytes()
        }
        Err(other) => other.into_bytes(),
    }
}

/// Whether a path begins at the top of a disk.
pub(super) fn at_top(path: &str) -> bool {
    path.starts_with('/') || of_windows(path).is_some()
}

/// Whether a source reads only from the top of a disk, once `move_in` was here.
/// Such paths are the same in whichever folder a run is started.
#[cfg(feature = "debugger")]
pub(super) fn only_from_top(source: &SourceConfig) -> bool {
    let mut places = (source.glob.iter())
        .chain(&source.path)
        .chain(source.paths.iter().flatten())
        .peekable();
    let top = |place: &String| [TOP, DRIVE, SHARE].iter().any(|top| place.starts_with(top));
    places.peek().is_some() && places.all(top)
}

/// Move the paths of a pipeline that begin at the top of the disk, and patterns
/// that begin above its folder. The engine allows those, but no single file
/// there. Tells whether there were any.
pub(super) fn move_in(config: &mut PipelineConfig) -> bool {
    let mut moved = false;
    let mut top = |path: &mut String| {
        if at_top(path) || path.contains('\\') {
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
            // An `exclude` is held against paths written with `/`, also on
            // Windows, so one with a backslash rules out nothing.
            let excluded = source.exclude.iter_mut().flatten();
            let excluded = excluded.filter(|pattern| !pattern.contains('\\'));
            for pattern in source.glob.iter_mut().chain(excluded) {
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
    } else {
        let near = source
            .paths
            .iter_mut()
            .flatten()
            .filter(|path| !at_top(path));
        near.for_each(|path| *path = path.replace('\\', "/"));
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
        for (path, place) in [
            (r"Z:\in\a_*.csv", "klinx_tap_drive_Z/in/a_*.csv"),
            ("z:/in/a.csv", "klinx_tap_drive_z/in/a.csv"),
            (
                r"\\files\daily in\a.csv",
                "klinx_tap_share/files/daily in/a.csv",
            ),
            (r"in\a.csv", "in/a.csv"),
            (r"..\in\*.csv", "klinx_tap_above/in/*.csv"),
        ] {
            assert_eq!(inside(path), place);
        }
        for path in [r"Z:\in\a_*.csv", r"\\files\daily in\a.csv", r"Z:\a.csv"] {
            let place = inside(path);
            assert_eq!(outside(&place), path);
            assert_eq!(
                outside(&format!("no ./{place}: b/c")),
                format!("no {path}: b/c")
            );
            let told = serde_json::json!([place, "a/b"]).to_string();
            assert_eq!(
                outside_json(&told),
                serde_json::json!([path, "a/b"]).to_string()
            );
            let used = for_rules(&place);
            assert_eq!(inside(&used), place);
            let (folder, name) = path.rsplit_once('\\').unwrap();
            assert_eq!(used, format!("{folder}/{name}"));
            let record = serde_json::json!({ "from": used }).to_string().into_bytes();
            assert_eq!(
                shown(record, &[place.into_owned()]),
                serde_json::json!({ "from": path }).to_string().into_bytes()
            );
        }
        for path in ["Z:a.csv", r"\in\a.csv", r"\\?\Z:\a.csv"] {
            assert!(matches!(inside(path), Cow::Borrowed(_)), "{path}");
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
