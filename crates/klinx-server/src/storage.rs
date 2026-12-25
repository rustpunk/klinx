//! Linux storage for an exclusively managed checkout. The trusted provisioner
//! selects the root. Callers must authorize the session before using this handle.

use std::fs::File;
use std::io::{Read, Write};
use std::os::unix::fs::MetadataExt;
use std::path::Path;
use std::sync::RwLock;

use klinx_api::{
    ContentHash, Document, DocumentId, SavedDocument, WorkspaceError, WorkspaceId, WriteCondition,
    WriteRequest,
};
use rustix::fs::{
    AtFlags, CWD, Dir, FileType, Mode, OFlags, RenameFlags, ResolveFlags, fchmod, mkdirat, openat2,
    renameat_with, statat, unlinkat,
};
use rustix::io::Errno;
use uuid::Uuid;

const LIMIT: usize = 1024 * 1024;
const DIRECTORY: OFlags = OFlags::DIRECTORY
    .union(OFlags::RDONLY)
    .union(OFlags::CLOEXEC);
const CONFINED: ResolveFlags = ResolveFlags::BENEATH
    .union(ResolveFlags::NO_SYMLINKS)
    .union(ResolveFlags::NO_XDEV);

// All handles to a directory share a lock, including when the checkout is
// reopened. A bounded pool avoids a lock registry keyed by request paths.
// Repository mutations must be excluded by the workspace owner.
fn directory_lock(parent: &File) -> Result<&'static RwLock<()>, WorkspaceError> {
    static LOCKS: [RwLock<()>; 64] = [const { RwLock::new(()) }; 64];
    let dir = parent.metadata().map_err(|_| WorkspaceError::Unavailable)?;
    Ok(&LOCKS[(dir.dev() ^ dir.ino()) as usize % LOCKS.len()])
}

/// What tells whether a file changed since it was read.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Stamp {
    file: u64,
    size: i64,
    changed: (i64, i64),
}

/// What a folder holds.
#[derive(Default)]
pub(crate) struct Listing {
    pub files: Vec<(String, Stamp)>,
    /// What the engine refuses a folder of channels or groups for having: the
    /// first link in it, or a file whose name is not in UTF-8.
    pub refused: Option<String>,
}

const NOT_UTF8: &str = "a file whose name is not in UTF-8";

/// Whether a file with an unreadable name is one that the engine looks at.
fn is_file(dir: impl std::os::fd::AsFd, name: &std::ffi::CStr) -> bool {
    statat(dir, name, AtFlags::SYMLINK_NOFOLLOW)
        .is_ok_and(|meta| FileType::from_raw_mode(meta.st_mode) == FileType::RegularFile)
}

pub(crate) struct Storage {
    root: File,
    id: WorkspaceId,
}

pub(crate) fn hash(text: &str) -> ContentHash {
    ContentHash(blake3::hash(text.as_bytes()).to_hex().to_string())
}

fn error(code: Errno) -> WorkspaceError {
    match code {
        Errno::NOENT => WorkspaceError::NotFound,
        Errno::ACCESS | Errno::PERM => WorkspaceError::Forbidden,
        Errno::LOOP | Errno::XDEV | Errno::NOTDIR | Errno::NAMETOOLONG => {
            WorkspaceError::InvalidPath
        }
        _ => WorkspaceError::Unavailable,
    }
}

impl Storage {
    pub(crate) fn rebind(&self, id: WorkspaceId) -> Result<Self, WorkspaceError> {
        Ok(Self {
            root: self
                .root
                .try_clone()
                .map_err(|_| WorkspaceError::Unavailable)?,
            id,
        })
    }

    pub(crate) fn open(root: &Path, id: WorkspaceId) -> Result<Self, WorkspaceError> {
        let root = openat2(
            CWD,
            root,
            DIRECTORY,
            Mode::empty(),
            ResolveFlags::NO_SYMLINKS,
        )
        .map_err(error)?;
        Ok(Self {
            root: root.into(),
            id,
        })
    }

