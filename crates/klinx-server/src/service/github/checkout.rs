//! Private working copies are keyed by the OIDC principal, provider account
//! and repository identity. User-supplied paths never select a checkout root.
use super::*;
use klinx_api::{WorkspaceId, WorkspacePath};
use klinx_git::{GitCliOps, GitOps};
use rustix::fs::{CWD, RenameFlags, renameat_with};
use std::{
    fs,
    os::unix::fs::{DirBuilderExt, MetadataExt},
    path::{Path, PathBuf},
    sync::{
        Weak,
        atomic::{AtomicU64, Ordering},
    },
};

// A generation is a hint to reread Git, never evidence of a new revision.
// Share it across linked sessions, releasing idle entries on the next open.
#[derive(Default)]
struct RefHints(Mutex<HashMap<PathBuf, Weak<AtomicU64>>>);

impl RefHints {
    fn for_root(&self, root: &Path) -> std::result::Result<Arc<AtomicU64>, Error> {
        let mut hints = self.0.lock().map_err(|_| Error::Unavailable)?;
        hints.retain(|_, hint| hint.strong_count() > 0);
        if let Some(existing) = hints.get(root).and_then(Weak::upgrade) {
            return Ok(existing);
        }
        let hint = Arc::new(AtomicU64::new(0));
        hints.insert(root.to_owned(), Arc::downgrade(&hint));
        Ok(hint)
    }
}

pub(in crate::service) struct Pool {
    hints: RefHints,
    root: PathBuf,
    _lock: fs::File,
    gate: Arc<Semaphore>,
}

impl Pool {
    pub(in crate::service) fn open(
        path: &Path,
        homes: &[PathBuf],
        assets: &Path,
        secret: Option<&Path>,
    ) -> Option<Self> {
        let root = path.canonicalize().ok()?;
        let metadata = root.metadata().ok()?;
        if !metadata.is_dir()
            || metadata.mode() & 0o077 != 0
            || homes
                .iter()
                .map(PathBuf::as_path)
                .chain([assets])
                .any(|other| other.starts_with(&root) || root.starts_with(other))
            || secret.is_some_and(|p| p.canonicalize().is_ok_and(|p| p.starts_with(&root)))
        {
            return None;
        }
        let lock = fs::File::open(&root).ok()?;
        lock.try_lock().ok()?;
        Some(Self {
            root,
            hints: RefHints::default(),
            _lock: lock,
            gate: Arc::new(Semaphore::new(1)),
        })
    }
}

#[derive(Deserialize, Clone)]
#[serde(deny_unknown_fields)]
pub(in crate::service) struct Repository {
    pub(in crate::service) name: String,
    pub(in crate::service) id: String,
}

#[derive(Clone)]
pub(crate) struct Remote {
    generation: Arc<AtomicU64>,
    pub(in crate::service) repository: Repository,
    pub(in crate::service) workspace_folder: Option<WorkspacePath>,
    account: Account,
}

#[derive(Clone)]
enum Account {
    GitHub(Arc<Credential>),
    Tangled(Arc<tangled::Credential>),
}

impl Account {
    fn live(&self, session: &mut Session) -> bool {
        match self {
            Self::GitHub(c) => {
                matches!(&session.link,Link::Linked(active) if Arc::ptr_eq(c,active))
            }
            Self::Tangled(c) => session.tangled.current(c),
        }
    }
    fn target(
        &self,
        owner: Option<blake3::Hash>,
        document: &DocumentId,
        id: &str,
    ) -> audit::Target {
        match self {
            Self::GitHub(c) => audit::Target::new(owner, document, Some((c.user_id, id))),
            Self::Tangled(c) => audit::Target::tangled(owner, document, &c.did, id),
        }
    }
}

pub(super) enum Transfer {
    Local,
    Read,
    Push,
}

pub(super) struct Authorization {
    pub(super) access: client::Access,
    basic: Option<String>,
}

impl Authorization {
    pub(super) fn basic(&self) -> std::result::Result<&str, Error> {
        self.basic.as_deref().ok_or(Error::Forbidden)
    }
}

