//! Which of the files of a test a source reads.
//!
//! The engine's own search decides, as it does for a real run. It is given a
//! folder that holds only the files of one source, so that neither the private
//! directory nor the files of other sources can match a pattern.
use super::{Refusal, Upload};
use crate::compile::elsewhere;
use clinker_plan::config::{
    FileListingControls, FileSortKey, SourceConfig,
    discovery::{DiscoveryError, discover},
};
use serde::{Deserialize, Serialize};
use std::{
    collections::HashSet,
    fs::File,
    io,
    path::{Component, Path, PathBuf},
    time::{Duration, SystemTime},
};

/// Why the files given for a source cannot stand for what it reads.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Unfit {
    /// It names a single file, and the test has several.
    Several,
    /// It lists files that the test does not have.
    Missing(Vec<String>),
    /// It lists files of the same name in different folders.
    Alike(String),
    /// None of them has a name, age or size that it reads.
    None,
    /// The pattern leaves the folder open, and none was found in which it reads
    /// any of them. A real run may.
    Folder,
    /// Its `regex` names a drive or a shared folder. The engine holds one only
    /// against files in the folder of the pipeline and below.
    Outside,
    /// It reads the oldest or newest first by when they were made, which a
    /// browser does not tell.
    Created,
    /// It goes by the age of its files, and that of one is not known.
    Age,
}

/// What a source reads of the files it was given.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) struct Read {
    pub stage: String,
    /// In the order it reads them, named as its rules see them.
    pub files: Vec<String>,
    /// The names of those it does not read.
    pub left_out: Vec<String>,
    /// A pattern leaves open which folder they are in, so a real run can find
    /// them under other paths, in another order, or not the same ones.
    #[serde(default)]
    pub guessed: bool,
    /// Its `exclude` rules out other files, or its `regex` finds none, for a
    /// pipeline that is named in another way on the command line.
    #[serde(default)]
    pub by_start: bool,
    /// Files changed at the same moment, as far as a browser tells, are put in
    /// order by that moment.
    #[serde(default)]
    pub tied: bool,
}

/// A file as a source reads it, with the place of its text among the uploads.
pub(super) type Chosen = Vec<(String, usize)>;

/// Search the files of one source as a run would. `folder` is a new directory
/// for them inside the private one.
pub(super) fn choose(
    source: &SourceConfig,
    stage: &str,
    uploads: &[Upload],
    folder: &Path,
) -> Result<(Chosen, Read), Refusal> {
    let unfit = |why| Refusal::Files {
        stage: stage.to_owned(),
        why,
    };
    let failed = |e: io::Error| Refusal::Invalid(format!("The test could not be prepared: {e}"));
    if guesses(source).is_empty() {
        return Err(unfit(Unfit::Outside));
    }
    let mut places = places(source, uploads).map_err(unfit)?;
    let open = folder_is_open(source);
    let none = || unfit(if open { Unfit::Folder } else { Unfit::None });
    let by_creation = source
        .files
        .as_ref()
        .is_some_and(|f| matches!(f.sort_by, Some(FileSortKey::Created)));
    if by_creation && uploads.len() > 1 {
        return Err(unfit(Unfit::Created));
    }
    if goes_by_age(source, uploads.len()) && uploads.iter().any(|u| u.modified.is_none()) {
        return Err(unfit(Unfit::Age));
    }
    if open {
        settle(
            source,
            uploads,
            &mut places,
            &folder.with_extension("guess"),
        )?;
    }
    std::fs::create_dir(folder).map_err(failed)?;
    for (place, upload) in &places {
        if !stays_inside(place) {
            return Err(unfit(Unfit::Folder));
        }
        write(&folder.join(place), &uploads[*upload]).map_err(failed)?;
    }
    let found = search(source, folder)?;
    let mut chosen = vec![];
    for path in &found {
        elsewhere::found(&path.to_string_lossy());
        let upload = places.iter().find(|(place, _)| same(place, path));
        let (_, upload) = upload.ok_or(Refusal::Engine)?;
        chosen.push((path.to_string_lossy().into_owned(), *upload));
    }
    if chosen.is_empty() {
        return Err(none());
    }
    let left_out = uploads
        .iter()
        .enumerate()
        .filter(|(at, _)| !chosen.iter().any(|(_, upload)| upload == at))
        .map(|(_, upload)| upload.name.clone())
        .collect();
    let read = Read {
        stage: stage.to_owned(),
        files: chosen.iter().map(|(path, _)| path.clone()).collect(),
        left_out,
        guessed: open,
        // The engine finds nothing for a `regex` if the pipeline was typed as a
        // bare file name.
        by_start: source.regex.is_some() || (!open && goes_by_start(source, folder, &found)?),
        tied: goes_by_order_of_age(source) && tied(uploads),
    };
    Ok((chosen, read))
}

