//! The channels of a workspace, for lists of thousands. One index per checkout
//! says what each channel changes. Later requests read only what changed since.
use super::*;
use crate::compile::channels::{
    Change, Checks, Common, Flaw, MANIFEST, Own, Selection, Sheet, Verdict,
};
use crate::storage::Stamp;
use clinker_plan::config::StorageConfigError;
use clinker_plan::resources::DEFAULT_MAX_CATALOG_ENTRIES;
use klinx_api::{SavedDocument, WorkspacePath, WriteCondition};
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::io;

/// The most channels that are listed.
const MAX_CHANNELS: usize = 65_536;
const MAX_SETTINGS: usize = 8 * 1024 * 1024;
/// The same as for all files beside a draft, so the list and a run read alike.
const MAX_FILE: usize = MAX_TEXT;
/// The text of all channels that the index may keep.
const MAX_KEPT: usize = 64 * 1024 * 1024;
/// What one worker reads.
const BATCH_FILES: usize = 1_000;
// JSON can take six bytes for one, and a worker takes 8 MiB of it. One file
// can fill it.
const BATCH_BYTES: usize = 1024 * 1024;
const FRESH: Duration = Duration::from_secs(2);
const PAGE: usize = 50;
/// The most changes listed of a channel in a page, and the most places.
const SOME: usize = 6;
const MAX_PLACES: usize = 200;
/// What goes to a worker along with a draft: files, and their text together.
const MAX_BESIDE: usize = 2_000;
const MAX_TEXT: usize = 1024 * 1024;
/// The most channels that one request checks.
const TURN: usize = 200;
const TOO_MUCH: &str = "Checking it takes more time or memory than there is here.";
const BESIDE: &str = "Klinx could not read all the other pipelines that it runs.";
const CROWDED: &str = "Klinx cannot tell in this workspace. Its clinker.toml lists more than 2,000 pipelines and shared steps, or is longer than 1 MiB.";
const ALL: (usize, usize) = (MAX_BESIDE, MAX_TEXT);
const NOT_FOLLOWED: &str = "The path is empty, has a backslash or a part that begins with a dot, or begins at the top of the drive.";
const GROUPS: &str = "Klinx could not read the files of the groups. One is not in UTF-8, or together they are longer than 1 MiB.";
const OWN: &str = "Klinx could not read its files. One is not in UTF-8, or they are longer than 1 MiB with those of the groups.";

impl Shelf {
    pub(crate) fn new(editable: bool) -> Self {
        Self {
            index: Mutex::default(),
            editable,
            most: DEFAULT_MAX_CATALOG_ENTRIES,
        }
    }
}

type Read = dyn Fn(Vec<(bool, String)>) -> io::Result<Vec<std::result::Result<Sheet, String>>>;

/// Kept with a checkout whose user may read its channels.
pub(crate) struct Shelf {
    index: Mutex<Option<Index>>,
    /// Whether an editor may also change and add channels.
    pub(crate) editable: bool,
    /// How many entries the engine takes in one workspace file.
    most: usize,
}

struct Index {
    /// The folder of the workspace file, empty or with a slash at the end.
    root: String,
    settings: Stamp,
    /// When, or none if something was written since.
    checked: Option<Instant>,
    pipelines: BTreeMap<String, String>,
    /// What else the workspace file lists: its kind, name and path.
    others: Vec<(&'static str, String, String)>,
    /// How many entries of any kind the workspace file has.
    entries: usize,
    most: usize,
    /// Why the engine refuses the workspace file, whatever the paths lead to.
    refused: Option<String>,
    /// A path of the workspace file that Klinx does not follow.
    unknown: Option<Flaw>,
    /// Why no run starts in this workspace at all, or may not.
    flaw: Option<Flaw>,
    channels: BTreeMap<String, Channel>,
}

struct Channel {
    /// Empty if this server does not open it.
    folder: String,
    files: Vec<(String, Stamp, std::result::Result<Sheet, Flaw>)>,
    problem: Option<Flaw>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Query {
    /// Words that a name or a label has to contain.
    #[serde(default)]
    words: String,
    /// Only channels that change this place.
    #[serde(default)]
    place: Option<String>,
    /// Of these, only channels that set the place to this value.
    #[serde(default)]
    value: Option<String>,
    /// Go on after this channel.
    #[serde(default)]
    after: Option<String>,
}

impl Query {
    pub(super) fn valid(&self) -> bool {
        let fits = |text: &String| text.len() <= 512;
        fits(&self.words)
            && self.place.as_ref().is_none_or(fits)
            && self.value.as_ref().is_none_or(fits)
            && self.after.as_ref().is_none_or(fits)
    }

    fn words(&self) -> Vec<String> {
        let words = self.words.split_whitespace();
        words.map(str::to_lowercase).collect()
    }
}

#[derive(Serialize)]
struct Row<'a> {
    id: &'a str,
    labels: &'a [(String, String)],
    changes: Vec<&'a Change>,
    total: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    problem: Option<String>,
}

/// The workspace file that applies to a document: the nearest one above it.
fn find(
    checkout: &Checkout,
    path: &WorkspacePath,
) -> std::result::Result<Option<(String, Stamp)>, Error> {
    let bound = (checkout.remote.as_ref())
        .and_then(|remote| remote.workspace_folder.as_ref())
        .map_or(String::new(), |folder| format!("{}/", folder.as_str()));
    let mut at = path.as_str();
    while let Some(slash) = at.rfind('/') {
        at = &at[..slash];
        if !format!("{at}/").starts_with(&bound) {
            return Ok(None);
        }
        let found = checkout.store.files(at, &["clinker.toml"])?;
        if let Some((_, stamp)) = found
            .files
            .into_iter()
            .find(|(name, _)| name == "clinker.toml")
        {
            return Ok(Some((format!("{at}/"), stamp)));
        }
    }
    if !bound.is_empty() {
        return Ok(None);
    }
    let found = checkout.store.files(".", &["clinker.toml"])?;
    let own = found
        .files
        .into_iter()
        .find(|(name, _)| name == "clinker.toml");
    Ok(own.map(|(_, stamp)| (String::new(), stamp)))
}

/// A path as written in the workspace file, without what means nothing. None
/// for one that Klinx does not follow.
fn plain(path: &str) -> Option<String> {
    // Windows takes it for a slash, and this server for a part of a name.
    if path.contains('\\') {
        return None;
    }
    let mut parts = Vec::new();
    for part in path.split('/') {
        match part {
            "" | "." => {}
            // Only what an author keeps in the workspace, not what tools hide.
            part if part.starts_with('.') => return None,
            part => parts.push(part),
        }
    }
    (!parts.is_empty() && !path.starts_with('/')).then(|| parts.join("/"))
}

fn table(settings: &toml::Value, name: &str) -> BTreeMap<String, String> {
    let table = settings.get("catalog").and_then(|all| all.get(name));
    (table.and_then(toml::Value::as_table).into_iter().flatten())
        .filter_map(|(id, path)| Some((id.clone(), plain(path.as_str()?).unwrap_or_default())))
        .collect()
}

/// All paths of the workspace file, by their kind and name.
fn listed_paths(settings: &toml::Value) -> impl Iterator<Item = (&'static str, &String, &str)> {
    let kinds = [
        ("rule", "rules"),
        ("schema", "schemas"),
        ("composition", "compositions"),
        ("pipeline", "pipelines"),
        ("channel", "channels"),
        ("file", "resources"),
    ];
    let catalog = settings.get("catalog");
    kinds.into_iter().flat_map(move |(kind, table)| {
        let table = catalog.and_then(|all| all.get(table));
        (table.and_then(toml::Value::as_table).into_iter().flatten()).filter_map(
            move |(id, entry)| {
                let path = entry.as_str().or_else(|| entry.get("path")?.as_str())?;
                Some((kind, id, path))
            },
        )
    })
}

/// Why the engine refuses a workspace file before it looks at any path.
fn refusal(text: &str, settings: &toml::Value, most: usize) -> Option<String> {
    let own = match clinker_plan::config::ClinkerToml::parse(text) {
        Ok(settings) => settings,
        Err(problem) => return Some(format!("clinker.toml has a problem. {problem}")),
    };
    let of_setting = |problem: String| {
        Some(format!(
            "Clinker starts no run in this workspace, because of a setting in clinker.toml. {problem}"
        ))
    };
    if let Err(problem) = own.resolve_observability(None) {
        return of_setting(problem.to_string());
    }
    let mut staging = own.storage.staging;
    // The folder is on the machine that runs the pipeline, so all but the
    // folder is checked.
    let folder = staging.dir.take();
    if let Err(problem) = staging.validate(&[])
        && !(folder.is_some() && matches!(problem, StorageConfigError::StagingDirUnset))
    {
        return of_setting(problem.to_string());
    }
    let count = listed_paths(settings).count();
    if count > most {
        return Some(format!(
            "clinker.toml lists {count} channels, pipelines and other files. This version of Clinker accepts {most} and starts no run in a workspace with more."
        ));
    }
    let mut known: HashMap<String, (&str, &String)> = HashMap::new();
    for (kind, id, path) in listed_paths(settings) {
        if let Err(problem) = clinker_plan::resources::LogicalResourceId::parse(id) {
            return Some(format!("clinker.toml has a problem. {problem}"));
        }
        if path.split(['/', '\\']).any(|part| part == "..") {
            return Some(format!(
                "clinker.toml gives the {kind} {id} a path with `..` in it, which Clinker refuses."
            ));
        }
        let Some(path) = plain(path) else { continue };
        if let Some((other, first)) = known.insert(path, (kind, id)) {
            return Some(format!(
                "clinker.toml lists the same path for the {other} {first} and the {kind} {id}, which Clinker refuses."
            ));
        }
    }
    None
}

fn leads_nowhere(kind: &str, id: &str, path: &str) -> Flaw {
    Flaw::sure(format!(
        "clinker.toml lists the {kind} {id}, but there is nothing at {path}. Clinker starts no run in this workspace until the line is removed or the path is right."
    ))
}

/// The first path of the workspace file that Klinx does not follow.
fn not_followed(settings: &toml::Value) -> Option<Flaw> {
    let (kind, id, path) = listed_paths(settings).find(|(.., path)| plain(path).is_none())?;
    Some(Flaw::unsure(format!(
        "clinker.toml lists the {kind} {id} at {path}, and Klinx does not look there. {NOT_FOLLOWED} Clinker starts no run in this workspace if there is nothing."
    )))
}

/// Of what is wrong with a workspace and with one channel, what to tell. What
/// is certain comes first.
fn first(workspace: Option<&Flaw>, own: Option<Flaw>) -> Option<Flaw> {
    match (workspace, own) {
        (Some(workspace), Some(own)) if own.sure && !workspace.sure => Some(own),
        (workspace, own) => workspace.cloned().or(own),
    }
}

impl Channel {
    fn manifest(&self) -> Option<&std::result::Result<Sheet, Flaw>> {
        self.files
            .iter()
            .find(|(name, ..)| name == MANIFEST)
            .map(|(.., sheet)| sheet)
    }

    fn labels(&self) -> &[(String, String)] {
        match self.manifest() {
            Some(Ok(sheet)) => &sheet.labels,
            _ => &[],
        }
    }

    /// Whether it is for a pipeline. One that cannot be read may be.
    fn covers(&self, pipeline: &str) -> bool {
        match self.manifest() {
            Some(Ok(sheet)) => sheet.targets.iter().any(|target| target == pipeline),
            _ => true,
        }
    }

    /// What applies to a pipeline: the manifest, then the file of its own.
    fn sheets<'a>(&'a self, pipeline: &'a str) -> impl Iterator<Item = &'a Sheet> {
        self.files.iter().filter_map(move |(name, _, sheet)| {
            let sheet = sheet.as_ref().ok()?;
            (name == MANIFEST || sheet.targets.iter().any(|target| target == pipeline))
                .then_some(sheet)
        })
    }

