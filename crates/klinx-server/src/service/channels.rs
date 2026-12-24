//! The channels of a workspace, for lists of thousands. One index per checkout
//! says what each channel changes. Later requests read only what changed since.
use super::*;
use crate::compile::channels::{Change, MANIFEST, Selection, Sheet};
use crate::storage::Stamp;
use klinx_api::WorkspacePath;
use serde::Serialize;
use std::collections::{BTreeMap, HashSet};
use std::io;

/// As many as the engine accepts in one workspace file.
const MAX_CHANNELS: usize = 65_536;
const MAX_SETTINGS: usize = 8 * 1024 * 1024;
const MAX_FILE: usize = 256 * 1024;
/// The text of all channels that the index may keep.
const MAX_KEPT: usize = 64 * 1024 * 1024;
/// What one worker reads.
const BATCH_FILES: usize = 1_000;
// JSON can take six bytes for one, and a worker takes 8 MiB of it.
const BATCH_BYTES: usize = 1024 * 1024;
const FRESH: Duration = Duration::from_secs(2);
const PAGE: usize = 50;
/// The most changes listed of a channel in a page, and the most places.
const SOME: usize = 6;
const MAX_PLACES: usize = 200;
/// What goes to a worker along with a draft: files, and their text together.
const MAX_BESIDE: usize = 2_000;
const MAX_TEXT: usize = 1024 * 1024;

type Read = dyn Fn(Vec<(bool, String)>) -> io::Result<Vec<std::result::Result<Sheet, String>>>;

/// Kept with a checkout whose user may read its channels.
#[derive(Default)]
pub(crate) struct Shelf(Mutex<Option<Index>>);

struct Index {
    /// The folder of the workspace file, empty or with a slash at the end.
    root: String,
    settings: Stamp,
    checked: Instant,
    pipelines: BTreeMap<String, String>,
    channels: BTreeMap<String, Channel>,
}

struct Channel {
    folder: String,
    files: Vec<(String, Stamp, std::result::Result<Sheet, String>)>,
    problem: Option<&'static str>,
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
    /// Go on after this channel.
    #[serde(default)]
    after: Option<String>,
}

impl Query {
    pub(super) fn valid(&self) -> bool {
        let fits = |text: &String| text.len() <= 512;
        fits(&self.words)
            && self.place.as_ref().is_none_or(fits)
            && self.after.as_ref().is_none_or(fits)
    }
}

#[derive(Serialize)]
struct Row<'a> {
    id: &'a str,
    labels: &'a [(String, String)],
    changes: Vec<&'a Change>,
    total: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    problem: Option<&'a str>,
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
        if let Some((_, stamp)) = found.into_iter().find(|(name, _)| name == "clinker.toml") {
            return Ok(Some((format!("{at}/"), stamp)));
        }
    }
    if !bound.is_empty() {
        return Ok(None);
    }
    let found = checkout.store.files(".", &["clinker.toml"])?;
    let own = found.into_iter().find(|(name, _)| name == "clinker.toml");
    Ok(own.map(|(_, stamp)| (String::new(), stamp)))
}