/// A folder guessed for a pattern must not lead out of the one it is made in.
fn stays_inside(place: &str) -> bool {
    let inside = |part| matches!(part, Component::CurDir | Component::Normal(_));
    Path::new(place).components().all(inside)
}

/// Whether a search found the file at this place. It drops the "./" that a
/// pattern begins with.
fn same(place: &str, path: &Path) -> bool {
    let bare = |path: &Path| path.strip_prefix(".").unwrap_or(path).to_owned();
    bare(Path::new(place)) == bare(path)
}

/// The files in a folder that a source reads, in its order.
fn search(source: &SourceConfig, folder: &Path) -> Result<Vec<PathBuf>, Refusal> {
    // A `regex` finds nothing for a pipeline run by its file name alone. Do as
    // for one run as `./name.yaml`, where its files begin with "./".
    let base = if source.regex.is_some() { "." } else { "" };
    search_as(source, folder, Path::new(base))
}

/// The same for a pipeline whose folder is `base` from the one `clinker` is
/// started in, `from`.
fn search_as(source: &SourceConfig, from: &Path, base: &Path) -> Result<Vec<PathBuf>, Refusal> {
    let failed = |e: io::Error| Refusal::Invalid(format!("The test could not be prepared: {e}"));
    // The engine names files by the pipeline's folder, which is the current one
    // for a pipeline run by its file name. Search from inside, so the private
    // directory is not part of what a pattern has to match.
    let home = std::env::current_dir().map_err(failed)?;
    std::env::set_current_dir(from).map_err(failed)?;
    let found = discover(source, base);
    std::env::set_current_dir(home).map_err(failed)?;
    match found {
        Ok(found) => Ok(found.files().iter().map(|f| f.path.clone()).collect()),
        Err(DiscoveryError::NoMatch { .. }) => Ok(vec![]),
        Err(e) => Err(Refusal::Invalid(e.to_string())),
    }
}

/// Whether a run started in another folder, or with "./" before the name of the
/// pipeline, reads other files than those `found`. The engine holds an `exclude`
/// against the whole path, with the folder of the pipeline as it was typed.
fn goes_by_start(source: &SourceConfig, folder: &Path, found: &[PathBuf]) -> Result<bool, Refusal> {
    if source.exclude.is_none() || elsewhere::only_from_top(source) {
        return Ok(false);
    }
    let (Some(above), Some(name)) = (folder.parent(), folder.file_name()) else {
        return Err(Refusal::Engine);
    };
    for (from, base) in [(folder, Path::new(".")), (above, Path::new(name))] {
        let other = search_as(source, from, base)?;
        let within = |path: &PathBuf| path.strip_prefix(base).unwrap_or(path).to_owned();
        let differs = |(a, b): (&PathBuf, &PathBuf)| !same(&a.to_string_lossy(), &within(b));
        if other.len() != found.len() || found.iter().zip(&other).any(differs) {
            return Ok(true);
        }
    }
    Ok(false)
}

fn goes_by_order_of_age(source: &SourceConfig) -> bool {
    let sort = source.files.as_ref().and_then(|f| f.sort_by);
    matches!(sort, Some(FileSortKey::Modified))
}