    // Pin the parent through read, validation, temporary file creation and
    // atomic replacement. Only a single validated component reaches rename.
    fn parent<'a>(&self, id: &'a DocumentId) -> Result<(File, &'a str), WorkspaceError> {
        if self.id != id.workspace {
            return Err(WorkspaceError::Forbidden);
        }
        let path = id.path.as_str();
        if !(path.ends_with(".yaml") || path.ends_with(".yml"))
            || path.chars().any(char::is_control)
        {
            return Err(WorkspaceError::InvalidPath);
        }
        let (dir, name) = path.rsplit_once('/').unwrap_or((".", path));
        let parent = openat2(&self.root, dir, DIRECTORY, Mode::empty(), CONFINED).map_err(error)?;
        Ok((parent.into(), name))
    }

    // A missing parent is a provisioning error, never a request to create a directory.
    pub(crate) fn vacant(&self, id: &DocumentId) -> Result<bool, WorkspaceError> {
        let (parent, name) = self.parent(id)?;
        match entry_handle(&parent, name) {
            Ok(_) => Ok(false),
            Err(WorkspaceError::NotFound) => Ok(true),
            Err(error) => Err(error),
        }
    }

    pub(crate) fn read(&self, id: &DocumentId) -> Result<Document, WorkspaceError> {
        let (parent, name) = self.parent(id)?;
        let _lock = directory_lock(&parent)?
            .read()
            .map_err(|_| WorkspaceError::Unavailable)?;
        let (text, _) = load(&parent, name)?;
        Ok(Document {
            id: id.clone(),
            hash: hash(&text),
            text,
        })
    }

    /// The files directly in a folder whose name ends in one of these, with
    /// what tells whether they changed. A device is left out.
    pub(crate) fn files(&self, folder: &str, endings: &[&str]) -> Result<Listing, WorkspaceError> {
        let dir = openat2(&self.root, folder, DIRECTORY, Mode::empty(), CONFINED).map_err(error)?;
        let mut found = Listing::default();
        let mut link: Option<String> = None;
        for entry in rustix::fs::Dir::read_from(&dir).map_err(error)? {
            let entry = entry.map_err(error)?;
            let Ok(name) = entry.file_name().to_str() else {
                if is_file(&dir, entry.file_name()) {
                    found.refused = Some(NOT_UTF8.into());
                }
                continue;
            };
            if entry.file_type() == FileType::Symlink
                && link.as_deref().is_none_or(|link| name < link)
            {
                link = Some(name.to_owned());
            }
            if !endings.iter().any(|ending| name.ends_with(ending)) {
                continue;
            }
            let meta = statat(&dir, name, AtFlags::SYMLINK_NOFOLLOW).map_err(error)?;
            if FileType::from_raw_mode(meta.st_mode) == FileType::RegularFile {
                let stamp = Stamp {
                    file: meta.st_ino,
                    size: meta.st_size,
                    changed: (meta.st_ctime, meta.st_ctime_nsec as i64),
                };
                found.files.push((name.to_owned(), stamp));
            }
        }
        found.files.sort_by(|a, b| a.0.cmp(&b.0));
        let link = link.map(|name| format!("the link {name}"));
        found.refused = link.or(found.refused);
        Ok(found)
    }

    /// The files with an ending in a folder and those within it, by their path
    /// from the root, in the depth the engine looks at. Also what the engine
    /// refuses the folder for, if there is something.
    pub(crate) fn tree(
        &self,
        folder: &str,
        ending: &str,
        most: usize,
    ) -> Result<(Vec<String>, Option<String>), WorkspaceError> {
        let mut found = Vec::new();
        let mut link: Option<String> = None;
        let mut unnamed = false;
        let mut folders = vec![(folder.to_owned(), 1)];
        let mut seen = 0;
        while let Some((folder, depth)) = folders.pop() {
            seen += 1;
            if seen > most {
                return Err(WorkspaceError::Unavailable);
            }
            let dir =
                openat2(&self.root, &folder, DIRECTORY, Mode::empty(), CONFINED).map_err(error)?;
            for entry in rustix::fs::Dir::read_from(&dir).map_err(error)? {
                let entry = entry.map_err(error)?;
                let Ok(name) = entry.file_name().to_str() else {
                    unnamed |= is_file(&dir, entry.file_name());
                    continue;
                };
                if matches!(name, "." | "..") {
                    continue;
                }
                let meta = statat(&dir, name, AtFlags::SYMLINK_NOFOLLOW).map_err(error)?;
                let path = format!("{folder}/{name}");
                match FileType::from_raw_mode(meta.st_mode) {
                    FileType::Directory if depth < 16 => folders.push((path, depth + 1)),
                    FileType::RegularFile if name.ends_with(ending) => found.push(path),
                    FileType::Symlink if link.as_ref().is_none_or(|link| path < *link) => {
                        link = Some(path);
                    }
                    _ => {}
                }
                if found.len() > most {
                    return Err(WorkspaceError::Unavailable);
                }
            }
        }
        found.sort();
        let link = link.map(|path| format!("the link {path}"));
        Ok((found, link.or(unnamed.then(|| NOT_UTF8.into()))))
    }

    /// Whether a path of the workspace leads nowhere. One that this server does
    /// not follow, such as a link, is not said to.
    pub(crate) fn lacks(&self, path: &str) -> bool {
        let flags = OFlags::PATH | OFlags::CLOEXEC;
        let found = openat2(&self.root, path, flags, Mode::empty(), CONFINED);
        matches!(found, Err(Errno::NOENT | Errno::NOTDIR))
    }

    /// Whether a path of the workspace is a folder that this server opens.
    pub(crate) fn is_folder(&self, path: &str) -> bool {
        openat2(&self.root, path, DIRECTORY, Mode::empty(), CONFINED).is_ok()
    }

    /// The text of a workspace file that is not opened as a document.
    pub(crate) fn text(&self, path: &str, most: usize) -> Result<String, WorkspaceError> {
        let (dir, name) = path.rsplit_once('/').unwrap_or((".", path));
        let dir = openat2(&self.root, dir, DIRECTORY, Mode::empty(), CONFINED).map_err(error)?;
        Ok(load_within(&dir.into(), name, most)?.0)
    }

    pub(crate) fn save(&self, request: &WriteRequest) -> Result<SavedDocument, WorkspaceError> {
        let (parent, name) = self.parent(&request.document)?;
        self.put(&parent, name, &request.text, &request.expected, LIMIT)?;
        Ok(SavedDocument {
            document: request.document.clone(),
            hash: hash(&request.text),
        })
    }

    /// Change a workspace file that is not opened as a document, if it still
    /// has the text that the change is for.
    pub(crate) fn replace(
        &self,
        path: &str,
        was: &str,
        text: &str,
        most: usize,
    ) -> Result<(), WorkspaceError> {
        let (dir, name) = path.rsplit_once('/').unwrap_or((".", path));
        let dir = openat2(&self.root, dir, DIRECTORY, Mode::empty(), CONFINED).map_err(error)?;
        let expected = WriteCondition::Match(hash(was));
        self.put(&dir.into(), name, text, &expected, most)
    }

    /// Make a folder in another one, which is made as well if it is missing.
    /// A folder that exists is a conflict, because it can hold other files. So is
    /// one whose name differs in the case of a letter, which is the same folder
    /// where the files are checked out on Windows.
    pub(crate) fn folder(&self, parent: &str, name: &str) -> Result<(), WorkspaceError> {
        // The mask of the server decides who else can read it.
        let mode = Mode::RWXU | Mode::RWXG | Mode::RWXO;
        let open = |path: &str| openat2(&self.root, path, DIRECTORY, Mode::empty(), CONFINED);
        let parent = match open(parent) {
            Err(Errno::NOENT) => {
                let (above, last) = parent.rsplit_once('/').unwrap_or((".", parent));
                match mkdirat(&open(above).map_err(error)?, last, mode) {
                    Ok(()) | Err(Errno::EXIST) => open(parent).map_err(error)?,
                    Err(code) => return Err(error(code)),
                }
            }
            found => found.map_err(error)?,
        };
        for entry in Dir::read_from(&parent).map_err(error)? {
            let known = entry.map_err(error)?;
            if known.file_name().to_string_lossy().to_lowercase() == name.to_lowercase() {
                return Err(WorkspaceError::Conflict { current: None });
            }
        }
        match mkdirat(&parent, name, mode) {
            Err(Errno::EXIST) => Err(WorkspaceError::Conflict { current: None }),
            made => made.map_err(error),
        }
    }

    /// Take back a folder that was just made, with the files put in it.
    pub(crate) fn discard(&self, parent: &str, name: &str, files: &[&str]) {
        let folder = format!("{parent}/{name}");
        let open = |path: &str| openat2(&self.root, path, DIRECTORY, Mode::empty(), CONFINED);
        if let Ok(dir) = open(&folder) {
            for file in files {
                let _ = unlinkat(&dir, *file, AtFlags::empty());
            }
        }
        if let Ok(dir) = open(parent) {
            let _ = unlinkat(&dir, name, AtFlags::REMOVEDIR);
        }
    }

    fn put(
        &self,
        parent: &File,
        name: &str,
        text: &str,
        expected: &WriteCondition,
        most: usize,
    ) -> Result<(), WorkspaceError> {
        if text.len() > most {
            return Err(WorkspaceError::InvalidRequest);
        }
        let _lock = directory_lock(parent)?
            .write()
            .map_err(|_| WorkspaceError::Unavailable)?;
        let check = || match load_within(parent, name, most) {
            Ok((current, mode)) => {
                expected.check(Some(&hash(&current)))?;
                if !mode.contains(Mode::WUSR) {
                    return Err(WorkspaceError::Forbidden);
                }
                Ok(mode)
            }
            Err(WorkspaceError::NotFound) => {
                expected.check(None)?;
                Ok(Mode::RUSR | Mode::WUSR)
            }
            Err(err) => Err(err),
        };
        let mode = check()?;
        let tmp = format!(".klinx-{}.tmp", Uuid::new_v4());
        let mut file = File::from(
            openat2(
                parent,
                tmp.as_str(),
                OFlags::CREATE | OFlags::EXCL | OFlags::WRONLY | OFlags::CLOEXEC,
                Mode::RUSR | Mode::WUSR,
                CONFINED,
            )
            .map_err(error)?,
        );
        let replace = || -> Result<(), WorkspaceError> {
            file.write_all(text.as_bytes())
                .map_err(|_| WorkspaceError::Unavailable)?;
            fchmod(&file, mode).map_err(error)?;
            file.sync_all().map_err(|_| WorkspaceError::Unavailable)?;
            drop(file);
            let flags = match expected {
                WriteCondition::Create => RenameFlags::NOREPLACE,
                WriteCondition::Match(_) => {
                    if check()? != mode {
                        return Err(WorkspaceError::Forbidden);
                    }
                    RenameFlags::empty()
                }
            };
            match renameat_with(parent, tmp.as_str(), parent, name, flags) {
                Ok(()) => Ok(()),
                Err(Errno::EXIST) => Err(WorkspaceError::Conflict {
                    current: Some(hash(&load_within(parent, name, most)?.0)),
                }),
                Err(err) => Err(error(err)),
            }
        };
        if let Err(err) = replace() {
            let _ = unlinkat(parent, tmp.as_str(), AtFlags::empty());
            return Err(err);
        }
        parent.sync_all().map_err(|_| WorkspaceError::Unavailable)
    }
}

