//! The ways that people set up the table of records, saved under a name. A
//! view belongs to one person and one pipeline, and nobody else can list it.
use super::*;
use klinx_api::WorkspacePath;
use serde::Serialize;
use serde_json::{Map, Value};
use std::{
    fs,
    io::{self, Read, Write},
    os::unix::fs::{MetadataExt, OpenOptionsExt},
    path::{Path, PathBuf},
};

/// The client offers no more than this many for a pipeline either.
const MOST: usize = 30;
const LONGEST_NAME: usize = 60;
const LARGEST: usize = 64 * 1024;
/// All views of one person.
const LARGEST_FILE: usize = 8 * 1024 * 1024;
const VERSION: u32 = 1;

/// Whose views these are, and of what. Only a session can say so: nothing in it
/// comes from a request, apart from a path that the session has open.
struct Shelf {
    owner: blake3::Hash,
    place: String,
    path: WorkspacePath,
}

impl Shelf {
    /// None for a session without an identity that outlasts the server.
    fn of(checkout: &Checkout) -> Option<Self> {
        Some(Self {
            owner: checkout.owner?,
            place: place(checkout),
            path: checkout.document.path.clone(),
        })
    }
}

/// The repository that the pipeline is in, by the id that its host gave it.
/// Empty for the person's own checkout. The id of a workspace is new each time
/// one is opened, so it cannot tell where a view belongs.
fn place(checkout: &Checkout) -> String {
    checkout.remote.as_ref().map_or_else(String::new, |remote| {
        let host = remote.tangled_account().map_or("github", |_| "tangled");
        format!("{host}:{}", remote.repository.id)
    })
}

/// Names the place to a browser that keeps views itself. Two people who share
/// the browser have different names for it.
pub(super) fn mark(checkout: &Checkout) -> String {
    let mut mark = blake3::Hasher::new_derive_key("klinx views in a browser v1");
    if let Some(owner) = checkout.owner {
        mark.update(owner.as_bytes());
    }
    mark.update(place(checkout).as_bytes());
    mark.finalize().to_hex()[..32].to_owned()
}

/// A folder with one file for each person who saved a view.
pub(crate) struct Store(PathBuf);

/// What is in the file of one person.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Kept {
    version: u32,
    views: Vec<Entry>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Entry {
    place: String,
    path: WorkspacePath,
    view: Map<String, Value>,
}

impl Entry {
    fn is_on(&self, shelf: &Shelf) -> bool {
        self.place == shelf.place && self.path == shelf.path
    }
    fn name(&self) -> &str {
        self.view.get("name").and_then(Value::as_str).unwrap_or("")
    }
}

impl Kept {
    fn on(self, shelf: &Shelf) -> Vec<Map<String, Value>> {
        let here = self.views.into_iter().filter(|entry| entry.is_on(shelf));
        here.map(|entry| entry.view).collect()
    }
}

impl Store {
    /// `others` are the folders whose files the server shows to people.
    pub(crate) fn open(
        folder: &Path,
        others: &[PathBuf],
    ) -> std::result::Result<Self, &'static str> {
        let folder = folder
            .canonicalize()
            .ok()
            .filter(|_| folder.is_absolute())
            .ok_or("views_folder must be the absolute path of a folder that exists")?;
        if others
            .iter()
            .any(|other| folder.starts_with(other) || other.starts_with(&folder))
        {
            return Err("views_folder must be apart from checkouts, data locations and web assets");
        }
        let private = folder
            .metadata()
            .is_ok_and(|meta| meta.is_dir() && meta.mode() & 0o077 == 0);
        if !private {
            return Err("views_folder must be a folder that only its owner can open (mode 0700)");
        }
        Ok(Self(folder))
    }

    fn file(&self, shelf: &Shelf) -> PathBuf {
        self.0.join(format!("{}.json", shelf.owner.to_hex()))
    }

    fn read(&self, shelf: &Shelf) -> std::result::Result<Kept, Error> {
        let file = match fs::File::open(self.file(shelf)) {
            Ok(file) => file,
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                return Ok(Kept {
                    version: VERSION,
                    views: Vec::new(),
                });
            }
            Err(_) => return Err(Error::Unavailable),
        };
        let mut text = Vec::new();
        file.take(LARGEST_FILE as u64 + 1)
            .read_to_end(&mut text)
            .map_err(|_| Error::Unavailable)?;
        // One that cannot be read is never written over.
        serde_json::from_slice(&text)
            .ok()
            .filter(|kept: &Kept| kept.version == VERSION)
            .ok_or(Error::Unavailable)
    }

    fn list(&self, shelf: &Shelf) -> std::result::Result<Vec<Map<String, Value>>, Error> {
        // The file is only ever replaced as a whole, so this needs no lock.
        Ok(self.read(shelf)?.on(shelf))
    }

    fn change(
        &self,
        shelf: &Shelf,
        act: impl FnOnce(&mut Vec<Entry>) -> std::result::Result<(), Error>,
    ) -> std::result::Result<Vec<Map<String, Value>>, Error> {
        // Another tab can save at the same time, and so can the next release
        // of the server, which starts before this one stops.
        let folder = fs::File::open(&self.0).map_err(|_| Error::Unavailable)?;
        folder.lock().map_err(|_| Error::Unavailable)?;
        let mut kept = self.read(shelf)?;
        act(&mut kept.views)?;
        let text = serde_json::to_vec(&kept).map_err(|_| Error::Unavailable)?;
        if text.len() > LARGEST_FILE {
            return Err(Error::InvalidRequest);
        }
        self.replace(shelf, &text, &folder)
            .map_err(|_| Error::Unavailable)?;
        Ok(kept.on(shelf))
    }

    /// A crash leaves the old text or the new one, never a part.
    fn replace(&self, shelf: &Shelf, text: &[u8], folder: &fs::File) -> io::Result<()> {
        // Only one is written at a time, so what a crash left here is not used.
        let draft = self.0.join("draft");
        let written = fs::OpenOptions::new()
            .create(true)
            .write(true)
            .truncate(true)
            .mode(0o600)
            .open(&draft)
            .and_then(|mut file| {
                file.write_all(text)?;
                file.sync_all()
            })
            .and_then(|()| fs::rename(&draft, self.file(shelf)));
        if written.is_err() {
            let _ = fs::remove_file(&draft);
        }
        written?;
        folder.sync_all()
    }

    /// One with the same name is replaced where it is.
    fn save(
        &self,
        shelf: &Shelf,
        name: &str,
        view: Map<String, Value>,
    ) -> std::result::Result<Vec<Map<String, Value>>, Error> {
        self.change(shelf, |all| {
            let same = |entry: &&mut Entry| entry.is_on(shelf) && key(entry.name()) == key(name);
            if let Some(entry) = all.iter_mut().find(same) {
                entry.view = view;
                return Ok(());
            }
            if all.iter().filter(|entry| entry.is_on(shelf)).count() >= MOST {
                return Err(Error::InvalidRequest);
            }
            all.push(Entry {
                place: shelf.place.clone(),
                path: shelf.path.clone(),
                view,
            });
            Ok(())
        })
    }

    fn remove(
        &self,
        shelf: &Shelf,
        name: &str,
    ) -> std::result::Result<Vec<Map<String, Value>>, Error> {
        self.change(shelf, |all| {
            all.retain(|entry| !entry.is_on(shelf) || key(entry.name()) != key(name));
            Ok(())
        })
    }
}

