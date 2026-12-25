//! Paths outside the folder of a pipeline, as on a shared drive.
//!
//! A worker must neither look at nor touch those on this machine. Each is
//! moved into the private directory, where the engine treats it as any other,
//! and moved back wherever its name is shown.
use clinker_plan::config::{PipelineConfig, PipelineNode, SourceConfig};
use std::borrow::Cow;
use std::cell::RefCell;

/// Folders that stand for the top of the disk and for the one above. Names that
/// begin like these are reserved in a test.
const TOP: &str = "klinx_tap_top/";
const ABOVE: &str = "klinx_tap_above/";
/// The same for a drive of Windows, which its letter follows, and for a shared
/// folder, which the names of the computer and the folder follow.
const DRIVE: &str = "klinx_tap_drive_";
const SHARE: &str = "klinx_tap_share/";
const MARKS: [&str; 3] = [TOP, DRIVE, SHARE];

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

thread_local! {
    /// Folders that were moved, with their names as they were written. A place
    /// alone does not tell where a path ends inside a message, or which slashes
    /// it had. A worker prepares one pipeline, on one thread.
    static MOVED: RefCell<Vec<(String, String)>> = const { RefCell::new(Vec::new()) };
}

/// Keep how the folder of a path was written. The first way counts.
fn remember(place: &str, path: &str) {
    let (Some(end), Some(cut)) = (place.rfind('/'), path.rfind(['/', '\\'])) else {
        return;
    };
    let (place, path) = (&place[..=end], &path[..=cut]);
    MOVED.with_borrow_mut(|moved| {
        if !moved.iter().any(|(known, _)| known == place) {
            moved.push((place.to_owned(), path.to_owned()));
        }
    });
}