/// A browser tells ages in whole milliseconds, and the engine compares all that
/// the disk keeps.
fn tied(uploads: &[Upload]) -> bool {
    let mut seen = HashSet::new();
    !uploads.iter().all(|upload| seen.insert(upload.modified))
}

/// Move each file to the first guessed folder in which the pattern takes its
/// name. One that fits in none stays where it is. `folder` is used for a trial
/// and removed.
fn settle(
    source: &SourceConfig,
    uploads: &[Upload],
    places: &mut [(String, usize)],
    folder: &Path,
) -> Result<(), Refusal> {
    let failed = |e: io::Error| Refusal::Invalid(format!("The test could not be prepared: {e}"));
    let mut folders = guesses(source);
    folders.retain(|guess| stays_inside(guess));
    if folders.len() < 2 {
        return Ok(());
    }
    std::fs::create_dir(folder).map_err(failed)?;
    for guess in &folders {
        let within = folder.join(guess);
        std::fs::create_dir_all(&within).map_err(failed)?;
        for upload in uploads {
            File::create(within.join(&upload.name)).map_err(failed)?;
        }
    }
    // What these files hold and how old they are is judged later.
    let by_name = SourceConfig {
        min_size: None,
        max_size: None,
        modified_after: None,
        modified_before: None,
        files: source.files.clone().map(|files| FileListingControls {
            recursive: files.recursive,
            ..Default::default()
        }),
        ..source.clone()
    };
    let bare = |path: &Path| path.strip_prefix(".").unwrap_or(path).to_owned();
    let found: HashSet<PathBuf> = (search(&by_name, folder)?.iter())
        .map(|path| bare(path))
        .collect();
    for (place, upload) in places {
        let name = &uploads[*upload].name;
        let mut fitting = folders.iter().map(|guess| format!("{guess}{name}"));
        if let Some(fits) = fitting.find(|at| found.contains(&bare(Path::new(at)))) {
            *place = fits;
        }
    }
    std::fs::remove_dir_all(folder).map_err(failed)
}

/// Where each file would be for a real run to find it, as far as its name and
/// the settings of the source tell.
fn places(source: &SourceConfig, uploads: &[Upload]) -> Result<Vec<(String, usize)>, Unfit> {
    let listed: Vec<&String> = (source.path.iter())
        .chain(source.paths.iter().flatten())
        .collect();
    let name = |path: &str| {
        let name = Path::new(path).file_name().unwrap_or_default();
        name.to_string_lossy().into_owned()
    };
    match listed.as_slice() {
        [] => {
            let folder = guesses(source).swap_remove(0);
            let place = |(at, upload): (usize, &Upload)| (format!("{folder}{}", upload.name), at);
            Ok(uploads.iter().enumerate().map(place).collect())
        }
        // A file of any name can stand for the only one it reads.
        [only] if uploads.len() == 1 => Ok(vec![((*only).clone(), 0)]),
        [_] if source.path.is_some() => Err(Unfit::Several),
        several => {
            let mut places: Vec<(String, usize)> = vec![];
            let mut missing = vec![];
            for path in several {
                let wanted = name(path);
                let taken = |place: &str| name(place) == wanted && !same(place, Path::new(path));
                if places.iter().any(|(place, _)| taken(place)) {
                    return Err(Unfit::Alike(wanted));
                }
                match uploads.iter().position(|u| u.name == wanted) {
                    Some(at) => places.push(((*path).clone(), at)),
                    None => missing.push(wanted),
                }
            }
            if missing.is_empty() {
                Ok(places)
            } else {
                Err(Unfit::Missing(missing))
            }
        }
    }
}

/// Make a file of this length and age. Its text is not needed to find it.
fn write(path: &Path, upload: &Upload) -> io::Result<()> {
    if let Some(folder) = path.parent() {
        std::fs::create_dir_all(folder)?;
    }
    let file = File::create(path)?;
    file.set_len(upload.size())?;
    if let Some(at) = upload.modified {
        file.set_modified(SystemTime::UNIX_EPOCH + Duration::from_millis(at))?;
    }
    Ok(())
}