/// A path as written in the workspace file, without what means nothing.
fn plain(path: &str) -> Option<String> {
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

impl Channel {
    fn manifest(&self) -> Option<&std::result::Result<Sheet, String>> {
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

    fn problem(&self, id: &str) -> Option<&str> {
        if let Some(problem) = self.problem {
            return Some(problem);
        }
        if let Some(problem) = (self.files.iter()).find_map(|(.., sheet)| sheet.as_ref().err()) {
            return Some(problem);
        }
        match self.manifest() {
            None => Some("Its folder has no channel.cfg.yaml."),
            Some(Ok(sheet)) if sheet.name.as_deref() != Some(id) => {
                Some("Its channel.cfg.yaml has another name than the workspace file.")
            }
            _ => None,
        }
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
            .map(|(.., sheet)| sheet.as_ref().map_or_else(String::len, text))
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
        let (pipelines, listed) = match &mut old {
            // The lists of the workspace file are as they were.
            Some(old) if old.settings == settings => {
                let folders = (old.channels.iter())
                    .map(|(id, channel)| (id.clone(), channel.folder.clone()))
                    .collect();
                (std::mem::take(&mut old.pipelines), folders)
            }
            _ => {
                let text = (checkout.store).text(&format!("{root}clinker.toml"), MAX_SETTINGS)?;
                let settings: toml::Value =
                    toml::from_str(&text).map_err(|_| Error::InvalidRequest)?;
                (table(&settings, "pipelines"), table(&settings, "channels"))
            }
        };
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
                true => Err(Error::InvalidPath),
                false => checkout.store.files(&place, &[".yaml"]),
            };
            let Ok(found) = found else {
                channel.problem = Some("Its folder could not be opened.");
                channels.insert(id, channel);
                continue;
            };
            let known = (before.remove(&id))
                .filter(|known| known.folder == channel.folder)
                .map(|known| known.files)
                .unwrap_or_default();
            let mut known = known.into_iter().peekable();
            for (name, stamp) in found {
                while known.next_if(|(old, ..)| *old < name).is_some() {}
                if let Some(same) = known.next_if(|(old, was, _)| *old == name && *was == stamp) {
                    channel.files.push(same);
                    continue;
                }
                let sheet = match checkout.store.text(&format!("{place}/{name}"), MAX_FILE) {
                    Ok(text) => {
                        size += text.len();
                        batch.push((id.clone(), name.clone(), name == MANIFEST, text));
                        Ok(Sheet::default())
                    }
                    Err(_) => Err(format!("{name} could not be read.")),
                };
                channel.files.push((name, stamp, sheet));
            }
            channels.insert(id, channel);
            if batch.len() >= BATCH_FILES || size >= BATCH_BYTES {
                fill(&mut channels, &mut batch, read)?;
                size = 0;
            }
        }
        fill(&mut channels, &mut batch, read)?;
        if channels.values().map(Channel::kept).sum::<usize>() > MAX_KEPT {
            return Err(Error::Unavailable);
        }
        Ok(Self {
            root,
            settings,
            checked: Instant::now(),
            pipelines,
            channels,
        })
    }

    /// The name of a pipeline in the workspace file.
    fn pipeline(&self, path: &WorkspacePath) -> Option<&str> {
        let path = path.as_str().strip_prefix(&self.root)?;
        (self.pipelines.iter())
            .find(|(_, file)| *file == path)
            .map(|(id, _)| id.as_str())
    }

    fn page(&self, pipeline: &str, query: &Query) -> serde_json::Value {
        let words: Vec<_> = (query.words.split_whitespace())
            .map(str::to_lowercase)
            .collect();
        let mut total = 0;
        let mut matched = 0;
        let mut problems = 0;
        let mut rows = Vec::new();
        let mut more = false;
        let mut places: BTreeMap<&str, usize> = BTreeMap::new();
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
            if (query.place.as_deref()).is_some_and(|place| !own.contains(place)) {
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
                problem,
            });
        }
        let mut places: Vec<_> = places.into_iter().collect();
        places.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(b.0)));
        let hidden = places.len().saturating_sub(MAX_PLACES);
        places.truncate(MAX_PLACES);
        json!({
            "pipeline": pipeline, "total": total, "matched": matched, "problems": problems,
            "channels": rows, "more": more, "places": places, "hidden_places": hidden,
        })
    }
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
        file.ok_or(Error::Unavailable)?.2 = sheet;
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
    let mut shelf = shelf.0.lock().map_err(|_| Error::Unavailable)?;
    let Some((root, settings)) = find(checkout, &checkout.document.path)? else {
        *shelf = None;
        return Ok(None);
    };
    let current = shelf.as_ref().is_some_and(|index| {
        index.root == root && index.settings == settings && index.checked.elapsed() < FRESH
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
    })?;
    Ok(page.unwrap_or_else(|| json!({ "pipeline": null })))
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
            "problem": channel.problem(id),
        }))
    })?;
    found.ok_or(Error::NotFound)
}

