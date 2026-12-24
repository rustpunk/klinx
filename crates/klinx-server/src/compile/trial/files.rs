//! Which of the files of a test a source reads.
//!
//! The engine's own search decides, as it does for a real run. It is given a
//! folder that holds only the files of one source, so that neither the private
//! directory nor the files of other sources can match a pattern.
use super::{Refusal, Upload};
use clinker_plan::config::{
    FileSortKey, SourceConfig,
    discovery::{DiscoveryError, discover},
};
use serde::{Deserialize, Serialize};
use std::{
    fs::File,
    io,
    path::{Component, Path},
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
    /// It reads the oldest or newest first by when they were made, which a
    /// browser does not tell.
    Created,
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
    /// them under other paths, and in another order.
    #[serde(default)]
    pub guessed: bool,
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
    let places = places(source, uploads).map_err(unfit)?;
    let by_creation = source
        .files
        .as_ref()
        .is_some_and(|f| matches!(f.sort_by, Some(FileSortKey::Created)));
    if by_creation && uploads.len() > 1 {
        return Err(unfit(Unfit::Created));
    }
    std::fs::create_dir(folder).map_err(failed)?;
    for (place, upload) in &places {
        // A folder guessed for a pattern must not lead out of this one.
        let inside = |part| matches!(part, Component::CurDir | Component::Normal(_));
        if !Path::new(place).components().all(inside) {
            return Err(unfit(Unfit::None));
        }
        write(&folder.join(place), &uploads[*upload]).map_err(failed)?;
    }
    // The engine names files by the pipeline's folder, which is the current one
    // for a pipeline run by its file name. Search from inside, so the private
    // directory is not part of what a pattern has to match.
    let home = std::env::current_dir().map_err(failed)?;
    std::env::set_current_dir(folder).map_err(failed)?;
    // A `regex` finds nothing for a pipeline run by its file name alone. Do as
    // for one run as `./name.yaml`, where its files begin with "./".
    let base = if source.regex.is_some() { "." } else { "" };
    let found = discover(source, Path::new(base));
    std::env::set_current_dir(home).map_err(failed)?;
    let found = match &found {
        Ok(found) => found.files(),
        Err(DiscoveryError::NoMatch { .. }) => &[],
        Err(e) => return Err(Refusal::Invalid(e.to_string())),
    };
    let mut chosen = vec![];
    for file in found {
        let path = &file.path;
        // A search drops the "./" that a pattern begins with.
        let bare = |path: &Path| path.strip_prefix(".").unwrap_or(path).to_owned();
        let same = |place: &str| bare(Path::new(place)) == bare(path);
        let upload = places.iter().find(|(place, _)| same(place));
        let (_, upload) = upload.ok_or(Refusal::Engine)?;
        chosen.push((path.to_string_lossy().into_owned(), *upload));
    }
    if chosen.is_empty() {
        return Err(unfit(Unfit::None));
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
        guessed: folder_is_open(source),
    };
    Ok((chosen, read))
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
            let folder = source
                .glob
                .as_deref()
                .map(glob_folder)
                .or_else(|| source.regex.as_deref().map(regex_folder))
                .unwrap_or_default();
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
                let taken = |place: &str| name(place) == wanted && place != path.as_str();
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
    file.set_len(upload.text.len() as u64)?;
    if let Some(at) = upload.modified {
        file.set_modified(SystemTime::UNIX_EPOCH + Duration::from_millis(at))?;
    }
    Ok(())
}

/// Whether files in more than one folder can fit the pattern. An expression is
/// tried on every path below the pipeline, so it always leaves that open.
fn folder_is_open(source: &SourceConfig) -> bool {
    let folder = source
        .glob
        .as_deref()
        .and_then(|glob| glob.rsplit_once('/'));
    source.regex.is_some() || folder.is_some_and(|(folder, _)| folder.contains(['*', '?', '[']))
}

/// A folder that fits the folder part of a `glob`, with a slash at its end.
fn glob_folder(pattern: &str) -> String {
    let Some((folders, _)) = pattern.rsplit_once('/') else {
        return String::new();
    };
    let mut result = String::new();
    // Any number of folders fits `**`, also none.
    for part in folders.split('/').filter(|part| *part != "**") {
        let mut chars = part.chars();
        while let Some(c) = chars.next() {
            match c {
                '*' | '?' => result.push('x'),
                '[' => {
                    let class: String = chars.by_ref().take_while(|c| *c != ']').collect();
                    result.push(member(&class, '!'));
                }
                c => result.push(c),
            }
        }
        result.push('/');
    }
    result
}

/// A character that fits a class, written without its brackets.
fn member(class: &str, not: char) -> char {
    let Some(others) = class.strip_prefix(not) else {
        return class.chars().next().unwrap_or('x');
    };
    let fits = |c: &char| !others.contains(*c);
    ['x', '0', '_', 'A'].into_iter().find(fits).unwrap_or('x')
}

/// A folder that fits the folder part of a `regex`, with a slash at its end.
/// Nothing depends on it being right: the engine then finds no file, and the
/// test is refused.
fn regex_folder(pattern: &str) -> String {
    let text = sample(&mut pattern.chars().peekable());
    let end = text.rfind('/').map_or(0, |at| at + 1);
    text[..end].trim_start_matches("./").to_owned()
}

type Chars<'a> = std::iter::Peekable<std::str::Chars<'a>>;

/// A short text that an expression matches, up to the end of its group.
fn sample(chars: &mut Chars) -> String {
    let mut result = String::new();
    // The first way of several is as good as any other.
    let mut settled = false;
    while let Some(c) = chars.next() {
        let one = match c {
            ')' => break,
            '|' => {
                settled = true;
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
                sample(chars)
            }
            '[' => {
                let mut class = String::new();
                while let Some(c) = chars.next() {
                    match c {
                        ']' if !class.is_empty() => break,
                        '\\' => class.push(chars.next().map_or('x', escaped)),
                        c => class.push(c),
                    }
                }
                member(&class, '^').into()
            }
            '.' => "x".into(),
            '\\' => match chars.next() {
                Some('b' | 'B' | 'A' | 'z') | None => String::new(),
                Some(c) => escaped(c).into(),
            },
            c => c.into(),
        };
        let times = times(chars);
        if !settled {
            result.push_str(&one.repeat(times));
        }
    }
    result
}

/// A character that fits this escape.
fn escaped(c: char) -> char {
    match c {
        'd' => '0',
        's' => ' ',
        'w' | 'D' | 'S' => 'x',
        'W' => '-',
        c => c,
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
            ("[!x]/x.csv", "0/"),
        ] {
            assert_eq!(glob_folder(pattern), folder, "{pattern}");
        }
        for (pattern, folder) in [
            (r"orders_\d+\.csv$", ""),
            (r"^in/orders_\d{4}-\d{2}\.csv$", "in/"),
            (r"\./in/.*\.csv", "in/"),
            (r"data/\d{4}/(eu|us)/[^/]+\.csv$", "data/0000/eu/"),
            (r"(?:north|south)/[a-z_]{2,}/x\.csv", "north/aa/"),
            (r"(?P<year>\d\d)/\w+?/.*", "00/x/"),
            (r"a|b/c", ""),
            (r"(?i)in/x", "in/"),
        ] {
            assert_eq!(regex_folder(pattern), folder, "{pattern}");
        }
    }
}