/// Whether the age of these files decides which of them it reads, or when.
fn goes_by_age(source: &SourceConfig, files: usize) -> bool {
    source.modified_after.is_some()
        || source.modified_before.is_some()
        || (files > 1 && goes_by_order_of_age(source))
}

/// The sources that count the age of their files from the start of a run, by
/// name. The engine keeps only the time it works out from that.
pub(super) fn aging(text: &str) -> HashSet<String> {
    let document: serde_json::Value = clinker_plan::yaml::from_str(text).unwrap_or_default();
    let relative = |limit: &serde_json::Value| {
        limit
            .as_str()
            .is_some_and(|text| !text.trim().is_empty() && !text.contains(':'))
    };
    (document["nodes"].as_array().into_iter().flatten())
        .filter(|node| {
            let config = &node["config"];
            relative(&config["modified_after"]) || relative(&config["modified_before"])
        })
        .filter_map(|node| node["name"].as_str().map(str::to_owned))
        .collect()
}

/// Whether files in more than one folder can fit the pattern. An expression is
/// tried on every path below the pipeline, so it always leaves that open.
fn folder_is_open(source: &SourceConfig) -> bool {
    let folder = source
        .glob
        .as_deref()
        .and_then(|glob| glob.rsplit_once('/'));
    // `[[]` is how a pattern writes a bracket in the name of a folder.
    let open = |folder: &str| folder.replace("[[]", "").contains(['*', '?', '[']);
    source.regex.is_some() || folder.is_some_and(|(folder, _)| open(folder))
}

/// How many folders to try for one pattern.
const GUESSES: usize = 32;

/// What to write where a pattern takes any character. More than one, because an
/// `exclude` can rule out a folder, and a class can.
const FILLERS: [char; 5] = ['x', 'a', '0', 'A', '-'];

/// Folders that may fit the pattern of a source, the likeliest first, each with
/// a slash at its end. None has to be right: the engine tells which of them it
/// searches, and a test says that they are guesses. There is always one, except
/// for a `regex` that only names drives.
fn guesses(source: &SourceConfig) -> Vec<String> {
    let mut folders: Vec<String> = vec![];
    for filler in FILLERS {
        let found = match (&source.glob, &source.regex) {
            (Some(glob), _) => vec![glob_folder(glob, filler)],
            (_, Some(regex)) => regex_folders(regex, filler),
            _ => vec![String::new()],
        };
        for folder in found {
            if !folders.contains(&folder) {
                folders.push(folder);
            }
        }
    }
    folders.truncate(GUESSES);
    folders
}

/// A folder that fits the folder part of a `glob`, with a slash at its end.
fn glob_folder(pattern: &str, filler: char) -> String {
    let Some((folders, _)) = pattern.rsplit_once('/') else {
        return String::new();
    };
    let mut result = String::new();
    // Any number of folders fits `**`, also none.
    for part in folders.split('/').filter(|part| *part != "**") {
        let mut chars = part.chars().peekable();
        while let Some(c) = chars.next() {
            match c {
                '*' | '?' => result.push(filler),
                '[' => {
                    let not = chars.next_if_eq(&'!').is_some();
                    // A bracket that comes first is one of the characters.
                    let mut class = String::from_iter(chars.next());
                    class.extend(chars.by_ref().take_while(|c| *c != ']'));
                    result.push(member(&class, not, filler));
                }
                c => result.push(c),
            }
        }
        result.push('/');
    }
    result
}

/// A character that is in a class, or not in it.
fn member(class: &str, not: bool, filler: char) -> char {
    if not {
        let mut others = [filler].into_iter().chain(FILLERS).chain(['_']);
        return others.find(|c| !class.contains(*c)).unwrap_or(filler);
    }
    let first = || class.chars().next().unwrap_or(filler);
    if class.contains(filler) {
        filler
    } else {
        first()
    }
}