    /// The value it has at a place. Its file for the pipeline comes after the
    /// manifest, unless the manifest allows no other value.
    fn value(&self, pipeline: &str, place: &str) -> Option<&str> {
        let set = |manifest: bool| {
            (self.files.iter())
                .filter(move |(name, ..)| (name == MANIFEST) == manifest)
                .filter_map(|(.., sheet)| sheet.as_ref().ok())
                .filter(move |sheet| manifest || sheet.targets.iter().any(|t| t == pipeline))
                .flat_map(|sheet| &sheet.changes)
                .find(|change| change.place == place)
        };
        let wide = set(true);
        let own = set(false).filter(|_| wide.is_none_or(|wide| !wide.fixed));
        Some(own.or(wide)?.value.as_str())
    }

    /// Whether a search asks for it. The words come from the query.
    fn wanted(&self, id: &str, pipeline: &str, words: &[String], query: &Query) -> bool {
        self.covers(pipeline)
            && named(id, self.labels(), words)
            && query.place.as_ref().is_none_or(|place| {
                let value = self.value(pipeline, place);
                match &query.value {
                    Some(wanted) => value == Some(wanted),
                    None => value.is_some(),
                }
            })
    }

    /// The name of its file for one pipeline, or the name to give it. There is
    /// none while a file that cannot be read may be the one.
    fn own(&self, pipeline: &str) -> Option<String> {
        let usual = format!("{pipeline}.channel.yaml");
        let mut free = true;
        for (name, _, sheet) in self.files.iter().filter(|(name, ..)| name != MANIFEST) {
            match sheet {
                Ok(sheet) if sheet.targets.iter().any(|target| target == pipeline) => {
                    return Some(name.clone());
                }
                Ok(_) => free &= *name != usual,
                Err(_) => free = false,
            }
        }
        (free && self.problem.is_none()).then_some(usual)
    }

    /// What is wrong that its files alone do not tell the engine.
    fn hidden(&self) -> Option<Flaw> {
        let unread = || {
            let flaws = (self.files.iter()).filter_map(|(.., sheet)| sheet.as_ref().err());
            flaws.into_iter().find(|flaw| !flaw.sure)
        };
        self.problem.as_ref().or_else(unread).cloned()
    }

    fn problem(&self, id: &str) -> Option<Flaw> {
        if let Some(problem) = self.hidden() {
            return Some(problem);
        }
        if let Some(problem) = (self.files.iter()).find_map(|(.., sheet)| sheet.as_ref().err()) {
            return Some(problem.clone());
        }
        let Some(Ok(manifest)) = self.manifest() else {
            return Some(Flaw::sure("Its folder has no channel.cfg.yaml."));
        };
        if manifest.name.as_deref() != Some(id) {
            return Some(Flaw::sure(
                "Its channel.cfg.yaml has another name than the workspace file.",
            ));
        }
        // The engine wants a file for each pipeline, also if it changes nothing.
        let has = |target: &&String| {
            (self.files.iter())
                .filter(|(name, ..)| name != MANIFEST)
                .any(|(.., sheet)| sheet.as_ref().is_ok_and(|own| own.targets.contains(target)))
        };
        let missing = manifest.targets.iter().find(|target| !has(target))?;
        Some(Flaw::sure(format!(
            "It has no file for the pipeline {missing}, which Clinker needs."
        )))
    }

    fn kept(&self) -> usize {
        let text = |sheet: &Sheet| {
            let labels: usize = sheet.labels.iter().map(|(k, v)| k.len() + v.len()).sum();
            let changes: usize = (sheet.changes.iter())
                .map(|change| change.place.len() + change.value.len())
                .sum();
            64 * (sheet.labels.len() + sheet.changes.len()) + labels + changes
        };
        (self.files.iter())
            .map(|(.., sheet)| sheet.as_ref().map_or_else(|flaw| flaw.message.len(), text))
            .sum()
    }
}

impl Index {
    /// Read the workspace again, taking over what did not change.
    fn read(
        checkout: &Checkout,
        root: String,
        settings: Stamp,
        old: Option<Index>,
        read: &Read,
    ) -> std::result::Result<Self, Error> {
        let mut old = old.filter(|old| old.root == root);
        let most = checkout.channels.as_ref().ok_or(Error::Forbidden)?.most;
        let (pipelines, others, entries, refused, unknown, listed) = match &mut old {
            // The lists of the workspace file are as they were.
            Some(old) if old.settings == settings => {
                let folders = (old.channels.iter())
                    .map(|(id, channel)| (id.clone(), channel.folder.clone()))
                    .collect();
                (
                    std::mem::take(&mut old.pipelines),
                    std::mem::take(&mut old.others),
                    old.entries,
                    old.refused.take(),
                    old.unknown.take(),
                    folders,
                )
            }
            _ => {
                let text = (checkout.store).text(&format!("{root}clinker.toml"), MAX_SETTINGS)?;
                let settings: toml::Value =
                    toml::from_str(&text).map_err(|_| Error::InvalidRequest)?;
                let others = listed_paths(&settings).filter(|(kind, ..)| *kind != "channel");
                let others = others
                    .filter_map(|(kind, id, path)| Some((kind, id.clone(), plain(path)?)))
                    .collect();
                (
                    table(&settings, "pipelines"),
                    others,
                    listed_paths(&settings).count(),
                    refusal(&text, &settings, most),
                    not_followed(&settings),
                    table(&settings, "channels"),
                )
            }
        };
        let mut missing = (others.iter())
            .find(|(.., path)| checkout.store.lacks(&format!("{root}{path}")))
            .map(|(kind, id, path)| leads_nowhere(kind, id, path));
        let mut before = old.map(|old| old.channels).unwrap_or_default();
        let mut channels = BTreeMap::new();
        // What a worker has to read: the channel, its file, and the text.
        let mut batch = Vec::new();
        let mut size = 0;
        for (id, folder) in listed.into_iter().take(MAX_CHANNELS) {
            let mut channel = Channel {
                folder,
                files: Vec::new(),
                problem: None,
            };
            let place = format!("{root}{}", channel.folder);
            let found = match channel.folder.is_empty() {
                true => Err(Flaw::unsure(format!(
                    "Klinx does not open its folder. {NOT_FOLLOWED}"
                ))),
                false => checkout
                    .store
                    .files(&place, &[".yaml"])
                    .map_err(|error| match error {
                        Error::NotFound => Flaw::sure("Its folder is not there."),
                        _ => Flaw::unsure("Klinx could not open its folder."),
                    }),
            };
            let found = match found {
                Ok(found) => found,
                Err(flaw) => {
                    if flaw.sure && missing.is_none() {
                        missing = Some(leads_nowhere("channel", &id, &channel.folder));
                    }
                    channel.problem = Some(flaw);
                    channels.insert(id, channel);
                    continue;
                }
            };
            channel.problem = found.refused.map(|what| {
                Flaw::sure(format!(
                    "Its folder holds {what}, which Clinker does not accept there."
                ))
            });
            let known = (before.remove(&id))
                .filter(|known| known.folder == channel.folder)
                .map(|known| known.files)
                .unwrap_or_default();
            let mut known = known.into_iter().peekable();
            let mut texts = Vec::new();
            for (name, stamp) in found.files {
                while known.next_if(|(old, ..)| *old < name).is_some() {}
                if let Some(same) = known.next_if(|(old, was, _)| *old == name && *was == stamp) {
                    channel.files.push(same);
                    continue;
                }
                let sheet = match checkout.store.text(&format!("{place}/{name}"), MAX_FILE) {
                    Ok(text) => {
                        texts.push((name.clone(), text));
                        Ok(Sheet::default())
                    }
                    Err(Error::InvalidRequest) => Err(Flaw::unsure(format!(
                        "Klinx does not read {name}. It is longer than 1 MiB, or not in UTF-8."
                    ))),
                    Err(_) => Err(Flaw::unsure(format!("Klinx could not read {name}."))),
                };
                channel.files.push((name, stamp, sheet));
            }
            channels.insert(id.clone(), channel);
            for (name, text) in texts {
                if batch.len() >= BATCH_FILES || size + text.len() > BATCH_BYTES {
                    fill(&mut channels, &mut batch, read)?;
                    size = 0;
                }
                size += text.len();
                batch.push((id.clone(), name.clone(), name == MANIFEST, text));
            }
        }
        fill(&mut channels, &mut batch, read)?;
        if channels.values().map(Channel::kept).sum::<usize>() > MAX_KEPT {
            return Err(Error::Unavailable);
        }
        Ok(Self {
            root,
            settings,
            checked: Some(Instant::now()),
            pipelines,
            others,
            entries,
            most,
            flaw: (refused.clone().map(Flaw::sure))
                .or(missing)
                .or_else(|| unknown.clone()),
            refused,
            unknown,
            channels,
        })
    }

    /// The name of a pipeline in the workspace file. The engine refuses a file
    /// with several, and then the one that channels use is the one to tell of.
    fn pipeline(&self, path: &WorkspacePath) -> Option<&str> {
        let path = path.as_str().strip_prefix(&self.root)?;
        let mut names = (self.pipelines.iter())
            .filter(|(_, file)| *file == path)
            .map(|(id, _)| id.as_str());
        let first = names.next()?;
        let used = |name: &&str| self.channels.values().any(|channel| channel.covers(name));
        match names.next() {
            None => Some(first),
            Some(second) => (std::iter::once(first).chain([second]).chain(names))
                .find(used)
                .or(Some(first)),
        }
    }

    fn page(&self, pipeline: &str, query: &Query) -> serde_json::Value {
        let words = query.words();
        let mut total = 0;
        let mut matched = 0;
        let mut problems = 0;
        let mut rows = Vec::new();
        let mut more = false;
        let mut places: BTreeMap<&str, usize> = BTreeMap::new();
        let mut values: BTreeMap<&str, usize> = BTreeMap::new();
        for (id, channel) in &self.channels {
            if !channel.covers(pipeline) {
                continue;
            }
            total += 1;
            let problem = channel.problem(id);
            problems += usize::from(problem.is_some());
            let changes = || channel.sheets(pipeline).flat_map(|sheet| &sheet.changes);
            // Count a place once for a channel that sets it in both files.
            let own: HashSet<_> = changes().map(|change| change.place.as_str()).collect();
            if !named(id, channel.labels(), &words) {
                continue;
            }
            for place in &own {
                *places.entry(place).or_default() += 1;
            }
            let place = query.place.as_deref();
            if let Some(value) = place.and_then(|place| channel.value(pipeline, place)) {
                *values.entry(value).or_default() += 1;
            }
            if !channel.wanted(id, pipeline, &words, query) {
                continue;
            }
            matched += 1;
            if (query.after.as_ref()).is_some_and(|after| id <= after) {
                continue;
            }
            if rows.len() == PAGE {
                more = true;
                continue;
            }
            // The one asked for comes first, so it is among those listed.
            let mut shown: Vec<_> = changes().collect();
            shown.sort_by_key(|change| Some(change.place.as_str()) != query.place.as_deref());
            shown.truncate(SOME);
            let left: usize = channel.sheets(pipeline).map(|sheet| sheet.more).sum();
            rows.push(Row {
                id,
                labels: channel.labels(),
                total: changes().count() + left,
                changes: shown,
                problem: problem.map(|flaw| flaw.message),
            });
        }
        let (places, hidden) = often(places, MAX_PLACES);
        let (values, hidden_values) = often(values, PAGE);
        json!({
            "pipeline": pipeline, "total": total, "matched": matched, "problems": problems,
            "channels": rows, "more": more, "places": places, "hidden_places": hidden,
            "values": values, "hidden_values": hidden_values,
            "stopped": self.flaw.as_ref().map(|flaw| &flaw.message),
            // Where the engine accepts no other entry, and how many it takes.
            "full": (self.entries >= self.most).then_some(self.most),
        })
    }
}

/// The most frequent first, and how many are left out.
fn often(counted: BTreeMap<&str, usize>, most: usize) -> (Vec<(&str, usize)>, usize) {
    let mut all: Vec<_> = counted.into_iter().collect();
    all.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(b.0)));
    let hidden = all.len().saturating_sub(most);
    all.truncate(most);
    (all, hidden)
}

fn named(id: &str, labels: &[(String, String)], words: &[String]) -> bool {
    let id = id.to_lowercase();
    words.iter().all(|word| {
        id.contains(word)
            || (labels.iter())
                .any(|(key, value)| format!("{key}: {value}").to_lowercase().contains(word))
    })
}