fn entry_handle(parent: &File, name: &str) -> Result<(File, std::fs::Metadata), WorkspaceError> {
    // Inspect the pinned entry without opening a device or blocking on a FIFO.
    let entry = File::from(
        openat2(
            parent,
            name,
            OFlags::PATH | OFlags::CLOEXEC,
            Mode::empty(),
            CONFINED,
        )
        .map_err(error)?,
    );
    let meta = entry.metadata().map_err(|_| WorkspaceError::Unavailable)?;
    if !meta.is_file() || meta.nlink() != 1 {
        return Err(WorkspaceError::InvalidPath);
    }
    Ok((entry, meta))
}

fn regular_file(parent: &File, name: &str) -> Result<(File, Mode), WorkspaceError> {
    let (_entry, meta) = entry_handle(parent, name)?;
    let file = File::from(
        openat2(
            parent,
            name,
            OFlags::RDONLY | OFlags::NONBLOCK | OFlags::NOCTTY | OFlags::CLOEXEC,
            Mode::empty(),
            CONFINED,
        )
        .map_err(error)?,
    );
    let actual = file.metadata().map_err(|_| WorkspaceError::Unavailable)?;
    if actual.ino() != meta.ino() || actual.dev() != meta.dev() || actual.nlink() != 1 {
        return Err(WorkspaceError::InvalidPath);
    }
    Ok((file, Mode::from_bits_truncate(actual.mode() & 0o777)))
}