/// All that a run of the open pipeline for a channel reads.
pub(super) fn select(
    checkout: &Checkout,
    id: &str,
    read: &Read,
) -> std::result::Result<Selection, Error> {
    let found = with(checkout, read, |index, pipeline| {
        let channel = index.channels.get(id).ok_or(Error::NotFound)?;
        let folder = channel.folder.clone();
        let files = channel.files.iter().map(|(name, ..)| name.clone());
        Ok((
            index.root.clone(),
            pipeline.to_owned(),
            folder,
            files.collect::<Vec<_>>(),
        ))
    })?;
    let (root, pipeline, folder, names) = found.ok_or(Error::NotFound)?;
    // The engine admits only paths that lead somewhere, so the other channels,
    // which a run does not open, are left out of the copy.
    let text = (checkout.store).text(&format!("{root}clinker.toml"), MAX_SETTINGS)?;
    let mut settings: toml::Value = toml::from_str(&text).map_err(|_| Error::InvalidRequest)?;
    let group = |settings: &toml::Value| {
        let written = settings.get("group").and_then(|group| group.get("root"));
        plain(written.map_or(Some("group"), toml::Value::as_str)?)
    };
    let groups = group(&settings).ok_or(Error::InvalidRequest)?;
    let steps = table(&settings, "compositions");
    let pipelines = table(&settings, "pipelines");
    let catalog = (settings.get_mut("catalog"))
        .and_then(toml::Value::as_table_mut)
        .ok_or(Error::InvalidRequest)?;
    catalog.retain(|part, _| ["pipelines", "compositions", "channels"].contains(&part));
    let channels = catalog
        .get_mut("channels")
        .and_then(|all| all.as_table_mut());
    channels
        .ok_or(Error::InvalidRequest)?
        .retain(|other, _| other == id);
    let settings = toml::to_string(&settings).map_err(|_| Error::Unavailable)?;

    let path = (checkout.document.path.as_str().strip_prefix(&root))
        .ok_or(Error::NotFound)?
        .to_owned();
    let mut wanted: Vec<_> = names
        .iter()
        .map(|name| format!("{folder}/{name}"))
        .collect();
    match checkout
        .store
        .tree(&format!("{root}{groups}"), ".group.yaml", MAX_BESIDE)
    {
        Ok(found) => wanted
            .extend((found.iter()).filter_map(|path| Some(path.strip_prefix(&root)?.to_owned()))),
        Err(Error::NotFound) => {}
        Err(error) => return Err(error),
    }
    wanted.extend(steps.into_values().chain(pipelines.into_values()));
    wanted.retain(|one| !one.is_empty() && *one != path);
    wanted.sort();
    wanted.dedup();
    let mut left = MAX_TEXT
        .checked_sub(settings.len())
        .ok_or(Error::Unavailable)?;
    if wanted.len() > MAX_BESIDE {
        return Err(Error::Unavailable);
    }
    let mut files = BTreeMap::from([("clinker.toml".to_owned(), settings)]);
    for file in wanted {
        match checkout.store.text(&format!("{root}{file}"), left) {
            Ok(text) => {
                left -= text.len();
                files.insert(file, text);
            }
            // The engine says what is missing, as it does in a run.
            Err(Error::NotFound) => {}
            Err(error) => return Err(error),
        }
    }
    Ok(Selection {
        id: id.to_owned(),
        pipeline,
        path,
        files,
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
            let workspace = WorkspaceId("mine".into());
            let checkout = Checkout {
                owner: None,
                remote: None,
                git: None,
                templates: Arc::default(),
                creatable: Arc::default(),
                pipelines: Arc::default(),
                channels: Some(Arc::default()),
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
            if let Some(index) = shelf.0.lock().unwrap().as_mut() {
                index.checked = Instant::now().checked_sub(2 * FRESH).unwrap();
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
        assert_eq!(page["problems"], 4);
        assert_eq!(page["channels"][3].get("problem"), None);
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
}