/// Put what a worker reads in its place.
fn fill(
    channels: &mut BTreeMap<String, Channel>,
    batch: &mut Vec<(String, String, bool, String)>,
    read: &Read,
) -> std::result::Result<(), Error> {
    if batch.is_empty() {
        return Ok(());
    }
    let mut owners = Vec::with_capacity(batch.len());
    let texts = (batch.drain(..))
        .map(|(id, name, manifest, text)| {
            owners.push((id, name));
            (manifest, text)
        })
        .collect();
    let sheets = read(texts).map_err(|_| Error::Unavailable)?;
    for ((id, name), sheet) in owners.into_iter().zip(sheets) {
        let file = (channels.get_mut(&id))
            .and_then(|channel| channel.files.iter_mut().find(|(file, ..)| *file == name));
        file.ok_or(Error::Unavailable)?.2 = sheet.map_err(Flaw::sure);
    }
    Ok(())
}

/// Use the index of the workspace that the open pipeline is in, if it is.
fn with<T>(
    checkout: &Checkout,
    read: &Read,
    act: impl FnOnce(&Index, &str) -> std::result::Result<T, Error>,
) -> std::result::Result<Option<T>, Error> {
    let shelf = checkout.channels.as_ref().ok_or(Error::Forbidden)?;
    let mut shelf = shelf.index.lock().map_err(|_| Error::Unavailable)?;
    let Some((root, settings)) = find(checkout, &checkout.document.path)? else {
        *shelf = None;
        return Ok(None);
    };
    let current = shelf.as_ref().is_some_and(|index| {
        let recent = index.checked.is_some_and(|at| at.elapsed() < FRESH);
        index.root == root && index.settings == settings && recent
    });
    if !current {
        // A failure leaves nothing behind that later requests could trust.
        *shelf = Some(Index::read(checkout, root, settings, shelf.take(), read)?);
    }
    let index = shelf.as_ref().ok_or(Error::Unavailable)?;
    (index.pipeline(&checkout.document.path))
        .map(|pipeline| act(index, pipeline))
        .transpose()
}

/// One page of the channels that the open pipeline runs for.
pub(super) fn list(
    checkout: &Checkout,
    query: &Query,
    read: &Read,
) -> std::result::Result<serde_json::Value, Error> {
    let page = with(checkout, read, |index, pipeline| {
        Ok(index.page(pipeline, query))
    });
    if let Err(Error::InvalidRequest) = page
        && let Some((root, _)) = find(checkout, &checkout.document.path)?
    {
        let text = (checkout.store).text(&format!("{root}clinker.toml"), MAX_SETTINGS)?;
        if let Err(problem) = toml::from_str::<toml::Value>(&text) {
            let stopped = format!("clinker.toml has a problem. {problem}");
            return Ok(json!({ "pipeline": null, "stopped": stopped }));
        }
    }
    Ok(page?.unwrap_or_else(|| json!({ "pipeline": null })))
}

/// What a channel changes for the open pipeline, by its own files. `shared`
/// tells what is in its manifest and so changes its other pipelines too.
pub(super) fn about(
    checkout: &Checkout,
    id: &str,
    read: &Read,
) -> std::result::Result<serde_json::Value, Error> {
    let found = with(checkout, read, |index, pipeline| {
        let channel = index.channels.get(id).ok_or(Error::NotFound)?;
        let mut changes = Vec::new();
        let mut more = 0;
        for (name, _, sheet) in &channel.files {
            let Ok(sheet) = sheet else { continue };
            let shared = name == MANIFEST;
            if shared || sheet.targets.iter().any(|target| target == pipeline) {
                more += sheet.more;
                changes.extend(sheet.changes.iter().map(|change| {
                    let mut change = json!(change);
                    change["shared"] = json!(shared);
                    change
                }));
            }
        }
        Ok(json!({
            "id": id, "labels": channel.labels(), "changes": changes, "more": more,
            "problem": channel.problem(id).map(|flaw| flaw.message),
        }))
    })?;
    found.ok_or(Error::NotFound)
}

/// Take what is needed out of the room for files and text. Without enough,
/// none is left.
fn take(room: &mut (usize, usize), files: usize, text: usize) -> std::result::Result<(), Error> {
    let left = (room.0.checked_sub(files)).zip(room.1.checked_sub(text));
    *room = left.unwrap_or_default();
    left.map(|_| ()).ok_or(Error::Unavailable)
}

/// The part of what a run reads that is the same for every channel. The engine
/// reads all pipelines that a channel runs, not only the open one: `beside` are
/// the others of the channels in question. `room` is what else may go to a
/// worker, as files and text.
///
/// A workspace that needs more than that has a flaw. It is not a failure,
/// which would have the client try again.
fn common(
    checkout: &Checkout,
    root: &str,
    pipeline: String,
    beside: &BTreeSet<String>,
    room: &mut (usize, usize),
) -> std::result::Result<Common, Error> {
    match gather(checkout, root, pipeline.clone(), beside, room) {
        Err(Error::Unavailable) if beside.is_empty() && *room == (0, 0) => {
            *room = ALL;
            let path = checkout.document.path.as_str().strip_prefix(root);
            Ok(Common {
                pipeline,
                path: path.ok_or(Error::NotFound)?.to_owned(),
                settings: String::new(),
                files: BTreeMap::new(),
                flaw: Some(Flaw::unsure(CROWDED)),
            })
        }
        found => found,
    }
}

/// [`common`], or a failure if there is no room for it.
fn gather(
    checkout: &Checkout,
    root: &str,
    pipeline: String,
    beside: &BTreeSet<String>,
    room: &mut (usize, usize),
) -> std::result::Result<Common, Error> {
    let text = (checkout.store).text(&format!("{root}clinker.toml"), MAX_SETTINGS)?;
    let mut settings: toml::Value = toml::from_str(&text).map_err(|_| Error::InvalidRequest)?;
    let group = |settings: &toml::Value| {
        let written = settings.get("group").and_then(|group| group.get("root"));
        plain(written.map_or(Some("group"), toml::Value::as_str)?)
    };
    let groups = group(&settings);
    let mut flaw = groups.is_none().then(|| {
        Flaw::unsure(format!(
            "Klinx does not open the folder of the groups. {NOT_FOLLOWED}"
        ))
    });
    let steps = table(&settings, "compositions");
    let pipelines = table(&settings, "pipelines");
    let catalog = (settings.get_mut("catalog"))
        .and_then(toml::Value::as_table_mut)
        .ok_or(Error::InvalidRequest)?;
    catalog.retain(|part, _| ["pipelines", "compositions"].contains(&part));
    // Those that this server does not open are not checked either.
    for (_, all) in catalog.iter_mut() {
        if let Some(all) = all.as_table_mut() {
            all.retain(|_, path| path.as_str().and_then(plain).is_some());
        }
    }
    let settings = toml::to_string(&settings).map_err(|_| Error::Unavailable)?;
    take(room, 0, settings.len())?;
    let path = (checkout.document.path.as_str().strip_prefix(root))
        .ok_or(Error::NotFound)?
        .to_owned();
    let mut files = BTreeMap::new();
    if let Some(groups) = groups {
        match (checkout.store).tree(&format!("{root}{groups}"), ".group.yaml", MAX_BESIDE) {
            Ok((found, refused)) => {
                let own = |path: &String| Some(path.strip_prefix(root)?.to_owned());
                flaw = refused.map(|what| {
                    let what = what.replace(&format!("the link {root}"), "the link ");
                    Flaw::sure(format!(
                        "The folder of the groups holds {what}, which Clinker does not accept there."
                    ))
                });
                // With a flaw no worker looks at them.
                match texts(checkout, root, found.iter().filter_map(own).collect(), room) {
                    Ok(found) => files = found,
                    Err(_) => flaw = flaw.or_else(|| Some(Flaw::unsure(GROUPS))),
                }
            }
            Err(Error::NotFound) => {}
            Err(Error::InvalidPath) => {
                flaw = Some(Flaw::unsure(
                    "Klinx could not open the folder of the groups.",
                ));
            }
            Err(error) => return Err(error),
        }
    }
    let mut wanted = Vec::new();
    for other in beside {
        match pipelines.get(other) {
            Some(path) if path.is_empty() => {
                flaw = flaw.or_else(|| {
                    Some(Flaw::unsure(format!(
                        "It also runs {other}, and Klinx does not open the file of that pipeline."
                    )))
                });
            }
            Some(one) if *one != path => wanted.push(one.clone()),
            _ => {}
        }
    }
    files.extend(texts(checkout, root, wanted, room)?);
    // The engine also reads the shared steps of those pipelines.
    let calls = |path: &String| {
        files
            .get(path)
            .is_some_and(|text| text.contains("composition"))
    };
    if pipelines.values().any(calls) {
        let shared = steps.values().filter(|path| !path.is_empty()).cloned();
        files.extend(texts(checkout, root, shared.collect(), room)?);
    }
    // It only looks whether the rest is there.
    let mut others: Vec<_> = steps.into_values().chain(pipelines.into_values()).collect();
    others.retain(|one| !one.is_empty() && *one != path && !files.contains_key(one));
    others.sort();
    others.dedup();
    take(room, others.len(), 0)?;
    for other in others {
        let place = format!("{root}{other}");
        if checkout.store.is_folder(&place) {
            files.insert(format!("{other}/"), String::new());
        } else if !checkout.store.lacks(&place) {
            files.insert(other, String::new());
        }
    }
    Ok(Common {
        pipeline,
        path,
        settings,
        files,
        flaw,
    })
}

/// The files that are there, as long as there is room for them. An entry of the
/// workspace file can name a folder by mistake, which is told by a slash at the
/// end. The engine says what is wrong with it if a run needs it.
fn texts(
    checkout: &Checkout,
    root: &str,
    mut wanted: Vec<String>,
    room: &mut (usize, usize),
) -> std::result::Result<BTreeMap<String, String>, Error> {
    wanted.sort();
    wanted.dedup();
    take(room, wanted.len(), 0)?;
    let mut files = BTreeMap::new();
    for file in wanted {
        match checkout.store.text(&format!("{root}{file}"), room.1) {
            Ok(text) => {
                room.1 -= text.len();
                files.insert(file, text);
            }
            // The engine says what is missing, as it does in a run.
            Err(Error::NotFound) => {}
            Err(_) if checkout.store.is_folder(&format!("{root}{file}")) => {
                files.insert(format!("{file}/"), String::new());
            }
            Err(error) => return Err(error),
        }
    }
    Ok(files)
}

/// Whether Windows keeps this name for a device, also with an ending. A folder
/// of that name cannot be checked out there.
fn kept_by_windows(id: &str) -> bool {
    let stem = id.split('.').next().unwrap_or(id).to_ascii_lowercase();
    match stem.as_str() {
        "con" | "prn" | "aux" | "nul" => true,
        name => (name.strip_prefix("com").or(name.strip_prefix("lpt")))
            .is_some_and(|rest| matches!(rest.as_bytes(), [b'1'..=b'9'])),
    }
}

/// The parts of the index that `own_part` needs.
#[derive(Clone)]
struct Named {
    id: String,
    folder: String,
    own: Option<String>,
    files: Vec<String>,
    /// The other pipelines it runs.
    beside: Vec<String>,
}

impl Channel {
    fn named(&self, id: &str, pipeline: &str) -> Named {
        let at = |name: &String| format!("{}/{name}", self.folder);
        Named {
            id: id.to_owned(),
            folder: self.folder.clone(),
            own: self.own(pipeline).as_ref().map(at),
            files: self.files.iter().map(|(name, ..)| at(name)).collect(),
            beside: (self.manifest().into_iter().flatten())
                .flat_map(|sheet| &sheet.targets)
                .filter(|target| *target != pipeline)
                .cloned()
                .collect(),
        }
    }
}

fn own_part(
    checkout: &Checkout,
    root: &str,
    channel: Named,
    room: &mut (usize, usize),
) -> std::result::Result<Own, Error> {
    Ok(Own {
        id: channel.id,
        folder: channel.folder,
        own: channel.own,
        files: texts(checkout, root, channel.files, room)?,
    })
}