/// A pinned mount with no write methods. Resolve even nested assignments
/// under this descriptor on every read, including after file replacement.
pub(crate) struct DataRoot(File);

impl DataRoot {
    pub(crate) fn open(root: &Path) -> Result<Self, WorkspaceError> {
        let dir = openat2(
            CWD,
            root,
            DIRECTORY,
            Mode::empty(),
            ResolveFlags::NO_SYMLINKS,
        )
        .map_err(error)?;
        Ok(Self(dir.into()))
    }

    pub(crate) fn preview(
        &self,
        path: &klinx_api::WorkspacePath,
    ) -> Result<(String, bool), WorkspaceError> {
        const MAX: usize = 64 * 1024;
        let (file, _) = regular_file(&self.0, path.as_str())?;
        let mut bytes = Vec::new();
        file.take(MAX as u64 + 1)
            .read_to_end(&mut bytes)
            .map_err(|_| WorkspaceError::Unavailable)?;
        let truncated = bytes.len() > MAX;
        bytes.truncate(MAX);
        if let Err(err) = std::str::from_utf8(&bytes) {
            if !truncated || err.error_len().is_some() {
                return Err(WorkspaceError::InvalidRequest);
            }
            bytes.truncate(err.valid_up_to());
        }
        if bytes.contains(&0) {
            return Err(WorkspaceError::InvalidRequest);
        }
        Ok((
            String::from_utf8(bytes).map_err(|_| WorkspaceError::InvalidRequest)?,
            truncated,
        ))
    }
}