/// Names that differ only in capitals are the same one.
fn key(name: &str) -> String {
    name.to_lowercase()
}

/// The views for a pipeline that is being opened. None where the browser keeps
/// them, and null if they could not be read, which is no reason not to open it.
pub(super) fn opened(host: &Host, checkout: &Checkout) -> Option<Value> {
    let (store, shelf) = (host.views.as_ref()?, Shelf::of(checkout)?);
    Some(store.list(&shelf).map_or(Value::Null, |views| json!(views)))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct List {
    document: DocumentId,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Save {
    document: DocumentId,
    /// What is in one is up to the client. Only its owner gets it back.
    view: Map<String, Value>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Remove {
    document: DocumentId,
    name: String,
}

/// Anyone who can open a pipeline can keep views of it, also without the right
/// to change the pipeline.
pub(super) fn routes(routes: Router<App>) -> Router<App> {
    routes
        .route("/views", post(list).layer(DefaultBodyLimit::max(8192)))
        .route(
            "/views/save",
            post(save).layer(DefaultBodyLimit::max(LARGEST + 8192)),
        )
        .route(
            "/views/remove",
            post(remove).layer(DefaultBodyLimit::max(8192)),
        )
}

async fn respond(
    host: App,
    headers: HeaderMap,
    document: DocumentId,
    act: impl FnOnce(&Store, &Shelf) -> std::result::Result<Vec<Map<String, Value>>, Error>
    + Send
    + 'static,
) -> Result<Json<Value>> {
    let checkout = host.checkout(&headers)?;
    if checkout.document != document {
        return Err(Error::Forbidden.into());
    }
    let shelf = Shelf::of(&checkout).ok_or(Error::NotFound)?;
    blocking(move || {
        let store = host.views.as_ref().ok_or(Error::NotFound)?;
        Ok(json!({ "views": act(store, &shelf)? }))
    })
    .await
}

async fn list(
    State(host): State<App>,
    headers: HeaderMap,
    Json(request): Json<List>,
) -> Result<impl IntoResponse> {
    respond(host, headers, request.document, Store::list).await
}

async fn save(
    State(host): State<App>,
    headers: HeaderMap,
    Json(Save { document, view }): Json<Save>,
) -> Result<impl IntoResponse> {
    let name = view
        .get("name")
        .and_then(Value::as_str)
        .filter(|name| {
            (1..=LONGEST_NAME).contains(&name.chars().count())
                && name.trim() == *name
                && !name.chars().any(char::is_control)
        })
        .ok_or(Error::InvalidRequest)?
        .to_owned();
    if json!(view).to_string().len() > LARGEST {
        return Err(Error::InvalidRequest.into());
    }
    respond(host, headers, document, move |store, shelf| {
        store.save(shelf, &name, view)
    })
    .await
}

async fn remove(
    State(host): State<App>,
    headers: HeaderMap,
    Json(Remove { document, name }): Json<Remove>,
) -> Result<impl IntoResponse> {
    respond(host, headers, document, move |store, shelf| {
        store.remove(shelf, &name)
    })
    .await
}

#[cfg(test)]
mod tests;