/// Whether a text that a `regex` fits is on a drive or in a shared folder. What
/// begins with one `/` can still be part of a path below the pipeline. No folder
/// has a colon in its name on Windows.
fn on_a_drive(text: &str) -> bool {
    let text = text.replace('\\', "/");
    text.starts_with("//") || text.contains(":/")
}

/// Folders that fit the folder part of a `regex`, each with a slash at its end:
/// one for each of the ways it leaves open with `|`, except those on a drive,
/// where the engine finds nothing for one.
fn regex_folders(pattern: &str, filler: char) -> Vec<String> {
    let mut folders = vec![];
    let texts = sample(&mut pattern.chars().peekable(), filler);
    for text in texts.iter().filter(|text| !on_a_drive(text)) {
        let end = text.rfind('/').map_or(0, |at| at + 1);
        let folder = (text[..end].trim_start_matches("./"))
            .trim_start_matches('/')
            .to_owned();
        if !folders.contains(&folder) {
            folders.push(folder);
        }
    }
    folders
}

type Chars<'a> = std::iter::Peekable<std::str::Chars<'a>>;

/// Short texts that an expression matches, up to the end of its group. Never
/// empty, and no more than are tried.
fn sample(chars: &mut Chars, filler: char) -> Vec<String> {
    let mut earlier = vec![];
    let mut result = vec![String::new()];
    while let Some(c) = chars.next() {
        let one = match c {
            ')' => break,
            '|' => {
                earlier.append(&mut result);
                result = vec![String::new()];
                continue;
            }
            '^' | '$' => continue,
            '(' => {
                if chars.next_if_eq(&'?').is_some() {
                    // The name or the settings of a group.
                    while let Some(c) = chars.next_if(|c| *c != ')') {
                        if c == ':' || c == '>' {
                            break;
                        }
                    }
                }
                sample(chars, filler)
            }
            '[' => vec![class(chars, filler).into()],
            '.' => vec![filler.into()],
            '\\' => match chars.next() {
                Some('b' | 'B' | 'A' | 'z') | None => continue,
                Some(c) => vec![member(&escaped(c, chars), false, filler).into()],
            },
            c => vec![c.into()],
        };
        let times = times(chars);
        // Keep every beginning, so that a pattern with many ways to end does not
        // crowd out one of its folders.
        let mut longer = vec![];
        for one in one {
            let one = one.repeat(times);
            longer.extend(result.iter().map(|text| format!("{text}{one}")));
        }
        longer.truncate(GUESSES);
        result = longer;
    }
    earlier.append(&mut result);
    earlier.truncate(GUESSES);
    earlier
}

/// A character that fits a class, up to its closing bracket.
fn class(chars: &mut Chars, filler: char) -> char {
    let not = chars.next_if_eq(&'^').is_some();
    let mut class = String::new();
    while let Some(c) = chars.next() {
        match c {
            ']' if !class.is_empty() => break,
            '\\' => {
                if let Some(c) = chars.next() {
                    class.push_str(&escaped(c, chars));
                }
            }
            '[' if chars.next_if_eq(&':').is_some() => {
                let name: String = chars.by_ref().take_while(|c| *c != ':').collect();
                chars.next_if_eq(&']');
                class.push_str(match name.as_str() {
                    "digit" => "0",
                    "upper" => "A",
                    "lower" => "xa",
                    "alpha" => "xaA",
                    "space" | "blank" => " ",
                    "punct" => "-_",
                    _ => "xa0A",
                });
            }
            c => class.push(c),
        }
    }
    member(&class, not, filler)
}

/// Characters that fit this escape.
fn escaped(c: char, chars: &mut Chars) -> String {
    match c {
        'd' => "0".into(),
        's' => " ".into(),
        'w' => "xa0A_".into(),
        'D' => "xaA-".into(),
        'S' => "xa0A-".into(),
        'W' => "-".into(),
        // A kind of letter, by one character or a name in braces.
        'p' | 'P' => {
            if chars.next() == Some('{') {
                chars.by_ref().take_while(|c| *c != '}').for_each(drop);
            }
            FILLERS.iter().collect()
        }
        c => c.into(),
    }
}