fn load(parent: &File, name: &str) -> Result<(String, Mode), WorkspaceError> {
    load_within(parent, name, LIMIT)
}

fn load_within(parent: &File, name: &str, most: usize) -> Result<(String, Mode), WorkspaceError> {
    let (file, mode) = regular_file(parent, name)?;
    let mut bytes = Vec::new();
    file.take(most as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| WorkspaceError::Unavailable)?;
    if bytes.len() > most {
        return Err(WorkspaceError::InvalidRequest);
    }
    let text = String::from_utf8(bytes).map_err(|_| WorkspaceError::InvalidRequest)?;
    Ok((text, mode))
}

#[cfg(test)]
mod tests {
    use super::*;
    use klinx_api::WorkspacePath;
    use std::fs;
    use std::os::unix::fs::{PermissionsExt, symlink};
    use std::path::PathBuf;
    use std::sync::Barrier;
    use std::thread;

    struct Fixture(PathBuf);

    impl Fixture {
        fn new() -> Self {
            let path = std::env::temp_dir().join(format!("klinx-store-{}", Uuid::new_v4()));
            fs::create_dir(&path).unwrap();
            Self(path)
        }

        fn open(&self) -> Storage {
            Storage::open(&self.0, WorkspaceId("mine".into())).unwrap()
        }
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn mounted_data_checks_each_open_and_truncates_on_utf8_boundaries() {
        let mount = Fixture::new();
        let other = Fixture::new();
        let folder = mount.0.join("samples");
        fs::create_dir(&folder).unwrap();
        let file = folder.join("orders.csv");
        let root = DataRoot::open(&mount.0).unwrap();
        let read = || root.preview(&id("samples/orders.csv").path);
        let prefix = "a".repeat(65535);
        fs::write(&file, format!("{prefix}é")).unwrap();
        assert_eq!(read().unwrap(), (prefix, true));
        fs::write(&file, "b".repeat(65536)).unwrap();
        assert_eq!(read().unwrap(), ("b".repeat(65536), false));
        for binary in [b"\0".as_slice(), &[255]] {
            fs::write(&file, binary).unwrap();
            assert_eq!(read(), Err(WorkspaceError::InvalidRequest));
        }
        fs::remove_file(&file).unwrap();
        let outside = other.0.join("orders.csv");
        fs::write(&outside, "outside").unwrap();
        fs::hard_link(&outside, &file).unwrap();
        assert_eq!(read(), Err(WorkspaceError::InvalidPath));
        fs::remove_file(&file).unwrap();
        symlink(&outside, &file).unwrap();
        assert_eq!(read(), Err(WorkspaceError::InvalidPath));
        fs::remove_file(&file).unwrap();
        fs::remove_dir(&folder).unwrap();
        symlink(&other.0, &folder).unwrap();
        assert_eq!(read(), Err(WorkspaceError::InvalidPath));
        assert!(DataRoot::open(&folder).is_err());
    }

    fn id(path: &str) -> DocumentId {
        DocumentId {
            workspace: WorkspaceId("mine".into()),
            path: WorkspacePath::try_from(path).unwrap(),
        }
    }