/// Keep the folder of a file that a search found, which can be below the one
/// that a pattern names.
#[cfg(any(test, feature = "debugger"))]
pub(super) fn found(place: &str) {
    if MARKS.iter().any(|mark| place.starts_with(mark)) {
        let (written, below) = known(place);
        let below = match written.contains('\\') {
            true => below.replace('/', r"\"),
            false => below.to_owned(),
        };
        remember(place, &(written + &below));
    }
}

/// The folder that a text begins with, as it was written, and what follows.
fn known(place: &str) -> (String, &str) {
    let folder = MOVED.with_borrow(|moved| {
        let here = moved.iter().filter(|(known, _)| place.starts_with(known));
        here.max_by_key(|(known, _)| known.len()).cloned()
    });
    if let Some((known, written)) = folder {
        return (written, &place[known.len()..]);
    }
    // Only a folder above the one that was moved.
    let mark = MARKS.iter().find(|mark| place.starts_with(*mark));
    let after = &place[mark.map_or(0, |mark| mark.len())..];
    if place.starts_with(TOP) {
        ("/".to_owned(), after)
    } else if place.starts_with(SHARE) {
        (r"\\".to_owned(), after)
    } else {
        let end = after.find('/').map_or(after.len(), |end| end + 1);
        let letter = after[..end].trim_end_matches('/');
        (format!(r"{letter}:\"), &after[end..])
    }
}

/// Where a path is in the private directory. One that is there stays as it is.
pub(super) fn inside(path: &str) -> Cow<'_, str> {
    let place = place_of(path);
    if MARKS.iter().any(|mark| place.starts_with(mark)) {
        remember(&place, path);
    }
    place
}

fn place_of(path: &str) -> Cow<'_, str> {
    if let Some(place) = of_windows(path) {
        return place.into();
    }
    if let Some(rest) = path.strip_prefix('/') {
        return format!("{TOP}{}", rest.trim_start_matches('/')).into();
    }
    if path.contains('\\') && !path.starts_with('\\') {
        let plain = path.replace('\\', "/");
        return place_of(&plain).into_owned().into();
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
        .replace(&format!("./{ABOVE}"), "../")
        .replace(ABOVE, "../");
    let mut result = String::with_capacity(text.len());
    let mut rest = text.as_str();
    while let Some(at) = MARKS.iter().filter_map(|mark| rest.find(mark)).min() {
        let (before, place) = rest.split_at(at);
        result.push_str(before.strip_suffix("./").unwrap_or(before));
        let (written, after) = known(place);
        result.push_str(&written.replace('\\', slash));
        // What a search found below it goes on in the same way, up to where a
        // message does.
        let ends = |c: char| "\"'`\\,;:()\n".contains(c);
        let (path, after) = after.split_at(after.find(ends).unwrap_or(after.len()));
        result.push_str(&match written.contains('\\') {
            true => path.replace('/', slash),
            false => path.to_owned(),
        });
        rest = after;
    }
    result + rest
}

/// Whether a path leaves no name for a file, as `Z:\` and `in/..` do. The engine
/// takes the last part for the file, also before a `/`.
pub(super) fn names_folder(place: &str) -> bool {
    let place = place.trim_start_matches("./");
    // The letter of a drive is no folder, nor are the two names of a share.
    let below = if let Some(drive) = place.strip_prefix(DRIVE) {
        drive.split_once('/').map_or("", |(_, below)| below)
    } else if let Some(share) = place.strip_prefix(SHARE) {
        share.splitn(3, '/').nth(2).unwrap_or("")
    } else {
        place.strip_prefix(TOP).unwrap_or(place)
    };
    let below = below.trim_start_matches(ABOVE);
    std::path::Path::new(below).file_name().is_none()
}

/// The name of a file for the rules of a test. The functions that take a path
/// apart go by `/` on this machine, so the last two parts of a Windows path
/// follow one: its file and the folder of that. `shown` writes it as Windows
/// does.
#[cfg(any(test, feature = "debugger"))]
pub(super) fn for_rules(place: &str) -> String {
    let mut name = outside(place);
    if place.contains(DRIVE) || place.contains(SHARE) {
        let ends: Vec<_> = name.rmatch_indices('\\').map(|(at, _)| at).collect();
        // The first two belong to the name of a share.
        let within = |at: &&usize| **at > 1;
        for &at in ends.iter().filter(within).take(2) {
            name.replace_range(at..=at, "/");
        }
    }
    name
}

/// JSON with the names that `for_rules` gave these places written as they are.
#[cfg(any(test, feature = "debugger"))]
pub(super) fn shown(json: Vec<u8>, places: &[String]) -> Vec<u8> {
    let mut names = Vec::new();
    for place in places {
        let pair = [for_rules(place), outside(place)];
        if pair[0] == pair[1] {
            continue;
        }
        let cut = |name: &String| name.rfind(['/', '\\']).unwrap_or(0);
        let folder = [0, 1].map(|i| pair[i][..cut(&pair[i])].to_owned());
        names.push(pair.map(|name| name.replace('\\', r"\\")));
        // The folder alone is only taken for one if it is all of a value,
        // because it can be the beginning of others.
        let folder = folder.map(|name| format!("\"{}\"", name.replace('\\', r"\\")));
        if folder[0] != folder[1] && !names.contains(&folder) {
            names.push(folder);
        }
    }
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
    let top = |place: &String| MARKS.iter().any(|top| place.starts_with(top));
    places.peek().is_some() && places.all(top)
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
        } else if path.contains('\\') && !path.starts_with('\\') {
            // `..\` stays the way up that it is, which the engine refuses in
            // the path of a single file as it does `../`.
            *path = path.replace('\\', "/");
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
    fn a_path_without_a_name_for_a_file_is_told_in_any_place() {
        for path in [
            "/",
            "//",
            "/.",
            ".",
            "..",
            "in/..",
            "../",
            "",
            r"..\",
            r"z:\.",
            r"Z:\",
            "Z:/",
            r"\\srv\share",
            r"\\srv\share\",
            r"\\srv\share\.",
            r"\\srv",
        ] {
            assert!(names_folder(&inside(path)), "{path}");
        }
        for path in [
            "/a",
            "/a/",
            "a.csv",
            "./a",
            "../a",
            r"..\a",
            r"Z:\a",
            r"Z:\in\",
            r"\\srv\share\a",
        ] {
            assert!(!names_folder(&inside(path)), "{path}");
        }
    }

    #[test]
    fn a_path_elsewhere_has_a_place_and_gets_its_name_back() {
        for (path, place) in [
            (
                "/mnt/share/in/a_*.csv",
                "klinx_tap_top/mnt/share/in/a_*.csv",
            ),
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
            let (used_folder, used_name) = used.rsplit_once('/').unwrap();
            assert_eq!(used_name, name);
            assert_eq!(
                std::path::Path::new(used_folder).file_name().unwrap(),
                folder.rsplit_once('\\').map_or(folder, |(_, last)| last)
            );
            let record = |name: &str, folder: &str| {
                serde_json::json!({ "from": name, "in": folder, "note": format!("{used_folder}/x") })
                    .to_string()
                    .into_bytes()
            };
            assert_eq!(
                shown(record(&used, used_folder), &[place.into_owned()]),
                record(path, folder)
            );
        }
        for path in [
            r"Z:\orders (new)\a_1.csv",
            r"Z:\Smith, Jones's\in\a_1.csv",
            "Z:/orders/in/a_1.csv",
            "//files/orders/a_1.csv",
            "/mnt/a (b)/a_1.csv",
        ] {
            let place = inside(path);
            assert_eq!(
                outside(&format!("no {place}: b/c")),
                format!("no {path}: b/c")
            );
            assert_eq!(inside(&for_rules(&place)), place);
        }
        // A search goes on below the folder of a pattern.
        inside(r"Z:\all (of them)\**\*.csv");
        let below = "klinx_tap_drive_Z/all (of them)/may, june/a.csv";
        found(below);
        assert_eq!(outside(below), r"Z:\all (of them)\may, june\a.csv");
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