/// How often to repeat what comes before, by the quantifier after it.
fn times(chars: &mut Chars) -> usize {
    let mut times = 1;
    match chars.peek() {
        Some('*' | '+' | '?') => {
            chars.next();
        }
        Some('{') => {
            let inside: String = chars.by_ref().skip(1).take_while(|c| *c != '}').collect();
            let least = inside.split(',').next().unwrap_or_default();
            times = least.trim().parse().unwrap_or(1).min(32);
        }
        _ => return 1,
    }
    // As few as possible.
    chars.next_if_eq(&'?');
    times
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_pattern_says_whether_it_settles_the_folder() {
        for (reads, open) in [
            ("path: ./in/x.csv", false),
            ("glob: './in [[]new]/*.csv'", false),
            ("glob: './in [new]/*.csv'", true),
            ("paths: [./a/x.csv, ./b/y.csv]", false),
            ("glob: '*.csv'", false),
            ("glob: ./in/may_*.csv", false),
            ("glob: ./in/*/x.csv", true),
            ("glob: './**/x.csv'", true),
            ("glob: 'in/[ab]/x.csv'", true),
            ("regex: 'x\\.csv$'", true),
        ] {
            let text = format!(
                "pipeline: {{ name: t }}\nnodes:\n  - type: source\n    name: a\n    config:\n      name: a\n      type: csv\n      {reads}\n      schema: [{{ name: id, type: string }}]\n"
            );
            let config = clinker_plan::config::parse_config(&text).unwrap();
            let source = config.nodes.iter().find_map(|node| match &node.value {
                clinker_plan::config::PipelineNode::Source { config, .. } => Some(&config.source),
                _ => None,
            });
            assert_eq!(folder_is_open(source.unwrap()), open, "{reads}");
        }
    }

    #[test]
    fn a_folder_is_found_for_a_pattern() {
        for (pattern, folder) in [
            ("*.csv", ""),
            ("./in/*.csv", "./in/"),
            ("in/20??/[a-c]*/x.csv", "in/20xx/ax/"),
            ("in/**/x.csv", "in/"),
            ("[!x]/x.csv", "a/"),
            ("in/[]y]/x.csv", "in/]/"),
            ("in/[!]]/x.csv", "in/x/"),
        ] {
            assert_eq!(glob_folder(pattern, 'x'), folder, "{pattern}");
        }
        for (pattern, folder) in [
            (r"orders_\d+\.csv$", ""),
            (r"^in/orders_\d{4}-\d{2}\.csv$", "in/"),
            (r"\./in/.*\.csv", "in/"),
            (
                r"data/\d{4}/(eu|us)/[^/]+\.csv$",
                "data/0000/eu/ data/0000/us/",
            ),
            (r"(?:north|south)/[a-z_]{2,}/x\.csv", "north/aa/ south/aa/"),
            (r"(?P<year>\d\d)/\w+?/.*", "00/x/"),
            (r"a|b/c", " b/"),
            (r"(north/a|south/b)\.csv$", "north/ south/"),
            (r"\p{L}+/[[:digit:]]/[^x\d]/a", "x/0/a/"),
            (r"\pL/(a|b)(c|d)/x", "x/ac/ x/bc/ x/ad/ x/bd/"),
            (r"(?i)in/x", "in/"),
            (r"/mnt/in/x", "mnt/in/"),
            (r"^[A-Z]:/in/x", ""),
            (r"Z:\\in\\x\.csv", ""),
            (r"//server/in/x", ""),
            (r"(Z:/|new/)x\.csv", "new/"),
        ] {
            let folders = regex_folders(pattern, 'x').join(" ");
            assert_eq!(folders, folder, "{pattern}");
        }
    }
}