    fn write(
        storage: &Storage,
        document: &DocumentId,
        text: &str,
        expected: WriteCondition,
    ) -> Result<SavedDocument, WorkspaceError> {
        storage.save(&WriteRequest {
            document: document.clone(),
            text: text.into(),
            expected,
        })
    }

    #[test]
    fn saves_exact_bytes_and_permissions_and_rejects_stale_validators() {
        let root = Fixture::new();
        let storage = root.open();
        fs::create_dir(root.0.join("nested")).unwrap();
        let doc = id("nested/é.yml");
        let path = root.0.join(doc.path.as_str());
        let original = "# π\r\nname: café\r\n";
        let created = write(&storage, &doc, original, WriteCondition::Create).unwrap();
        assert_eq!(fs::metadata(&path).unwrap().mode() & 0o777, 0o600);
        let expected = WriteCondition::Match(created.hash.clone());
        let read = storage.read(&doc).unwrap();
        assert_eq!(read.text, original);
        assert_eq!(read.hash, created.hash);
        assert_eq!(
            write(&storage, &doc, "", WriteCondition::Create),
            Err(WorkspaceError::Conflict {
                current: Some(read.hash)
            })
        );
        fs::set_permissions(&path, fs::Permissions::from_mode(0o640)).unwrap();
        let latest = write(&storage, &doc, "edited", expected.clone()).unwrap();
        assert_eq!(fs::metadata(&path).unwrap().mode() & 0o777, 0o640);
        assert_eq!(
            write(&storage, &doc, "stale", expected.clone()),
            Err(WorkspaceError::Conflict {
                current: Some(latest.hash.clone())
            })
        );
        fs::set_permissions(&path, fs::Permissions::from_mode(0o440)).unwrap();
        assert_eq!(
            write(
                &storage,
                &doc,
                "readonly",
                WriteCondition::Match(latest.hash)
            ),
            Err(WorkspaceError::Forbidden)
        );
        assert_eq!(fs::read_to_string(&path).unwrap(), "edited");
        fs::remove_file(path).unwrap();
        assert_eq!(
            write(&storage, &doc, "stale", expected),
            Err(WorkspaceError::Conflict { current: None })
        );
        assert_eq!(fs::read_dir(root.0.join("nested")).unwrap().count(), 0);
    }

    #[test]
    fn denies_other_workspaces_and_rejects_aliases_before_reading_or_replacing() {
        let root = Fixture::new();
        let outside = Fixture::new();
        let storage = root.open();
        let mut foreign = id("missing.yaml");
        foreign.workspace = WorkspaceId("other".into());
        assert_eq!(storage.read(&foreign), Err(WorkspaceError::Forbidden));
        assert_eq!(
            write(&storage, &foreign, "", WriteCondition::Create),
            Err(WorkspaceError::Forbidden)
        );
        let secret = outside.0.join("secret.yaml");
        fs::write(&secret, "secret").unwrap();
        symlink(&outside.0, root.0.join("alias")).unwrap();
        symlink(&secret, root.0.join("file.yaml")).unwrap();
        fs::hard_link(&secret, root.0.join("hard.yaml")).unwrap();
        fs::create_dir(root.0.join("dir.yaml")).unwrap();
        assert!(Storage::open(&root.0.join("alias"), WorkspaceId("wrong".into())).is_err());
        for name in [
            "alias/secret.yaml",
            "file.yaml",
            "hard.yaml",
            "dir.yaml",
            "config.toml",
        ] {
            let doc = id(name);
            assert_eq!(storage.read(&doc), Err(WorkspaceError::InvalidPath));
            assert_eq!(
                write(
                    &storage,
                    &doc,
                    "changed",
                    WriteCondition::Match(hash("secret"))
                ),
                Err(WorkspaceError::InvalidPath)
            );
        }
        assert_eq!(
            write(&storage, &id("alias/new.yaml"), "", WriteCondition::Create),
            Err(WorkspaceError::InvalidPath)
        );
        assert!(!outside.0.join("new.yaml").exists());
        assert_eq!(fs::read_to_string(secret).unwrap(), "secret");
        for path in ["../a.yml", "x/../a.yml", "/a.yml", ".GiT/x.yml"] {
            assert!(WorkspacePath::try_from(path).is_err());
        }
    }