/// All that a run of the open pipeline for a channel reads.
pub(super) fn select(
    checkout: &Checkout,
    id: &str,
    read: &Read,
) -> std::result::Result<Selection, Error> {
    let found = with(checkout, read, |index, pipeline| {
        let channel = index.channels.get(id).ok_or(Error::NotFound)?;
        let flaw = first(index.flaw.as_ref(), channel.hidden());
        let channel = channel.named(id, pipeline);
        Ok((index.root.clone(), pipeline.to_owned(), channel, flaw))
    })?;
    let (root, pipeline, mut channel, flaw) = found.ok_or(Error::NotFound)?;
    let part = |beside: &BTreeSet<String>| {
        let mut room = ALL;
        let common = common(checkout, &root, pipeline.clone(), beside, &mut room)?;
        Ok((common, room))
    };
    // With a flaw none of it is used, and it may be what cannot be read.
    let beside: BTreeSet<_> = match flaw {
        Some(_) => BTreeSet::new(),
        None => channel.beside.drain(..).collect(),
    };
    let ((mut common, mut room), flaw) = match part(&beside) {
        Err(_) if !beside.is_empty() => (part(&BTreeSet::new())?, Some(Flaw::unsure(BESIDE))),
        found => (found?, flaw),
    };
    if flaw.as_ref().is_some_and(|flaw| !flaw.sure) {
        channel.files.clear();
    }
    common.flaw = flaw.or(common.flaw);
    let own = own_part(checkout, &root, channel.clone(), &mut room).or_else(|_| {
        // Its files are none that can be read, or too long with those of the
        // groups.
        common.flaw.get_or_insert_with(|| Flaw::unsure(OWN));
        channel.files.clear();
        own_part(checkout, &root, channel, &mut room)
    })?;
    Ok(common.with(own))
}

/// What is wrong for some channels, or worth knowing.
#[derive(Serialize)]
struct Finding {
    kind: &'static str,
    /// The same for channels that differ only in their name.
    key: String,
    message: String,
    channels: Vec<String>,
}

/// A message without the name of the channel it is about.
fn unnamed(message: &str, id: &str) -> String {
    let part = |c: char| c.is_alphanumeric() || c == '_' || c == '-';
    let mut result = String::with_capacity(message.len());
    let mut rest = message;
    while let Some(at) = rest.find(id).filter(|_| !id.is_empty()) {
        let (before, after) = (&rest[..at], &rest[at + id.len()..]);
        let whole = !before.ends_with(part) && !after.starts_with(part);
        result.push_str(before);
        result.push_str(if whole { "\u{2026}" } else { id });
        rest = after;
    }
    result + rest
}

/// Compile a draft for the next of the channels that a search finds, for as
/// many as one worker manages. Whoever asks goes on until there are no `more`,
/// or stops, so a check of thousands never runs for nobody.
pub(super) fn check(
    checkout: &Checkout,
    query: &Query,
    text: &str,
    schemas: &crate::compile::Schemas,
    read: &Read,
    compile: &dyn Fn(Checks) -> io::Result<Vec<Verdict>>,
) -> std::result::Result<serde_json::Value, Error> {
    let found = with(checkout, read, |index, pipeline| {
        let words = query.words();
        let mut total = 0;
        let mut next = Vec::new();
        for (id, channel) in &index.channels {
            if !channel.wanted(id, pipeline, &words, query) {
                continue;
            }
            total += 1;
            let later = query.after.as_ref().is_none_or(|after| id > after);
            if later && next.len() <= TURN {
                let problem = first(index.flaw.as_ref(), channel.problem(id));
                next.push((channel.named(id, pipeline), problem));
            }
        }
        Ok((index.root.clone(), pipeline.to_owned(), total, next))
    })?;
    let (root, pipeline, total, mut next) = found.ok_or(Error::NotFound)?;
    let mut more = next.len() > TURN;
    next.truncate(TURN);

    let (mut common, mut room) = loop {
        let sound = next.iter().filter(|(_, problem)| problem.is_none());
        let beside: BTreeSet<_> = sound.flat_map(|(one, _)| &one.beside).cloned().collect();
        let mut room = ALL;
        match common(checkout, &root, pipeline.clone(), &beside, &mut room) {
            Ok(common) => break (common, room),
            Err(error) if beside.is_empty() => return Err(error),
            // What fewer channels run beside it can fit.
            Err(_) if next.len() > 1 => {
                next.truncate(next.len() / 2);
                more = true;
            }
            Err(_) => next[0].1 = Some(Flaw::unsure(BESIDE)),
        }
    };
    let mut verdicts = Vec::new();
    let mut channels = Vec::new();
    let listed = next.len();
    for (at, (channel, problem)) in next.into_iter().enumerate() {
        let id = channel.id.clone();
        if let Some(problem) = problem.or_else(|| common.flaw.clone()) {
            verdicts.push((id, Some(problem.into())));
            continue;
        }
        let before = room;
        match own_part(checkout, &root, channel.clone(), &mut room) {
            Ok(own) => channels.push(own),
            // There is no room for more in this turn.
            Err(Error::Unavailable | Error::InvalidRequest) if !channels.is_empty() => {
                more = true;
                break;
            }
            Err(_) => {
                // What the others run beside it can be what leaves no room.
                let beside = channel.beside.iter().cloned().collect();
                let mut free = ALL;
                let alone = self::common(checkout, &root, pipeline.clone(), &beside, &mut free)
                    .and_then(|common| {
                        Ok((common, own_part(checkout, &root, channel, &mut free)?))
                    });
                if let Ok((its, own)) = alone {
                    common = its;
                    channels.push(own);
                    verdicts.push((id, None));
                    more |= at + 1 < listed;
                    break;
                }
                room = before;
                verdicts.push((id, Some(Verdict::Unsure(OWN.into()))));
                continue;
            }
        }
        verdicts.push((id, None));
    }
    let mut done = Vec::new();
    if !channels.is_empty() {
        let checks = |channels| Checks {
            text: text.to_owned(),
            schemas: schemas.clone(),
            common: common.clone(),
            channels,
        };
        let first = channels[..1].to_vec();
        // One that takes all the time or memory of a worker must not keep the
        // others from being checked.
        done = (compile(checks(channels)))
            .or_else(|_| compile(checks(first)))
            .unwrap_or_else(|_| vec![Verdict::Unsure(TOO_MUCH.into())]);
    }
    let mut done = done.into_iter();
    let mut findings: BTreeMap<(&str, String), Finding> = BTreeMap::new();
    let (mut checked, mut failed, mut unsure) = (0, 0, 0);
    let mut after = None;
    for (id, known) in verdicts {
        let Some(verdict) = known.or_else(|| done.next()) else {
            more = true;
            break;
        };
        checked += 1;
        let (kind, messages) = match verdict {
            Verdict::Fits(unused) => ("unused", unused),
            Verdict::Fails(messages) => {
                failed += 1;
                ("fails", messages)
            }
            Verdict::Unsure(message) => {
                unsure += 1;
                ("unsure", vec![message])
            }
        };
        for message in messages {
            let key = unnamed(&message, &id);
            let finding = (findings.entry((kind, key.clone()))).or_insert_with(|| Finding {
                kind,
                key,
                message,
                channels: Vec::new(),
            });
            if finding.channels.last() != Some(&id) {
                finding.channels.push(id.clone());
            }
        }
        after = Some(id);
    }
    Ok(json!({
        "total": total, "checked": checked, "failed": failed, "unsure": unsure,
        "findings": findings.into_values().collect::<Vec<_>>(), "after": after, "more": more,
    }))
}

/// The folder of the workspace file that lists a chosen channel.
fn root_of<'a>(checkout: &'a Checkout, chosen: &Selection) -> &'a str {
    let path = checkout.document.path.as_str();
    path.strip_suffix(&chosen.path).unwrap_or_default()
}

/// The file in which a channel changes the open pipeline, for a user who may
/// edit it. Its text is null while there is none.
pub(super) fn own(
    checkout: &Checkout,
    chosen: &Selection,
) -> std::result::Result<serde_json::Value, Error> {
    let editable = checkout.channels.as_ref().is_some_and(|all| all.editable);
    let Some(own) = chosen.own.as_ref().filter(|_| editable) else {
        return Ok(serde_json::Value::Null);
    };
    let path = format!("{}{own}", root_of(checkout, chosen));
    // What a compile uses, so the draft starts from the text that was tested.
    let text = chosen.files.get(own);
    Ok(json!({
        "path": path, "text": text, "target": chosen.pipeline,
        "hash": text.map(|text| crate::storage::hash(text)),
    }))
}

/// Save the file in which a channel changes the open pipeline.
pub(super) fn save(
    checkout: &Checkout,
    id: &str,
    text: String,
    expected: WriteCondition,
    read: &Read,
) -> std::result::Result<SavedDocument, Error> {
    if !checkout.channels.as_ref().is_some_and(|all| all.editable) {
        return Err(Error::Forbidden);
    }
    let chosen = select(checkout, id, read)?;
    // Only what the engine reads as the file of this channel and pipeline.
    let sheets = read(vec![(false, text.clone())]).map_err(|_| Error::Unavailable)?;
    let fits = |sheet: &std::result::Result<Sheet, String>| {
        (sheet.as_ref()).is_ok_and(|sheet| sheet.targets == [chosen.pipeline.clone()])
    };
    if text.len() > MAX_FILE || !sheets.first().is_some_and(fits) {
        return Err(Error::InvalidRequest);
    }
    let own = chosen.own.as_ref().ok_or(Error::Forbidden)?;
    let path = format!("{}{own}", root_of(checkout, &chosen));
    let document = DocumentId {
        workspace: checkout.document.workspace.clone(),
        path: WorkspacePath::try_from(path.as_str()).map_err(|_| Error::InvalidPath)?,
    };
    let operation = match expected {
        WriteCondition::Create => audit::Operation::Create,
        WriteCondition::Match(_) => audit::Operation::Save,
    };
    let saved = checkout.audit_target_of(&document).run(operation, || {
        checkout.store.save(&WriteRequest {
            document: document.clone(),
            text,
            expected,
        })
    })?;
    look_again(checkout);
    Ok(saved)
}

/// Let the next request see what was just written.
fn look_again(checkout: &Checkout) {
    let shelf = checkout.channels.as_ref().map(|shelf| shelf.index.lock());
    if let Some(Ok(mut index)) = shelf
        && let Some(index) = index.as_mut()
    {
        index.checked = None;
    }
}

/// The workspace file with one more channel. Only a line is added.
fn listed(text: &str, id: &str, folder: &str) -> Option<String> {
    let eol = if text.contains("\r\n") { "\r\n" } else { "\n" };
    let quoted = |text: &str| toml::Value::from(text).to_string();
    let line = format!("{} = {}{eol}", quoted(id), quoted(folder));
    let mut end = None;
    let mut inside = false;
    let mut at = 0;
    for part in text.split_inclusive('\n') {
        at += part.len();
        let part = part.trim();
        if part.starts_with('[') {
            let name = part.split(']').next().unwrap_or_default();
            let name: String = name.chars().filter(|c| !" \t[\"'".contains(*c)).collect();
            inside = name == "catalog.channels";
        }
        // After the last entry, so a comment before the next table stays there.
        if inside && !part.is_empty() && !part.starts_with('#') {
            end = Some(at);
        }
    }
    let (before, after) = text.split_at(end.unwrap_or(text.len()));
    let gap = if before.is_empty() || before.ends_with('\n') {
        ""
    } else {
        eol
    };
    let header = match end {
        Some(_) => String::new(),
        None => format!(
            "{}[catalog.channels]{eol}",
            if before.is_empty() { "" } else { eol }
        ),
    };
    let next = format!("{before}{gap}{header}{line}{after}");
    // However the file is written, it must now say the same and one thing more.
    let mut wanted: toml::Value = toml::from_str(text).ok()?;
    let empty = || toml::Value::Table(toml::Table::new());
    let catalog = wanted
        .as_table_mut()?
        .entry("catalog")
        .or_insert_with(empty);
    let channels = catalog
        .as_table_mut()?
        .entry("channels")
        .or_insert_with(empty);
    let known = (channels.as_table_mut()?).insert(id.to_owned(), folder.into());
    (known.is_none() && toml::from_str::<toml::Value>(&next).ok()? == wanted).then_some(next)
}