impl Remote {
    pub(in crate::service) fn tangled_account(&self) -> Option<&str> {
        match &self.account {
            Account::GitHub(_) => None,
            Account::Tangled(c) => Some(&c.did),
        }
    }

    pub(super) fn commit(
        &self,
        git: &GitCliOps,
        path: &Path,
        message: &str,
    ) -> std::result::Result<(), Error> {
        match &self.account {
            Account::GitHub(c) => git.pipeline_commit(path, message, &c.login, c.user_id),
            Account::Tangled(c) => git.pipeline_commit_tangled(path, message, &c.did),
        }
        .map_err(|_| Error::InvalidRequest)
    }

    pub(in crate::service) fn transport<'a>(
        &'a self,
        host: &'a Host,
    ) -> std::result::Result<klinx_git::HostedRepository<'a>, Error> {
        Ok(match &self.account {
            Account::GitHub(_) => klinx_git::HostedRepository::GitHub {
                origin: &host.github.as_ref().ok_or(Error::Forbidden)?.origin,
                full_name: &self.repository.name,
            },
            Account::Tangled(_) => klinx_git::HostedRepository::Tangled {
                knot: host.tangled.as_ref().ok_or(Error::Forbidden)?.knot(),
                repository_did: &self.repository.id,
            },
        })
    }

    // Local actions still require current read authority. Only a push may
    // request receivePack. A service credential never crosses provider paths.
    pub(super) async fn authorize(
        &self,
        host: &Host,
        key: blake3::Hash,
        operation: Transfer,
    ) -> Result<Authorization> {
        match &self.account {
            Account::GitHub(c) => {
                let access = verify(host, key, c, &self.repository).await?;
                if matches!(operation, Transfer::Push) && !access.push {
                    return Err(Error::Forbidden.into());
                }
                let basic = match operation {
                    Transfer::Local => None,
                    _ => Some(
                        host.github
                            .as_ref()
                            .ok_or(Error::Forbidden)?
                            .git_basic(&key, c)?,
                    ),
                };
                Ok(Authorization { access, basic })
            }
            Account::Tangled(c) => {
                let provider = host.tangled.as_ref().ok_or(Error::Forbidden)?;
                let _slot = provider.permit()?;
                let grant = |op| {
                    provider.git_basic(&key, c, &self.repository.id, &self.repository.name, op)
                };
                let (read, default_branch) = grant(tangled::Operation::UploadPack)
                    .await
                    .ok_or(Error::Forbidden)?;
                let basic = match operation {
                    Transfer::Local => None,
                    Transfer::Read => Some(read),
                    Transfer::Push => {
                        let (write, current) = grant(tangled::Operation::ReceivePack)
                            .await
                            .ok_or(Error::Forbidden)?;
                        if current != default_branch {
                            return Err(Error::StaleInputs.into());
                        }
                        Some(write)
                    }
                };
                // Only owned repositories can reach this point. Final write
                // permission is checked again by the knot at push time.
                Ok(Authorization {
                    access: client::Access {
                        push: true,
                        default_branch: Some(default_branch),
                    },
                    basic,
                })
            }
        }
    }

    pub(in crate::service) fn generation(&self) -> u64 {
        self.generation.load(Ordering::Acquire)
    }

    pub(super) fn ref_changed(&self) {
        self.generation.fetch_add(1, Ordering::Release);
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Selection {
    document: DocumentId,
    link_id: String,
    repository: Repository,
    path: WorkspacePath,
    workspace_folder: Option<WorkspacePath>,
}

/// Keep document identities repository-relative even when the catalog is narrower.
pub(in crate::service) fn in_folder(folder: Option<&WorkspacePath>, path: &WorkspacePath) -> bool {
    folder.is_none_or(|folder| {
        path.as_str()
            .strip_prefix(folder.as_str())
            .is_some_and(|rest| rest.starts_with('/'))
    })
}

fn destination(pool: &Pool, owner: blake3::Hash, origin: &str, user: u64, id: &str) -> PathBuf {
    let key = format!("{owner}\0{origin}\0{user}\0{id}");
    pool.root
        .join(blake3::hash(key.as_bytes()).to_hex().as_str())
}

impl Checkout {
    pub(in crate::service) fn audit_target(&self) -> audit::Target {
        self.audit_target_of(&self.document)
    }

    /// The target of an operation on another document of this checkout.
    pub(in crate::service) fn audit_target_of(&self, document: &DocumentId) -> audit::Target {
        match &self.remote {
            Some(r) => r.account.target(self.owner, document, &r.repository.id),
            None => audit::Target::new(self.owner, document, None),
        }
    }
}

struct Staging(PathBuf);
impl Drop for Staging {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn prepare(
    destination: &Path,
    repository: klinx_git::HostedRepository<'_>,
    basic: &str,
    target: audit::Target,
) -> Result<Option<(Staging, audit::Attempt)>> {
    match destination.symlink_metadata() {
        Ok(meta) if meta.is_dir() && meta.mode() & 0o077 == 0 => return Ok(None),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        _ => return Err(Error::Forbidden.into()),
    }
    let attempt = target.start(audit::Operation::Clone)?;
    let tmp = destination.with_file_name(format!(".incoming-{}", Uuid::new_v4()));
    fs::DirBuilder::new()
        .mode(0o700)
        .create(&tmp)
        .map_err(|_| Error::Unavailable)?;
    let stage = Staging(tmp);
    GitCliOps::clone_hosted(repository, &stage.0.join("tree"), basic)
        .map_err(|_| Error::Unavailable)?;
    Ok(Some((stage, attempt)))
}

pub(in crate::service) fn expire(session: &mut Session) {
    session.link.expire(Instant::now());
    if let Some(checkout) = session.checkout.remote.as_ref().map(|r| r.account.clone())
        && !checkout.live(session)
    {
        session.expired_document = Some(session.checkout.document.clone());
        session.selection = None;
        session.checkout = session.home.clone();
    }
}

fn linked(host: &Host, key: blake3::Hash, request: &Selection) -> Result<Arc<Credential>> {
    with_link(host, key, &request.document, |link| match link {
        Link::Linked(c) if c.id == request.link_id => Ok(c.clone()),
        Link::Linked(_) => Err(Error::StaleInputs.into()),
        _ => Err(Error::Forbidden.into()),
    })
}

pub(super) async fn verify(
    host: &Host,
    key: blake3::Hash,
    credential: &Arc<Credential>,
    repo: &Repository,
) -> Result<client::Access> {
    let provider = host.github.as_ref().ok_or(Error::Forbidden)?;
    let result = provider.confirm(&key, credential, repo).await;
    let mut sessions = host.sessions.lock().map_err(|_| Error::Unavailable)?;
    let session = sessions
        .get_mut(&key)
        .filter(|s| s.expires > Instant::now())
        .ok_or(Error::Unauthenticated)?;
    expire(session);
    if !matches!(&session.link,Link::Linked(c) if Arc::ptr_eq(c,credential)) {
        return Err(Error::Forbidden.into());
    }
    if matches!(result, Err(Failure(Error::Unauthenticated))) {
        session.link = Link::Failed;
        expire(session);
        return Err(Error::Forbidden.into());
    }
    result
}

/// Check current access before returning private contents or modifying a working copy.
pub(in crate::service) async fn accessible(
    host: &Host,
    headers: &HeaderMap,
) -> Result<Arc<Checkout>> {
    let checkout = host.checkout(headers)?;
    if let Some(remote) = &checkout.remote {
        let key = host.key(headers).ok_or(Error::Unauthenticated)?;
        remote.authorize(host, key, Transfer::Local).await?;
        if !Arc::ptr_eq(&host.checkout(headers)?, &checkout) {
            return Err(Error::StaleInputs.into());
        }
    }
    Ok(checkout)
}

/// Check that a selected checkout is still open and may still be read.
pub(in crate::service) async fn still(
    host: &Host,
    headers: &HeaderMap,
    checkout: &Arc<Checkout>,
) -> Result<()> {
    match Arc::ptr_eq(&accessible(host, headers).await?, checkout) {
        true => Ok(()),
        false => Err(Error::StaleInputs.into()),
    }
}

pub(super) async fn select(
    State(host): State<App>,
    headers: HeaderMap,
    Json(request): Json<Selection>,
) -> Result<Json<Value>> {
    let key = host.key(&headers).ok_or(Error::Unauthenticated)?;
    let account = Account::GitHub(linked(&host, key, &request)?);
    select_remote(host, headers, request, account, key).await
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(in crate::service) struct TangledSelection {
    document: DocumentId,
    link_id: String,
    repository_did: String,
    name: String,
    path: WorkspacePath,
    workspace_folder: Option<WorkspacePath>,
}

pub(in crate::service) async fn select_tangled(
    State(host): State<App>,
    headers: HeaderMap,
    Json(input): Json<TangledSelection>,
) -> Result<Json<Value>> {
    let key = host.key(&headers).ok_or(Error::Unauthenticated)?;
    let credential = tangled::linked_checkout(&host, key, &input.document, &input.link_id)?;
    let request = Selection {
        document: input.document,
        link_id: input.link_id,
        path: input.path,
        workspace_folder: input.workspace_folder,
        repository: Repository {
            name: input.name,
            id: input.repository_did,
        },
    };
    select_remote(host, headers, request, Account::Tangled(credential), key).await
}

fn tangled_destination(
    pool: &Pool,
    owner: blake3::Hash,
    knot: &str,
    account: &str,
    repository: &str,
) -> PathBuf {
    let key = format!("tangled\0{owner}\0{knot}\0{account}\0{repository}");
    pool.root
        .join(blake3::hash(key.as_bytes()).to_hex().as_str())
}

async fn select_remote(
    host: App,
    headers: HeaderMap,
    request: Selection,
    account: Account,
    key: blake3::Hash,
) -> Result<Json<Value>> {
    let path = request.path.as_str();
    if !in_folder(request.workspace_folder.as_ref(), &request.path)
        || path.len() > 4096
        || path.chars().any(char::is_control)
        || !path.ends_with(".yaml") && !path.ends_with(".yml")
    {
        return Err(Error::InvalidPath.into());
    }
    let home = host.checkout(&headers)?;
    if home.document != request.document || home.remote.is_some() {
        return Err(Error::StaleInputs.into());
    }
    let owner = home.owner.ok_or(Error::Forbidden)?;
    let id = &request.repository.id;
    let (pool, destination) = match &account {
        Account::GitHub(c) => {
            let provider = host.github.as_ref().ok_or(Error::Forbidden)?;
            let pool = provider.pool.as_ref().ok_or(Error::Forbidden)?;
            (
                pool,
                destination(pool, owner, &provider.origin, c.user_id, id),
            )
        }
        Account::Tangled(c) => {
            let provider = host.tangled.as_ref().ok_or(Error::Forbidden)?;
            let pool = provider.pool.as_ref().ok_or(Error::Forbidden)?;
            (
                pool,
                tangled_destination(pool, owner, provider.knot(), &c.did, id),
            )
        }
    };
    let permit = pool
        .gate
        .clone()
        .try_acquire_owned()
        .map_err(|_| Error::Unavailable)?;
    let remote = Remote {
        account,
        repository: request.repository,
        workspace_folder: request.workspace_folder,
        generation: pool.hints.for_root(&destination)?,
    };
    let check = || -> Result<()> {
        let mut sessions = host.sessions.lock().map_err(|_| Error::Unavailable)?;
        let s = sessions
            .get_mut(&key)
            .filter(|s| s.expires > Instant::now())
            .ok_or(Error::Unauthenticated)?;
        expire(s);
        if !Arc::ptr_eq(&s.checkout, &home) || !remote.account.live(s) {
            return Err(Error::StaleInputs.into());
        }
        Ok(())
    };
    let authorization = remote.authorize(&host, key, Transfer::Read).await?;
    check()?;
    let root = destination.clone();
    let document = DocumentId {
        workspace: WorkspaceId(Uuid::new_v4().to_string()),
        path: request.path.clone(),
    };
    let target = remote
        .account
        .target(Some(owner), &document, &remote.repository.id);
    let source = remote.clone();
    let app = host.clone();
    // Cancellation drops the HTTP future but cannot interrupt spawn_blocking.
    // Hold the permit in the worker until the transport has actually exited.
    let (permit, stage) = tokio::task::spawn_blocking(move || {
        prepare(
            &root,
            source.transport(&app)?,
            authorization.basic()?,
            target,
        )
        .map(|stage| (permit, stage))
    })
    .await
    .map_err(|_| Error::Unavailable)??;
    // A name may have changed owners during clone. Do not publish an
    // unverified clone under the original repository's persistent identity.
    remote.authorize(&host, key, Transfer::Local).await?;
    check()?;
    blocking(move || {
        let _permit = permit;
        if let Some((stage, attempt)) = stage {
            let published = renameat_with(
                CWD,
                stage.0.join("tree"),
                CWD,
                &destination,
                RenameFlags::NOREPLACE,
            )
            .map_err(|_| Error::Unavailable);
            attempt.finish(&published);
            published?;
        }
        let git = GitCliOps::private_checkout(&destination).map_err(|_| Error::Forbidden)?;
        git.verify_hosted_origin(remote.transport(&host)?)
            .map_err(|_| Error::Forbidden)?;
        let store = Storage::open(&destination, document.workspace.clone())?;
        let next = Arc::new(Checkout {
            store,
            git: Some(Arc::new(git)),
            templates: Arc::default(),
            creatable: Arc::default(),
            pipelines: Arc::default(),
            channels: Some(Arc::new(crate::service::channels::Shelf::new(false))),
            owner: Some(owner),
            document,
            remote: Some(remote.clone()),
        });
        let _guard = actions::lock(&next)?;
        if !next
            .git
            .as_ref()
            .ok_or(Error::Forbidden)?
            .is_tracked_yaml(Path::new(next.document.path.as_str()))
            .map_err(|_| Error::Forbidden)?
        {
            return Err(Error::Forbidden);
        }
        let data = opened_locked(&host, &next, Role::Editor)?;
        let mut sessions = host.sessions.lock().map_err(|_| Error::Unavailable)?;
        let session = sessions
            .get_mut(&key)
            .filter(|s| s.expires > Instant::now())
            .ok_or(Error::Unauthenticated)?;
        expire(session);
        if !Arc::ptr_eq(&home, &session.checkout) || !remote.account.live(session) {
            return Err(Error::StaleInputs);
        }
        session.expired_document = None;
        session.selection = None;
        session.checkout = next;
        Ok(data)
    })
    .await
}

pub(in crate::service) async fn home(
    State(host): State<App>,
    headers: HeaderMap,
    Json(request): Json<Context>,
) -> Result<Json<Value>> {
    let key = host.key(&headers).ok_or(Error::Unauthenticated)?;
    blocking(move || {
        let home = {
            let sessions = host.sessions.lock().map_err(|_| Error::Unavailable)?;
            let session = sessions
                .get(&key)
                .filter(|s| s.expires > Instant::now())
                .ok_or(Error::Unauthenticated)?;
            if session.checkout.document != request.document
                && session.expired_document.as_ref() != Some(&request.document)
            {
                return Err(Error::Forbidden);
            }
            session.home.clone()
        };
        let data = opened(&host, &home, Role::Editor)?;
        let mut sessions = host.sessions.lock().map_err(|_| Error::Unavailable)?;
        let session = sessions
            .get_mut(&key)
            .filter(|s| s.expires > Instant::now())
            .ok_or(Error::Unauthenticated)?;
        if session.checkout.document != request.document
            && session.expired_document.as_ref() != Some(&request.document)
        {
            return Err(Error::StaleInputs);
        }
        session.expired_document = None;
        session.selection = None;
        session.checkout = home;
        Ok(data)
    })
    .await
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn private_pool_is_exclusive_and_separate_from_operator_files() {
        let dir = std::env::temp_dir().join(Uuid::new_v4().to_string());
        fs::DirBuilder::new().mode(0o700).create(&dir).unwrap();
        let root = dir.join("pool");
        fs::DirBuilder::new().mode(0o700).create(&root).unwrap();
        let root = root.canonicalize().unwrap();
        let assets = dir.join("web");
        let secret = root.join("secret");
        fs::write(&secret, "fixture").unwrap();
        assert!(Pool::open(&root, &[], &assets, Some(&secret)).is_none());
        assert!(Pool::open(&root, &[], &root, None).is_none());
        assert!(Pool::open(&root, &[root.join("user")], &assets, None).is_none());
        let pool = Pool::open(&root, &[], &assets, None).unwrap();
        assert!(Pool::open(&root, &[], &assets, None).is_none());
        drop(pool);
        fs::set_permissions(&root, fs::Permissions::from_mode(0o755)).unwrap();
        assert!(Pool::open(&root, &[], &assets, None).is_none());
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn storage_key_survives_restart_but_never_crosses_principals_or_repositories() {
        let root = std::env::temp_dir().join(Uuid::new_v4().to_string());
        fs::DirBuilder::new().mode(0o700).create(&root).unwrap();
        let open = || Pool::open(&root, &[], Path::new("dist"), None).unwrap();
        let a = blake3::hash(b"alice");
        let b = blake3::hash(b"bob");
        let saved = destination(&open(), a, "https://github.com", 1, "123");
        let pool = open();
        assert_eq!(saved, destination(&pool, a, "https://github.com", 1, "123"));
        assert_ne!(saved, destination(&pool, b, "https://github.com", 1, "123"));
        assert_ne!(saved, destination(&pool, a, "https://github.com", 2, "123"));
        assert_ne!(saved, destination(&pool, a, "https://github.com", 1, "124"));
        assert_ne!(
            saved,
            destination(&pool, a, "http://127.0.0.1:9000", 1, "123")
        );
        let t = tangled_destination(&pool, a, "knot", "one", "123");
        assert_ne!(saved, t);
        assert_ne!(t, tangled_destination(&pool, b, "knot", "one", "123"));
        assert_ne!(t, tangled_destination(&pool, a, "knot", "two", "123"));
        assert_ne!(t, tangled_destination(&pool, a, "knot", "one", "124"));
        assert_ne!(t, tangled_destination(&pool, a, "other", "one", "123"));
        fs::remove_dir(root).unwrap();
    }
}

#[cfg(test)]
mod folder_tests {
    use super::*;

    #[test]
    fn workspace_folder_requires_a_complete_ancestor() {
        let folder = WorkspacePath::try_from("teams/north").unwrap();
        let includes =
            |path: &str| in_folder(Some(&folder), &WorkspacePath::try_from(path).unwrap());
        assert!(includes("teams/north/orders.yml"));
        assert!(includes("teams/north/配送/orders.yaml"));
        assert!(!includes("teams/northeast/orders.yml"));
        assert!(!includes("teams/North/orders.yml"));
        assert!(!includes("teams/north"));
        assert!(!includes("orders.yml"));
        assert!(in_folder(None, &folder));
    }
}

#[test]
fn reference_hints_follow_only_live_sessions_of_one_checkout() {
    let hints = RefHints::default();
    let root = Path::new("one");
    let first = hints.for_root(root).unwrap();
    let second = hints.for_root(root).unwrap();
    first.fetch_add(1, Ordering::Release);
    assert_eq!(second.load(Ordering::Acquire), 1);
    let independent = hints.for_root(Path::new("other")).unwrap();
    assert_eq!(independent.load(Ordering::Acquire), 0);
    drop((first, second));
    assert_eq!(hints.for_root(root).unwrap().load(Ordering::Acquire), 0);
    assert_eq!(hints.0.lock().unwrap().len(), 2);
}