    #[test]
    fn root_handle_cannot_be_redirected_and_cross_mount_lookup_fails() {
        let root = Fixture::new();
        let dir = root.0.join("dir");
        let old = root.0.join("old");
        fs::create_dir(&dir).unwrap();
        let storage = Storage::open(&dir, WorkspaceId("mine".into())).unwrap();
        fs::rename(&dir, &old).unwrap();
        fs::create_dir(&dir).unwrap();
        write(&storage, &id("new.yaml"), "bound", WriteCondition::Create).unwrap();
        assert_eq!(fs::read_to_string(old.join("new.yaml")).unwrap(), "bound");
        assert!(!dir.join("new.yaml").exists());

        // Linux procfs is a separate mount. Look up only the parent handle.
        if let Ok(procfs) = fs::metadata("/proc")
            && procfs.dev() != fs::metadata("/").unwrap().dev()
        {
            let system = Storage::open(Path::new("/"), WorkspaceId("mine".into())).unwrap();
            assert_eq!(
                system.parent(&id("proc/sample.yml")).unwrap_err(),
                WorkspaceError::InvalidPath
            );
        }
    }

    #[test]
    fn limits_bytes_and_refuses_lossy_decoding() {
        let root = Fixture::new();
        let storage = root.open();
        let doc = id("pipeline.yaml");
        let text = "é".repeat(LIMIT / 2);
        let saved = write(&storage, &doc, &text, WriteCondition::Create).unwrap();
        let big = format!("{text}!");
        assert_eq!(
            write(&storage, &doc, &big, WriteCondition::Match(saved.hash)),
            Err(WorkspaceError::InvalidRequest)
        );
        assert_eq!(storage.read(&doc).unwrap().text, text);
        let file = root.0.join("pipeline.yaml");
        fs::write(&file, big).unwrap();
        assert_eq!(storage.read(&doc), Err(WorkspaceError::InvalidRequest));
        fs::write(&file, [0xff]).unwrap();
        assert_eq!(storage.read(&doc), Err(WorkspaceError::InvalidRequest));
    }

    #[test]
    fn readers_observe_one_complete_edition_while_replacing() {
        let root = Fixture::new();
        let doc = id("nested.yaml");
        let writer = root.open();
        let reader = root.open();
        let first = "a".repeat(8192);
        let second = "b".repeat(8192);
        let mut saved = write(&writer, &doc, &first, WriteCondition::Create).unwrap();
        let barrier = Barrier::new(2);
        thread::scope(|scope| {
            scope.spawn(|| {
                barrier.wait();
                for _ in 0..80 {
                    let document = reader.read(&doc).unwrap();
                    assert!(document.text == first || document.text == second);
                    assert_eq!(document.hash, hash(&document.text));
                }
            });
            barrier.wait();
            for i in 0..10 {
                let text = if i % 2 == 0 { &second } else { &first };
                saved = write(&writer, &doc, text, WriteCondition::Match(saved.hash)).unwrap();
            }
        });
    }

    #[test]
    fn handles_racing_to_create_or_replace_accept_only_one_writer() {
        let root = Fixture::new();
        let doc = id("pipeline.yaml");
        let barrier = Barrier::new(2);
        let race = |expected: WriteCondition| {
            let save = |text: &str| {
                let storage = root.open();
                barrier.wait();
                write(&storage, &doc, text, expected.clone())
            };
            let (a, b) = thread::scope(|s| {
                let concurrent = s.spawn(|| save("left"));
                (save("right"), concurrent.join().unwrap())
            });
            let winner = match (a, b) {
                (
                    Ok(winner),
                    Err(WorkspaceError::Conflict {
                        current: Some(actual),
                    }),
                )
                | (
                    Err(WorkspaceError::Conflict {
                        current: Some(actual),
                    }),
                    Ok(winner),
                ) => {
                    assert_eq!(winner.hash, actual);
                    winner
                }
                results => panic!("unexpected concurrent save results {results:?}"),
            };
            assert_eq!(root.open().read(&doc).unwrap().hash, winner.hash);
        };
        race(WriteCondition::Create);
        fs::write(root.0.join("pipeline.yaml"), "other").unwrap();
        race(WriteCondition::Match(hash("other")));
        assert_eq!(fs::read_dir(&root.0).unwrap().count(), 1);
    }
}