/// Add a channel for the open pipeline: its folder and two files, then its line
/// in the workspace file. Until that is there, nothing knows of the folder.
pub(super) fn create(
    checkout: &Checkout,
    id: &str,
    labels: &[(String, String)],
    read: &Read,
) -> std::result::Result<(), Error> {
    if !checkout.channels.as_ref().is_some_and(|all| all.editable) {
        return Err(Error::Forbidden);
    }
    if clinker_plan::resources::LogicalResourceId::parse(id).is_err()
        || id.len() > 200
        || kept_by_windows(id)
    {
        return Err(Error::InvalidRequest);
    }
    let found = with(checkout, read, |index, pipeline| {
        Ok((
            index.root.clone(),
            pipeline.to_owned(),
            index.entries >= index.most,
        ))
    })?;
    let (root, pipeline, full) = found.ok_or(Error::NotFound)?;
    if full {
        return Err(Error::InvalidRequest);
    }
    let file = format!("{root}clinker.toml");
    let text = checkout.store.text(&file, MAX_SETTINGS)?;
    let settings: toml::Value = toml::from_str(&text).map_err(|_| Error::InvalidRequest)?;
    let named = settings.get("channel").and_then(|all| all.get("root"));
    let place = plain(
        named
            .map_or(Some("channel"), toml::Value::as_str)
            .unwrap_or_default(),
    )
    .ok_or(Error::InvalidPath)?;
    let folder = format!("{place}/{id}");
    // Windows takes two names for one if only the case of a letter differs.
    let same = |one: &str, other: &str| one.to_lowercase() == other.to_lowercase();
    let taken = |(known, at): (&String, &String)| same(known, id) || same(at, &folder);
    if table(&settings, "channels").iter().any(taken) {
        return Err(Error::Conflict { current: None });
    }
    let next = listed(&text, id, &folder).ok_or(Error::InvalidRequest)?;
    // JSON strings are YAML strings, whatever they hold.
    let mut manifest = format!(
        "channel:\n  name: {}\n  targets: [{}]\n",
        json!(id),
        json!(pipeline)
    );
    for (at, (key, value)) in labels.iter().enumerate() {
        if at == 0 {
            manifest.push_str("labels:\n");
        }
        manifest.push_str(&format!("  {}: {}\n", json!(key), json!(value)));
    }
    let own = format!("channel:\n  target: {}\n", json!(pipeline));
    let sheets = read(vec![(true, manifest.clone()), (false, own.clone())])
        .map_err(|_| Error::Unavailable)?;
    if !matches!(&sheets[..], [Ok(sheet), Ok(_)] if sheet.labels.len() == labels.len()) {
        return Err(Error::InvalidRequest);
    }
    let document = |name: &str| {
        let path = WorkspacePath::try_from(format!("{root}{folder}/{name}").as_str());
        path.map_err(|_| Error::InvalidPath).map(|path| DocumentId {
            workspace: checkout.document.workspace.clone(),
            path,
        })
    };
    let names = [MANIFEST, &format!("{pipeline}.channel.yaml")];
    let files = [(document(names[0])?, manifest), (document(names[1])?, own)];
    (checkout.audit_target_of(&files[0].0)).run(audit::Operation::Create, || {
        checkout.store.folder(&format!("{root}{place}"), id)?;
        let written = files
            .iter()
            .try_for_each(|(document, text)| {
                let request = WriteRequest {
                    document: document.clone(),
                    text: text.clone(),
                    expected: WriteCondition::Create,
                };
                checkout.store.save(&request).map(drop)
            })
            .and_then(|()| checkout.store.replace(&file, &text, &next, MAX_SETTINGS));
        look_again(checkout);
        if written.is_err() {
            (checkout.store).discard(&format!("{root}{place}"), id, &names);
        }
        written
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::compile::channels::sheet;
    use klinx_api::WorkspaceId;
    use std::cell::Cell;
    use std::fs;
    use std::path::PathBuf;

    struct Workspace {
        root: PathBuf,
        checkout: Checkout,
    }

    impl Drop for Workspace {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.root);
        }
    }

    fn pipeline(name: &str) -> String {
        format!(
            "pipeline: {{ name: {name} }}\nnodes:\n  - type: source\n    name: readings\n    config: {{ name: readings, type: csv, path: ./{name}.csv, schema: [{{ name: site, type: string }}, {{ name: value, type: int }}] }}\n  - type: sink\n    name: out\n    input: readings\n    config: {{ name: out, type: csv, path: ./{name}.out.csv }}\n"
        )
    }

    impl Workspace {
        fn new(count: usize) -> Self {
            let root = std::env::temp_dir().join(Uuid::new_v4().to_string());
            fs::create_dir_all(root.join("etl/channel")).unwrap();
            let mut settings =
                "[catalog.pipelines]\ndaily = \"daily.yaml\"\nother = \"other.yaml\"\n[catalog.channels]\n"
                    .to_owned();
            for i in 0..count {
                let id = format!("t{i:05}");
                settings.push_str(&format!("{id} = \"channel/{id}\"\n"));
                let folder = root.join("etl/channel").join(&id);
                fs::create_dir(&folder).unwrap();
                // Every tenth is for the other pipeline alone.
                let target = if i % 10 == 9 { "other" } else { "daily" };
                let tier = if i % 2 == 0 { "gold" } else { "basic" };
                fs::write(
                    folder.join(MANIFEST),
                    format!("channel: {{ name: {id}, targets: [{target}] }}\nlabels: {{ tier: {tier} }}\nvars: {{ static: {{ limit: {{ type: int, default: {i} }} }} }}\n"),
                )
                .unwrap();
                let source = if i % 4 == 0 {
                    "sources: { readings: { options: { delimiter: ';' } } }\n"
                } else {
                    ""
                };
                fs::write(
                    folder.join(format!("{target}.channel.yaml")),
                    format!("channel: {{ target: {target} }}\n{source}"),
                )
                .unwrap();
            }
            fs::write(root.join("etl/clinker.toml"), settings).unwrap();
            for name in ["daily", "other"] {
                fs::write(root.join(format!("etl/{name}.yaml")), pipeline(name)).unwrap();
            }
            let workspace = WorkspaceId("mine".into());
            let checkout = Checkout {
                owner: None,
                remote: None,
                git: None,
                templates: Arc::default(),
                creatable: Arc::default(),
                pipelines: Arc::default(),
                channels: Some(Arc::new(Shelf::new(true))),
                store: Storage::open(&root, workspace.clone()).unwrap(),
                document: DocumentId {
                    workspace,
                    path: WorkspacePath::try_from("etl/daily.yaml").unwrap(),
                },
            };
            Self { root, checkout }
        }

        fn write(&self, path: &str, text: &str) {
            fs::write(self.root.join("etl").join(path), text).unwrap();
            // Look again at once.
            let shelf = self.checkout.channels.as_ref().unwrap();
            if let Some(index) = shelf.index.lock().unwrap().as_mut() {
                index.checked = None;
            }
        }

        /// A page, and how many files had to be read for it.
        fn page(&self, query: serde_json::Value) -> (serde_json::Value, usize) {
            thread_local!(static READ: Cell<usize> = const { Cell::new(0) });
            READ.set(0);
            let query = serde_json::from_value(query).unwrap();
            let page = list(&self.checkout, &query, &|files| {
                READ.set(READ.get() + files.len());
                Ok((files.iter())
                    .map(|(manifest, text)| sheet(*manifest, text))
                    .collect())
            });
            (page.unwrap(), READ.get())
        }
    }

    fn ids(page: &serde_json::Value) -> Vec<&str> {
        let rows = page["channels"].as_array().unwrap();
        rows.iter().map(|row| row["id"].as_str().unwrap()).collect()
    }

    #[test]
    fn five_thousand_channels_are_searched_and_paged() {
        let all = Workspace::new(5_000);
        let (first, read) = all.page(json!({}));
        assert_eq!(read, 10_000);
        assert_eq!(
            (&first["total"], &first["matched"], &first["more"]),
            (&json!(4_500), &json!(4_500), &json!(true))
        );
        assert_eq!(ids(&first).len(), PAGE);
        assert_eq!(
            first["places"],
            json!([
                ["vars.static.limit", 4_500],
                ["sources.readings.options.delimiter", 1_250]
            ])
        );
        // Going through every page meets each channel once.
        let mut after = ids(&first).last().unwrap().to_string();
        let mut met = PAGE;
        loop {
            let (next, read) = all.page(json!({ "after": after }));
            assert_eq!(read, 0);
            met += ids(&next).len();
            if next["more"] == json!(false) {
                break;
            }
            after = ids(&next).last().unwrap().to_string();
        }
        assert_eq!(met, 4_500);

        let about = about(&all.checkout, "t01232", &|_| unreachable!()).unwrap();
        assert_eq!(about["labels"], json!([["tier", "gold"]]));
        let changes: Vec<_> = (about["changes"].as_array().unwrap().iter())
            .map(|change| (change["place"].as_str().unwrap(), &change["shared"]))
            .collect();
        assert_eq!(
            changes,
            [
                ("vars.static.limit", &json!(true)),
                ("sources.readings.options.delimiter", &json!(false))
            ]
        );

        let (found, _) = all.page(json!({"words": "T0123 tier:\tgold"}));
        assert_eq!(
            ids(&found),
            ["t01230", "t01232", "t01234", "t01236", "t01238"]
        );
        let (found, _) = all.page(json!({
            "words": "0004", "place": "sources.readings.options.delimiter"
        }));
        assert_eq!(ids(&found), ["t00004", "t00040", "t00044", "t00048"]);
        assert_eq!(
            found["channels"][0]["changes"][0],
            json!({"place": "sources.readings.options.delimiter", "value": ";"})
        );
        assert_eq!(found["channels"][0]["total"], 2);
    }

    #[test]
    fn only_what_changed_is_read_again() {
        let few = Workspace::new(12);
        assert_eq!(few.page(json!({})).1, 24);
        let manifest = |name: &str, limit: u32| {
            format!(
                "channel: {{ name: {name}, targets: [daily] }}\nvars: {{ static: {{ limit: {{ type: int, default: {limit} }} }} }}\n"
            )
        };
        few.write("channel/t00003/channel.cfg.yaml", &manifest("t00003", 700));
        let (page, read) = few.page(json!({"words": "t00003"}));
        assert_eq!(read, 1);
        assert_eq!(page["channels"][0]["changes"][0]["value"], "700");

        fs::remove_file(few.root.join("etl/channel/t00004/daily.channel.yaml")).unwrap();
        few.write("clinker.toml", "[catalog.pipelines]\ndaily = \"./daily.yaml\"\n[catalog.channels]\nt00004 = \"channel/t00004\"\nlost = \"channel/lost\"\nout = \"../elsewhere\"\nhidden = \".git\"\nt00005 = \"channel/t00006\"\n");
        let (page, read) = few.page(json!({}));
        assert_eq!(read, 2);
        assert_eq!(ids(&page), ["hidden", "lost", "out", "t00004", "t00005"]);
        assert_eq!(page["problems"], 5);
        assert_eq!(
            page["channels"][3]["problem"],
            "It has no file for the pipeline daily, which Clinker needs."
        );
        assert_eq!(page["channels"][3]["total"], 1);
        assert_eq!(
            page["channels"][4]["problem"],
            "Its channel.cfg.yaml has another name than the workspace file."
        );
    }

    #[test]
    fn a_channel_that_cannot_be_read_is_listed_with_the_reason() {
        let few = Workspace::new(2);
        few.write(
            "channel/t00001/channel.cfg.yaml",
            "channel: { name: t00001 }\n",
        );
        let (page, _) = few.page(json!({}));
        assert_eq!(page["problems"], 1);
        let problem = page["channels"][1]["problem"].as_str().unwrap();
        assert!(problem.contains("channel.targets"), "{problem}");
    }

    #[test]
    fn there_is_no_list_without_a_workspace_file_or_a_name_for_the_pipeline() {
        let few = Workspace::new(1);
        few.write(
            "clinker.toml",
            "[catalog.pipelines]\nother = \"other.yaml\"\n",
        );
        assert_eq!(few.page(json!({})).0, json!({ "pipeline": null }));
        fs::remove_file(few.root.join("etl/clinker.toml")).unwrap();
        assert_eq!(few.page(json!({})).0, json!({ "pipeline": null }));
    }

    #[test]
    fn channels_are_found_by_the_value_that_counts_for_them() {
        let few = Workspace::new(30);
        let own = |id: usize, limit: usize| {
            few.write(
                &format!("channel/t{id:05}/daily.channel.yaml"),
                &format!("channel: {{ target: daily }}\nvars: {{ static: {{ limit: {{ type: int, default: {limit} }} }} }}\n"),
            );
        };
        // Its file for this pipeline counts, unless the manifest is fixed.
        own(1, 7);
        own(2, 7);
        few.write(
            "channel/t00002/channel.cfg.yaml",
            "channel: { name: t00002, targets: [daily] }\nvars: { static: { limit: { type: int, default: 5, fixed: true } } }\n",
        );
        let limit = json!({"place": "vars.static.limit"});
        let (page, _) = few.page(limit);
        let values = page["values"].as_array().unwrap();
        assert_eq!(&values[..2], [json!(["5", 2]), json!(["7", 2])]);
        assert_eq!(values.len(), 25);
        let (page, _) = few.page(json!({"place": "vars.static.limit", "value": "5"}));
        assert_eq!(ids(&page), ["t00002", "t00005"]);
        assert_eq!(page["matched"], 2);
        // Choosing one leaves the others to choose.
        assert_eq!(page["values"].as_array().unwrap().len(), 25);
    }

    /// Goes through all turns of a check, and tells how many there were.
    fn go(
        all: &Workspace,
        mut query: serde_json::Value,
        compile: &dyn Fn(Checks) -> io::Result<Vec<Verdict>>,
    ) -> (Vec<serde_json::Value>, usize) {
        let mut turns = Vec::new();
        loop {
            let asked = serde_json::from_value(query.clone()).unwrap();
            let schemas = Default::default();
            let turn = check(&all.checkout, &asked, "draft", &schemas, &sheets, compile).unwrap();
            query["after"] = turn["after"].clone();
            let more = turn["more"] == json!(true);
            turns.push(turn);
            if !more {
                let checked = turns
                    .iter()
                    .map(|t| t["checked"].as_u64().unwrap())
                    .sum::<u64>();
                return (turns, checked as usize);
            }
        }
    }

    #[test]
    fn a_thousand_channels_are_checked_a_part_at_a_time() {
        let all = Workspace::new(1_000);
        // A worker that has time for 150, and in which every channel with a 7
        // at the end fails in the same way.
        let some = |checks: Checks| {
            assert!(checks.channels.len() <= TURN);
            assert_eq!(checks.text, "draft");
            Ok((checks.channels.iter().take(150))
                .map(|own| {
                    assert_eq!(own.files.len(), 2);
                    if own.id.ends_with('7') {
                        Verdict::Fails(vec![format!("E1 {} has no field", own.id)])
                    } else {
                        Verdict::Fits(vec![])
                    }
                })
                .collect())
        };
        let (turns, checked) = go(&all, json!({}), &some);
        assert_eq!((turns.len(), checked), (6, 900));
        let mut met = Vec::new();
        for turn in &turns {
            assert_eq!(turn["total"], 900);
            let [finding] = turn["findings"].as_array().unwrap().as_slice() else {
                panic!("{turn}");
            };
            assert_eq!(finding["key"], "E1 \u{2026} has no field");
            met.extend(finding["channels"].as_array().unwrap().clone());
        }
        assert_eq!(met.len(), 100);
        assert_eq!(met.first(), Some(&json!("t00007")));
        assert_eq!(met.last(), Some(&json!("t00997")));

        let (turns, checked) = go(&all, json!({"words": "t0002"}), &some);
        assert_eq!((turns.len(), checked), (1, 9));
    }

    #[test]
    fn a_channel_that_cannot_be_checked_does_not_stop_the_others() {
        let few = Workspace::new(6);
        few.write(
            "channel/t00000/channel.cfg.yaml",
            "channel: { name: else, targets: [daily] }\n",
        );
        // Any worker that gets the third one fails.
        let fragile = |checks: Checks| {
            if checks.channels.iter().any(|own| own.id == "t00003") {
                return Err(io::Error::other("killed"));
            }
            Ok(checks
                .channels
                .iter()
                .map(|_| Verdict::Fits(vec!["old".into()]))
                .collect())
        };
        let (turns, checked) = go(&few, json!({}), &fragile);
        assert_eq!(checked, 6);
        let of = |kind: &str| -> Vec<String> {
            let findings = turns.iter().flat_map(|t| t["findings"].as_array().unwrap());
            findings
                .filter(|found| found["kind"] == kind)
                .flat_map(|found| found["channels"].as_array().unwrap())
                .map(|id| id.as_str().unwrap().to_owned())
                .collect()
        };
        assert_eq!(of("fails"), ["t00000"]);
        assert_eq!(of("unsure"), ["t00003"]);
        assert_eq!(of("unused"), ["t00001", "t00002", "t00004", "t00005"]);
    }

    /// What the engine says of each channel, and what selecting `t00001` says.
    fn told(few: &Workspace) -> (Vec<(String, String, String)>, Option<Flaw>) {
        told_of(few, &pipeline("daily"), &Default::default())
    }

    fn told_of(
        few: &Workspace,
        draft: &str,
        schemas: &crate::compile::Schemas,
    ) -> (Vec<(String, String, String)>, Option<Flaw>) {
        let engine = |checks: Checks| {
            let root = std::env::temp_dir().join(Uuid::new_v4().to_string());
            fs::create_dir(&root)?;
            let verdicts = checks.run(&root);
            fs::remove_dir(&root)?;
            Ok(verdicts)
        };
        let read = &sheets;
        let text = |value: &serde_json::Value| value.as_str().unwrap().to_owned();
        let mut told = Vec::new();
        let mut after = serde_json::Value::Null;
        loop {
            let query = serde_json::from_value(json!({ "after": after })).unwrap();
            let found = check(&few.checkout, &query, draft, schemas, read, &engine).unwrap();
            for finding in found["findings"].as_array().unwrap() {
                for id in finding["channels"].as_array().unwrap() {
                    told.push((text(id), text(&finding["kind"]), text(&finding["message"])));
                }
            }
            if found["more"] == false {
                break;
            }
            after = found["after"].clone();
        }
        let chosen = select(&few.checkout, "t00001", read).unwrap();
        (told, chosen.flaw)
    }

    #[test]
    fn a_channel_of_several_pipelines_is_checked_with_all_of_them() {
        let few = Workspace::new(3);
        few.write(
            "channel/t00001/channel.cfg.yaml",
            "channel: { name: t00001, targets: [daily, other] }\n",
        );
        few.write(
            "channel/t00001/other.channel.yaml",
            "channel: { target: other }\n",
        );
        assert_eq!(told(&few), (vec![], None));
        // A shared step of the other pipeline is read as well.
        let settings = fs::read_to_string(few.root.join("etl/clinker.toml")).unwrap();
        few.write(
            "clinker.toml",
            &format!("{settings}[catalog.compositions]\ntag = \"steps/tag.comp.yaml\"\n"),
        );
        fs::create_dir(few.root.join("etl/steps")).unwrap();
        few.write("steps/tag.comp.yaml", "_compose:\n  name: tag\n  inputs: { data: { schema: [{ name: site, type: string }] } }\n  outputs: { data: tagged }\n  config_schema: {}\nnodes:\n  - type: transform\n    name: tagged\n    input: data\n    config: { cxl: 'emit tag = site' }\n");
        let calls = "  - type: composition\n    name: tag\n    input: readings\n    use: ./steps/tag.comp.yaml\n    inputs: { data: readings }\n";
        few.write("other.yaml", &(pipeline("other") + calls));
        assert_eq!(told(&few), (vec![], None));
        // It stops for the one that runs both, as it does in a run.
        few.write("other.yaml", "nodes: [");
        let (found, flaw) = told(&few);
        let [(id, kind, message)] = found.as_slice() else {
            panic!("{found:?}");
        };
        assert_eq!(
            (id.as_str(), kind.as_str(), flaw),
            ("t00001", "fails", None)
        );
        assert!(message.contains("other.yaml"), "{message}");
        // One that is too large for a worker is not said to be wrong.
        few.write("other.yaml", &"# more\n".repeat(200_000));
        let (found, flaw) = told(&few);
        let unsure = ("t00001".into(), "unsure".into(), BESIDE.into());
        assert_eq!(found, [unsure]);
        assert_eq!(flaw, Some(Flaw::unsure(BESIDE)));
    }

    #[test]
    fn a_workspace_with_more_than_can_be_looked_through_is_told() {
        let few = Workspace::new(2);
        let settings = fs::read_to_string(few.root.join("etl/clinker.toml")).unwrap();
        fs::create_dir(few.root.join("etl/steps")).unwrap();
        let with = |entries: usize, note: usize| {
            let step = |at| {
                few.write(&format!("steps/{at}.comp.yaml"), "");
                format!("s{at} = \"steps/{at}.comp.yaml\"\n")
            };
            let steps: String = (0..entries).map(step).collect();
            let note = "x".repeat(note);
            format!("note = \"{note}\"\n{settings}[catalog.compositions]\n{steps}")
        };
        for text in [with(MAX_BESIDE + 1, 0), with(1, MAX_TEXT)] {
            few.write("clinker.toml", &text);
            let (found, flaw) = told(&few);
            let told = |id: &str| (id.to_owned(), "unsure".to_owned(), CROWDED.to_owned());
            assert_eq!(found, [told("t00000"), told("t00001")]);
            assert_eq!(flaw, Some(Flaw::unsure(CROWDED)));
        }
    }

    #[test]
    fn groups_that_cannot_be_read_do_not_stop_a_check() {
        let few = Workspace::new(2);
        fs::create_dir_all(few.root.join("etl/group/north")).unwrap();
        let file = few.root.join("etl/group/north/gold.group.yaml");
        let long = |size| {
            format!(
                "group: {{ name: gold, targets: {{ pipelines: [daily] }} }}\n{}",
                "#".repeat(size)
            )
        };
        fs::write(&file, long(1024)).unwrap();
        assert_eq!(told(&few), (vec![], None));
        let all = |reason: &str| {
            let told = |id: &str| (id.to_owned(), "unsure".to_owned(), reason.to_owned());
            vec![told("t00000"), told("t00001")]
        };
        for text in [
            long(MAX_TEXT).into_bytes(),
            b"group: { name: \"\xff\" }\n".to_vec(),
        ] {
            fs::write(&file, text).unwrap();
            assert_eq!(told(&few), (all(GROUPS), Some(Flaw::unsure(GROUPS))));
        }
        // Two that fit alone and not together.
        fs::write(&file, long(MAX_TEXT / 2)).unwrap();
        few.write("group/north/silver.group.yaml", &long(MAX_TEXT / 2));
        assert_eq!(told(&few), (all(GROUPS), Some(Flaw::unsure(GROUPS))));
        // Nor is there room for the files of a channel beside them.
        fs::remove_file(few.root.join("etl/group/north/silver.group.yaml")).unwrap();
        let own = format!("channel: {{ target: daily }}\n{}", "#".repeat(MAX_TEXT / 2));
        few.write("channel/t00001/daily.channel.yaml", &own);
        let (found, flaw) = told(&few);
        assert_eq!(found, [("t00001".into(), "unsure".into(), OWN.into())]);
        assert_eq!(flaw, Some(Flaw::unsure(OWN)));
        // One without room takes none from the next.
        fs::remove_file(&file).unwrap();
        let two = |size: usize| format!("channel: {{ target: daily }}\n{}", "#".repeat(size));
        few.write("channel/t00000/daily.channel.yaml", &two(MAX_TEXT * 7 / 10));
        few.write("channel/t00000/other.channel.yaml", &two(MAX_TEXT * 7 / 10));
        few.write("channel/t00001/daily.channel.yaml", &two(MAX_TEXT * 4 / 10));
        let (found, _) = told(&few);
        assert_eq!(found, [("t00000".into(), "unsure".into(), OWN.into())]);
    }

    #[test]
    fn groups_of_one_name_have_no_order() {
        let few = Workspace::new(2);
        fs::create_dir(few.root.join("etl/group")).unwrap();
        let group = |name: &str, priority: u8| {
            format!(
                "group: {{ name: {name}, match: \"true\", priority: {priority}, targets: {{ pipelines: [daily] }} }}\n"
            )
        };
        few.write("group/a.group.yaml", &group("gold", 1));
        for (other, clear) in [
            (group("gold", 1), false),
            (group("gold", 2), true),
            (group("silver", 1), true),
        ] {
            few.write("group/b.group.yaml", &other);
            let (found, _) = told(&few);
            assert_eq!(found.is_empty(), clear, "{found:?}");
            assert!(found.iter().all(|(_, kind, _)| kind == "unsure"));
        }
    }

    #[test]
    fn a_channel_has_no_name_that_windows_keeps() {
        for id in ["con", "NUL", "aux.north", "com1", "Lpt9.x"] {
            assert!(kept_by_windows(id), "{id}");
        }
        for id in ["north", "console", "com", "com0", "com10", "x.nul"] {
            assert!(!kept_by_windows(id), "{id}");
        }
    }

    /// Every kind of entry counts, and one too many stops every run.
    #[test]
    fn a_workspace_file_with_more_than_the_engine_accepts_is_told_and_not_made() {
        // With its two pipelines. The browser tests have a file as long as the
        // engine really takes, which is too much for a process of many tests.
        let mut all = Workspace::new(5);
        let most = 8;
        all.checkout.channels = Some(Arc::new(Shelf {
            most,
            ..Shelf::new(true)
        }));
        let add = |id: &str| {
            create(&all.checkout, id, &[], &|files| {
                Ok(files.iter().map(|(own, text)| sheet(*own, text)).collect())
            })
        };
        let state = || {
            let page = all.page(json!({})).0;
            let stopped = page["stopped"].as_str().map(str::to_owned);
            (page["full"].as_u64(), stopped)
        };
        assert_eq!(state(), (None, None));
        add("last").unwrap();
        assert_eq!(state(), (Some(most as u64), None));
        assert!(matches!(add("over"), Err(Error::InvalidRequest)));
        assert_eq!(told(&all).1, None);

        let file = fs::read_to_string(all.root.join("etl/clinker.toml")).unwrap();
        all.write("form.schema.yaml", "[]");
        let more = "[catalog.schemas]\nform = \"form.schema.yaml\"\n";
        all.write("clinker.toml", &format!("{file}{more}"));
        let (found, flaw) = told(&all);
        assert!(flaw.unwrap().sure);
        assert!(found.iter().all(|(_, kind, _)| kind == "fails"));
        assert!(state().1.unwrap().contains("starts no run"));
    }

    #[test]
    fn a_line_of_the_workspace_file_that_leads_nowhere_stops_every_channel() {
        let few = Workspace::new(2);
        let settings = fs::read_to_string(few.root.join("etl/clinker.toml")).unwrap();
        for (more, reason) in [
            ("lost = \"channel/lost\"\n", "the channel lost"),
            (
                "[catalog.schemas]\nform = \"form.schema.yaml\"\n",
                "the schema form",
            ),
            (
                "[catalog.resources]\nlist = { kind = \"file\", path = \"list.csv\", access = \"read\" }\n",
                "the file list",
            ),
            ("again = \"./channel/t00000/\"\n", "the same path"),
            ("away = \"../away\"\n", "the channel away"),
            ("\"a b\" = \"channel/t00000\"\n", "a b"),
            (
                "[storage.staging]\nenabled = true\n",
                "storage.staging.dir is not set",
            ),
            (
                "[storage.staging]\nenabled = true\ndir = \"/none\"\npatterns = [\"[\"]\n",
                "pattern",
            ),
            (
                "[observability]\nmax_batch_bytes = 4000000\n",
                "max_batch_bytes",
            ),
        ] {
            few.write("clinker.toml", &format!("{settings}{more}"));
            let (found, flaw) = told(&few);
            assert!(found.len() >= 2, "{more}: {found:?}");
            assert!(
                (found.iter())
                    .all(|(_, kind, message)| kind == "fails" && message.contains(reason)),
                "{more}: {found:?}"
            );
            assert!(flaw.is_some_and(|flaw| flaw.sure), "{more}");
            let stopped = few.page(json!({})).0["stopped"].take();
            assert!(stopped.as_str().unwrap().contains(reason), "{stopped}");
        }
        few.write("clinker.toml", &format!("{settings}t00000 = \"twice\"\n"));
        let page = few.page(json!({})).0;
        let stopped = page["stopped"].as_str().unwrap();
        assert!(stopped.contains("duplicate key"), "{stopped}");
        assert!(page["pipeline"].is_null());
        // Klinx does not look at these, so it cannot tell.
        for more in [
            "[catalog.rules]\nr = \"/etc/hostname\"\n",
            "[catalog.rules]\nr = \".rules/nope.cxl\"\n",
            "[catalog.schemas]\nform = 'forms\\form.schema.yaml'\n",
            "far = '/nope'\n",
            "far = 'channel\\far'\n",
        ] {
            few.write("clinker.toml", &format!("{settings}{more}"));
            for _ in 0..2 {
                let (found, flaw) = told(&few);
                assert!(
                    found.len() >= 2 && found.iter().all(|(_, kind, _)| kind == "unsure"),
                    "{more}: {found:?}"
                );
                assert!(flaw.is_some_and(|flaw| !flaw.sure), "{more}");
            }
        }
        // A folder for the engine's own use is on the machine that runs it.
        let own = "[storage.staging]\nenabled = true\ndir = \"/none\"\n";
        few.write("clinker.toml", &format!("{settings}{own}"));
        assert_eq!(told(&few), (vec![], None));
        // It is found again without a change to the workspace file.
        few.write(
            "clinker.toml",
            &format!("{settings}lost = \"channel/lost\"\n"),
        );
        assert!(told(&few).1.is_some());
        fs::create_dir(few.root.join("etl/channel/lost")).unwrap();
        few.write(
            "clinker.toml",
            &format!("{settings}lost = \"channel/lost\"\n"),
        );
        assert_eq!(told(&few).1, None);
    }

    /// The engine only looks whether a line leads somewhere, so one that names a
    /// folder by mistake stops nothing until a run needs it.
    #[test]
    fn a_line_of_the_workspace_file_that_names_a_folder_stops_no_other() {
        let few = Workspace::new(2);
        let settings = fs::read_to_string(few.root.join("etl/clinker.toml")).unwrap();
        let steps = format!("{settings}[catalog.compositions]\n");
        let pipelines = |line: &str| settings.replace("[catalog.channels]", line);
        few.write(
            "other.yaml",
            &format!("# composition\n{}", pipeline("other")),
        );
        fs::create_dir(few.root.join("etl/steps")).unwrap();
        few.write("steps/tag.comp.yaml", "_compose: { name: tag }\n");
        for lines in [
            format!("{steps}old = \"channel\"\n"),
            format!("{steps}old = \"steps/\"\ntag = \"steps/tag.comp.yaml\"\n"),
            pipelines("old = \"./channel\"\n[catalog.channels]"),
        ] {
            few.write("clinker.toml", &lines);
            for targets in ["daily", "daily, other"] {
                few.write(
                    "channel/t00001/channel.cfg.yaml",
                    &format!("channel: {{ name: t00001, targets: [{targets}] }}\n"),
                );
                few.write(
                    "channel/t00001/other.channel.yaml",
                    "channel: { target: other }\n",
                );
                if targets == "daily" {
                    fs::remove_file(few.root.join("etl/channel/t00001/other.channel.yaml"))
                        .unwrap();
                }
                assert_eq!(told(&few), (vec![], None), "{lines}");
            }
        }
        // This one runs it.
        fs::remove_file(few.root.join("etl/channel/t00001/other.channel.yaml")).unwrap();
        few.write(
            "channel/t00001/channel.cfg.yaml",
            "channel: { name: t00001, targets: [daily, old] }\n",
        );
        few.write(
            "channel/t00001/old.channel.yaml",
            "channel: { target: old }\n",
        );
        let (found, _) = told(&few);
        let [(id, kind, message)] = found.as_slice() else {
            panic!("{found:?}");
        };
        assert_eq!((id.as_str(), kind.as_str()), ("t00001", "fails"));
        assert!(message.contains("is not a regular file"), "{message}");
    }

    #[test]
    fn a_pipeline_that_is_listed_twice_stops_every_channel() {
        for (first, second) in [("again", "daily"), ("daily", "later")] {
            let few = Workspace::new(2);
            let settings = fs::read_to_string(few.root.join("etl/clinker.toml")).unwrap();
            let settings = settings.replace(
                "daily = \"daily.yaml\"\n",
                &format!("{first} = \"daily.yaml\"\n{second} = \"./daily.yaml\"\n"),
            );
            few.write("clinker.toml", &settings);
            let (found, flaw) = told(&few);
            assert!(flaw.is_some_and(|flaw| flaw.sure));
            let kinds: Vec<_> = found.iter().map(|(_, kind, _)| kind.as_str()).collect();
            assert_eq!(kinds, ["fails", "fails"], "{found:?}");
        }
    }

    /// The client sends no text for a schema file that it could not get.
    #[test]
    fn a_schema_file_that_is_not_sent_says_nothing_about_a_run() {
        let few = Workspace::new(2);
        let inline = "[{ name: site, type: string }, { name: value, type: int }]";
        let with = |name: &str| pipeline(name).replace(inline, "fields.yaml");
        // One that another pipeline of the channel names is not needed.
        few.write("other.yaml", &with("other"));
        few.write(
            "channel/t00001/channel.cfg.yaml",
            "channel: { name: t00001, targets: [daily, other] }\n",
        );
        few.write(
            "channel/t00001/other.channel.yaml",
            "channel: { target: other }\n",
        );
        assert_eq!(told(&few), (vec![], None));
        let draft = with("daily");
        let kinds = |schemas: &[(&str, &str)]| -> Vec<_> {
            let schemas = (schemas.iter())
                .map(|(path, text)| ((*path).to_owned(), (*text).to_owned()))
                .collect();
            let (found, _) = told_of(&few, &draft, &schemas);
            found.into_iter().map(|(_, kind, _)| kind).collect()
        };
        assert_eq!(kinds(&[]), ["unsure", "unsure"]);
        assert_eq!(kinds(&[("fields.yaml", inline)]), [""; 0]);
        assert_eq!(kinds(&[("fields.yaml", "site")]), ["fails", "fails"]);
        // What stops every run is still known.
        let settings = fs::read_to_string(few.root.join("etl/clinker.toml")).unwrap();
        few.write(
            "clinker.toml",
            &settings.replace("\"other.yaml\"", "\"gone.yaml\""),
        );
        assert_eq!(kinds(&[]), ["fails", "fails"]);
    }

    #[test]
    fn what_klinx_does_not_open_is_not_called_wrong() {
        let few = Workspace::new(3);
        let of = |id: &str, found: &[(String, String, String)]| {
            let one = found.iter().find(|(own, ..)| own == id);
            one.map(|(_, kind, message)| (kind.clone(), message.clone()))
        };
        // Clinker reads more of a file than Klinx.
        let long = format!("channel: {{ target: daily }}\n# {}\n", "x".repeat(300_000));
        few.write("channel/t00001/daily.channel.yaml", &long);
        assert_eq!(told(&few), (vec![], None));
        few.write("channel/t00001/daily.channel.yaml", &long.repeat(5));
        let (found, flaw) = told(&few);
        let (kind, message) = of("t00001", &found).unwrap();
        assert!(
            kind == "unsure" && message.contains("daily.channel.yaml"),
            "{message}"
        );
        assert!(!flaw.unwrap().sure);
        few.write(
            "channel/t00001/daily.channel.yaml",
            "channel: { target: daily }\n",
        );
        // A link stops a run, whatever its name.
        let link = few.root.join("etl/channel/t00001/notes.txt");
        std::os::unix::fs::symlink("daily.channel.yaml", &link).unwrap();
        let (found, flaw) = told(&few);
        assert_eq!(found.len(), 1);
        assert!(
            of("t00001", &found)
                .unwrap()
                .1
                .contains("the link notes.txt")
        );
        assert!(flaw.unwrap().sure);
        fs::remove_file(link).unwrap();
        // So does a name that is no text.
        use std::os::unix::ffi::OsStrExt;
        let odd = std::ffi::OsStr::from_bytes(b"\xff.txt");
        for folder in ["channel/t00001", "group"] {
            let odd = few.root.join("etl").join(folder).join(odd);
            fs::create_dir_all(odd.parent().unwrap()).unwrap();
            fs::write(&odd, "").unwrap();
            few.write("seen.yaml", "");
            let (found, flaw) = told(&few);
            assert_eq!(found.len(), if folder == "group" { 3 } else { 1 });
            let (_, message) = of("t00001", &found).unwrap();
            assert!(message.contains("not in UTF-8"), "{message}");
            assert!(flaw.unwrap().sure);
            fs::remove_file(odd).unwrap();
        }
        fs::remove_dir(few.root.join("etl/group")).unwrap();
        // A hidden folder.
        let settings = fs::read_to_string(few.root.join("etl/clinker.toml")).unwrap();
        fs::rename(
            few.root.join("etl/channel/t00001"),
            few.root.join("etl/.t00001"),
        )
        .unwrap();
        few.write(
            "clinker.toml",
            &settings.replace("channel/t00001", ".t00001"),
        );
        let (found, flaw) = told(&few);
        assert_eq!(
            (found.len(), of("t00001", &found).unwrap().0),
            // Whether it is there decides about all of them.
            (3, "unsure".into())
        );
        assert!(!flaw.unwrap().sure);
        fs::rename(
            few.root.join("etl/.t00001"),
            few.root.join("etl/channel/t00001"),
        )
        .unwrap();
        for (more, sure) in [("[group]\nroot = \".groups\"\n", false), ("", true)] {
            few.write("clinker.toml", &format!("{settings}{more}"));
            if sure {
                fs::create_dir(few.root.join("etl/group")).unwrap();
                let link = few.root.join("etl/group/notes.txt");
                std::os::unix::fs::symlink("../daily.yaml", link).unwrap();
            }
            let (found, flaw) = told(&few);
            let kind = if sure { "fails" } else { "unsure" };
            assert!(
                found.len() == 3 && found.iter().all(|one| one.1 == kind),
                "{found:?}"
            );
            assert_eq!(flaw.unwrap().sure, sure);
        }
    }

    #[test]
    fn a_name_is_taken_out_of_a_message_only_where_it_stands_alone() {
        assert_eq!(
            unnamed("a: a.yaml in data/a", "a"),
            "\u{2026}: \u{2026}.yaml in data/\u{2026}"
        );
        assert_eq!(
            unnamed("shop-10 and shop-1", "shop-1"),
            "shop-10 and \u{2026}"
        );
    }

    #[test]
    fn a_selection_holds_what_a_run_reads_and_no_other_channel() {
        let few = Workspace::new(3);
        fs::create_dir_all(few.root.join("etl/group/north")).unwrap();
        few.write("group/north/gold.group.yaml", "group: {}\n");
        few.write("daily.yaml", "saved");
        few.write("other.yaml", "other");
        let read = |files: Vec<(bool, String)>| {
            Ok((files.iter())
                .map(|(manifest, text)| sheet(*manifest, text))
                .collect())
        };
        let chosen = select(&few.checkout, "t00001", &read).unwrap();
        assert_eq!(
            (chosen.pipeline.as_str(), chosen.path.as_str()),
            ("daily", "daily.yaml")
        );
        assert_eq!(
            chosen.files.keys().collect::<Vec<_>>(),
            [
                "channel/t00001/channel.cfg.yaml",
                "channel/t00001/daily.channel.yaml",
                "clinker.toml",
                "group/north/gold.group.yaml",
                "other.yaml"
            ]
        );
        assert!(!chosen.files["clinker.toml"].contains("t00002"));
        // Of the other pipeline it only counts that it is there, however large
        // all of them are.
        assert_eq!(chosen.files["other.yaml"], "");
        few.write("other.yaml", &"# more\n".repeat(200_000));
        assert_eq!(
            select(&few.checkout, "t00001", &read).unwrap().files,
            chosen.files
        );
        // The state is that of these files, not of the pipeline.
        few.write("daily.yaml", "saved again");
        few.write("channel/t00002/daily.channel.yaml", "changed");
        let same = select(&few.checkout, "t00001", &read).unwrap();
        assert_eq!(same.revision(), chosen.revision());
        few.write("group/north/gold.group.yaml", "group: { name: gold }\n");
        let other = select(&few.checkout, "t00001", &read).unwrap();
        assert_ne!(other.revision(), chosen.revision());
        assert_eq!(
            select(&few.checkout, "nobody", &read).err(),
            Some(Error::NotFound)
        );
    }

    fn sheets(files: Vec<(bool, String)>) -> io::Result<Vec<std::result::Result<Sheet, String>>> {
        Ok((files.iter())
            .map(|(manifest, text)| sheet(*manifest, text))
            .collect())
    }

    #[test]
    fn a_channel_file_is_saved_for_its_pipeline_and_no_other() {
        let few = Workspace::new(3);
        let own = |id: &str| {
            let chosen = select(&few.checkout, id, &sheets).unwrap();
            super::own(&few.checkout, &chosen).unwrap()
        };
        let known = own("t00001");
        assert_eq!(known["path"], "etl/channel/t00001/daily.channel.yaml");
        assert_eq!(known["target"], "daily");
        let hash = |file: &serde_json::Value| serde_json::from_value(file["hash"].clone()).unwrap();
        let save = |id: &str, text: &str, expected| {
            save(&few.checkout, id, text.to_owned(), expected, &sheets)
        };
        let next =
            "channel: { target: daily }\nvars: { static: { limit: { type: int, default: 7 } } }\n";
        for wrong in [
            "channel: { target: other }\n",
            "nothing",
            &" ".repeat(MAX_FILE + 1),
        ] {
            let refused = save("t00001", wrong, WriteCondition::Match(hash(&known)));
            assert_eq!(refused, Err(Error::InvalidRequest));
        }
        save("t00001", next, WriteCondition::Match(hash(&known))).unwrap();
        // The text it was based on is gone.
        let late = save("t00001", next, WriteCondition::Match(hash(&known)));
        assert!(matches!(late, Err(Error::Conflict { .. })), "{late:?}");

        // Another name serves as well, and a missing file is made.
        let folder = few.root.join("etl/channel/t00002");
        fs::rename(folder.join("daily.channel.yaml"), folder.join("mine.yaml")).unwrap();
        few.write("channel/t00000/daily.channel.yaml", next);
        assert_eq!(own("t00002")["path"], "etl/channel/t00002/mine.yaml");
        fs::remove_file(folder.join("mine.yaml")).unwrap();
        few.write("channel/t00000/daily.channel.yaml", next);
        let missing = own("t00002");
        assert_eq!(missing["path"], "etl/channel/t00002/daily.channel.yaml");
        assert!(missing["text"].is_null() && missing["hash"].is_null());
        save("t00002", next, WriteCondition::Create).unwrap();
        assert_eq!(
            fs::read_to_string(folder.join("daily.channel.yaml")).unwrap(),
            next
        );

        // Nobody can tell which pipeline a broken file is for.
        few.write("channel/t00000/daily.channel.yaml", "[");
        assert!(own("t00000").is_null());
    }

    #[test]
    fn channels_that_may_only_be_read_are_not_changed() {
        let mut few = Workspace::new(1);
        few.checkout.channels = Some(Arc::new(Shelf::new(false)));
        let chosen = select(&few.checkout, "t00000", &sheets).unwrap();
        assert!(super::own(&few.checkout, &chosen).unwrap().is_null());
        let text = "channel: { target: daily }\n".to_owned();
        let saved = save(
            &few.checkout,
            "t00000",
            text,
            WriteCondition::Create,
            &sheets,
        );
        assert_eq!(saved, Err(Error::Forbidden));
        let made = create(&few.checkout, "north", &[], &sheets);
        assert_eq!(made, Err(Error::Forbidden));
    }

    #[test]
    fn a_new_channel_has_its_labels_and_is_listed() {
        let few = Workspace::new(2);
        let labels = [
            ("region".to_owned(), "yes".to_owned()),
            ("tier: \"x\"".to_owned(), "é # 1".to_owned()),
        ];
        let before = fs::read_to_string(few.root.join("etl/clinker.toml")).unwrap();
        create(&few.checkout, "tenant.north-1", &labels, &sheets).unwrap();
        let after = fs::read_to_string(few.root.join("etl/clinker.toml")).unwrap();
        let line = "\"tenant.north-1\" = \"channel/tenant.north-1\"\n";
        assert_eq!(after, format!("{before}{line}"));
        few.write("daily.yaml", "");
        let (page, _) = few.page(json!({"words": "tenant"}));
        let row = &page["channels"][0];
        assert_eq!(row["id"], "tenant.north-1");
        assert_eq!(
            row["labels"],
            json!([["region", "yes"], ["tier: \"x\"", "é # 1"]])
        );
        assert_eq!(row.get("problem"), None);

        let again = create(&few.checkout, "tenant.north-1", &[], &sheets);
        assert!(matches!(again, Err(Error::Conflict { .. })), "{again:?}");
        // On Windows both would be one folder.
        let again = create(&few.checkout, "Tenant.North-1", &[], &sheets);
        assert!(matches!(again, Err(Error::Conflict { .. })), "{again:?}");
        for wrong in ["", "a b", "a..b", "../b", "a/b"] {
            let refused = create(&few.checkout, wrong, &[], &sheets);
            assert_eq!(refused, Err(Error::InvalidRequest), "{wrong}");
        }
        // A folder that nobody listed can hold the work of someone.
        fs::create_dir(few.root.join("etl/channel/lost")).unwrap();
        for name in ["lost", "Lost"] {
            let lost = create(&few.checkout, name, &[], &sheets);
            assert!(matches!(lost, Err(Error::Conflict { .. })), "{lost:?}");
        }
        assert_eq!(
            fs::read_to_string(few.root.join("etl/clinker.toml")).unwrap(),
            after
        );
        assert!(few.root.join("etl/channel/lost").exists());
        // Listed under another name.
        let moved = after.replace("\"tenant.north-1\" =", "\"other\" =");
        few.write("clinker.toml", &moved);
        fs::remove_dir_all(few.root.join("etl/channel/tenant.north-1")).unwrap();
        let taken = create(&few.checkout, "TENANT.north-1", &[], &sheets);
        assert!(matches!(taken, Err(Error::Conflict { .. })), "{taken:?}");
    }

    #[test]
    fn a_channel_that_cannot_be_listed_leaves_nothing_behind() {
        use std::os::unix::fs::PermissionsExt;
        let few = Workspace::new(1);
        let settings = few.root.join("etl/clinker.toml");
        fs::set_permissions(&settings, fs::Permissions::from_mode(0o444)).unwrap();
        let made = create(&few.checkout, "north", &[], &sheets);
        assert_eq!(made, Err(Error::Forbidden));
        assert!(!few.root.join("etl/channel/north").exists());
    }

    #[test]
    fn a_line_is_added_to_the_list_of_channels_and_nothing_else_changes() {
        let add = |text: &str| listed(text, "n", "channel/n");
        let line = "\"n\" = \"channel/n\"\n";
        assert_eq!(add("").unwrap(), format!("[catalog.channels]\n{line}"));
        assert_eq!(
            add("[group]\nroot = \"g\"").unwrap(),
            format!("[group]\nroot = \"g\"\n\n[catalog.channels]\n{line}")
        );
        let head = "[ catalog . \"channels\" ] # all\na = \"x\" # one\n";
        let tail = "\n# groups\n[group]\nroot = \"g\"\n";
        assert_eq!(
            add(&format!("{head}{tail}")).unwrap(),
            format!("{head}{line}{tail}")
        );
        assert_eq!(
            add("[catalog.channels]\r\na = \"x\"\r\n").unwrap(),
            "[catalog.channels]\r\na = \"x\"\r\n\"n\" = \"channel/n\"\r\n"
        );
        // Written in a way that a line does not fit, or there already.
        assert_eq!(add("catalog = { channels = { a = \"x\" } }\n"), None);
        assert_eq!(add("[catalog.channels]\nn = \"x\"\n"), None);
        assert_eq!(add("[catalog.channels]\na = \"\"\"\n[x]\n\"\"\"\n"), None);
    }
}
