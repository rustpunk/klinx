//! A location is an operator-assigned read capability, independent of the
//! writable checkout. Only its logical ID and assigned file names leave the host.
use super::*;
use crate::storage::DataRoot;
use klinx_api::{
    WorkspacePath,
    v1::{DataList, DataRead},
};
use std::{
    collections::HashSet,
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Grant {
    id: String,
    root: PathBuf,
    roles: Vec<Role>,
    paths: Vec<WorkspacePath>,
    #[cfg(feature = "debugger")]
    debug_orders: Option<WorkspacePath>,
    #[cfg(feature = "debugger")]
    debug_input: Option<DebugInput>,
}

#[cfg(feature = "debugger")]
#[derive(Clone, Deserialize)]
#[serde(deny_unknown_fields)]
struct DebugInput {
    node: String,
    path: WorkspacePath,
    fields: Vec<String>,
}

struct Location {
    id: String,
    root: DataRoot,
    roles: Vec<Role>,
    paths: Vec<WorkspacePath>,
    #[cfg(feature = "debugger")]
    debug_orders: Option<WorkspacePath>,
    #[cfg(feature = "debugger")]
    debug_input: Option<DebugInput>,
}

#[derive(Default)]
pub(super) struct Locations(
    HashMap<blake3::Hash, Vec<Location>>,
    #[cfg(feature = "debugger")] pub(super) visitor::Samples,
);

impl Locations {
    #[cfg(feature = "debugger")]
    pub(super) fn debug_inputs(
        &self,
        checkout: &Checkout,
    ) -> Vec<(&str, &str, compile::preview::fixture::Binding)> {
        use compile::preview::fixture::Binding;
        let virtual_inputs = self
            .1
            .inputs(checkout.owner, checkout.document.path.as_str())
            .iter()
            .map(|s| (s.id, s.path, s.binding()));
        virtual_inputs
            .chain(self.allowed(checkout.owner, Role::Editor).filter_map(|l| {
                let (path, binding) = if let Some(input) = &l.debug_input {
                    (
                        &input.path,
                        Binding {
                            node: input.node.clone(),
                            fields: input.fields.clone(),
                            legacy: false,
                        },
                    )
                } else {
                    (
                        l.debug_orders.as_ref()?,
                        Binding {
                            node: "orders".into(),
                            fields: vec![],
                            legacy: true,
                        },
                    )
                };
                Some((l.id.as_str(), path.as_str(), binding))
            }))
            .collect()
    }

    #[cfg(feature = "debugger")]
    pub(super) fn snapshot(
        &self,
        checkout: &Checkout,
        id: &str,
    ) -> std::result::Result<String, Error> {
        if let Some(sample) = self
            .1
            .find(checkout.owner, checkout.document.path.as_str(), id)
        {
            return checkout
                .audit_target()
                .data(id, Some(sample.path))
                .inspect(audit::Operation::DataRead, || Ok(sample.read()));
        }
        let grant = self
            .allowed(checkout.owner, Role::Editor)
            .find(|l| l.id == id)
            .ok_or(Error::Forbidden)?;
        let path = grant
            .debug_input
            .as_ref()
            .map(|i| &i.path)
            .or(grant.debug_orders.as_ref())
            .ok_or(Error::Forbidden)?;
        checkout
            .audit_target()
            .data(id, Some(path.as_str()))
            .inspect(audit::Operation::DataRead, || {
                let (text, partial) = grant.root.preview(path)?;
                if partial {
                    return Err(Error::InvalidRequest);
                }
                Ok(text)
            })
    }

    fn allowed(&self, owner: Option<blake3::Hash>, role: Role) -> impl Iterator<Item = &Location> {
        owner
            .and_then(|o| self.0.get(&o))
            .into_iter()
            .flatten()
            .filter(move |l| l.roles.contains(&role))
    }

    pub(super) fn names(&self, owner: Option<blake3::Hash>, role: Role) -> Vec<&str> {
        self.allowed(owner, role).map(|l| l.id.as_str()).collect()
    }
}

impl Host {
    /// Return the roots to reserve when validating Git storage and credentials.
    pub(crate) fn provision_data(
        &mut self,
        config: &oidc::Config,
        homes: &[PathBuf],
        assets: &Path,
        settings: &Path,
    ) -> std::result::Result<Vec<PathBuf>, Error> {
        let mut roots = Vec::new();
        let mut locations = Locations::default();
        for account in &config.accounts {
            let owner = account.owner(&config.issuer);
            let mut names = HashSet::new();
            if account.data_locations.len() > 32 {
                return Err(Error::InvalidRequest);
            }
            for grant in &account.data_locations {
                let mut paths = HashSet::new();
                if !names.insert(&grant.id)
                    || !(1..=64).contains(&grant.id.len())
                    || !grant
                        .id
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
                    || !matches!(
                        grant.roles.as_slice(),
                        [_] | [Role::Editor, Role::Viewer] | [Role::Viewer, Role::Editor]
                    )
                    || !(1..=256).contains(&grant.paths.len())
                    || grant.paths.iter().any(|p| {
                        let path = p.as_str();
                        path.len() > 1024
                            || path.chars().any(char::is_control)
                            || path
                                .split('/')
                                .any(|part| part.starts_with('.') || part.len() > 255)
                            || !paths.insert(path)
                    })
                {
                    return Err(Error::InvalidRequest);
                }
                let root = &grant.root;
                if !root.is_absolute()
                    || root.canonicalize().as_ref().ok() != Some(root)
                    || settings.starts_with(root)
                {
                    return Err(Error::InvalidPath);
                }
                let meta = root.metadata().map_err(|_| Error::InvalidPath)?;
                for other in homes.iter().map(PathBuf::as_path).chain([assets]) {
                    let m = other.metadata().map_err(|_| Error::InvalidPath)?;
                    if other.starts_with(root)
                        || root.starts_with(other)
                        || (meta.dev(), meta.ino()) == (m.dev(), m.ino())
                    {
                        return Err(Error::InvalidPath);
                    }
                }
                #[cfg(feature = "debugger")]
                {
                    let permitted =
                        |p| grant.paths.contains(p) && grant.roles.contains(&Role::Editor);
                    let label = |v: &str| {
                        !v.is_empty() && v.len() <= 256 && !v.chars().any(char::is_control)
                    };
                    if grant.debug_orders.as_ref().is_some_and(|p| !permitted(p))
                        || grant.debug_input.as_ref().is_some_and(|i| {
                            grant.debug_orders.is_some()
                                || !permitted(&i.path)
                                || !label(&i.node)
                                || !(1..=64).contains(&i.fields.len())
                                || i.fields.iter().any(|name| !label(name))
                                || i.fields.iter().collect::<HashSet<_>>().len() != i.fields.len()
                        })
                    {
                        return Err(Error::InvalidRequest);
                    }
                }
                locations.0.entry(owner).or_default().push(Location {
                    id: grant.id.clone(),
                    root: DataRoot::open(root)?,
                    roles: grant.roles.clone(),
                    paths: grant.paths.clone(),
                    #[cfg(feature = "debugger")]
                    debug_orders: grant.debug_orders.clone(),
                    #[cfg(feature = "debugger")]
                    debug_input: grant.debug_input.clone(),
                });
                roots.push(root.clone());
            }
        }
        self.locations = locations;
        Ok(roots)
    }
}

impl Host {
    /// Whether what the operator keeps on the server may be named or read here.
    /// Anyone who can write to a linked repository decides what its pipelines
    /// do, so they are not told of it.
    pub(super) fn data_allowed(&self, checkout: &Checkout) -> bool {
        #[cfg(feature = "debugger")]
        return self.preview_allowed(checkout);
        #[cfg(not(feature = "debugger"))]
        checkout.remote.is_none()
    }
}

pub(super) async fn list(
    State(host): State<App>,
    headers: HeaderMap,
    Json(request): Json<DataList>,
) -> Result<Json<serde_json::Value>> {
    access(host, headers, request.document, request.location, None).await
}

pub(super) async fn read(
    State(host): State<App>,
    headers: HeaderMap,
    Json(request): Json<DataRead>,
) -> Result<Json<serde_json::Value>> {
    access(
        host,
        headers,
        request.document,
        request.location,
        Some(request.path),
    )
    .await
}

async fn access(
    host: App,
    headers: HeaderMap,
    document: DocumentId,
    location: String,
    path: Option<WorkspacePath>,
) -> Result<Json<serde_json::Value>> {
    let checkout = github::checkout::accessible(&host, &headers).await?;
    if checkout.document != document || !host.data_allowed(&checkout) {
        return Err(Error::Forbidden.into());
    }
    let role = host.role(&headers)?;
    let permit = host
        .searches
        .clone()
        .try_acquire_owned()
        .map_err(|_| Error::Unavailable)?;
    let active = checkout.clone();
    let context = host.clone();
    let response = blocking(move || {
        let _permit = permit;
        let operation = if path.is_some() { audit::Operation::DataRead } else { audit::Operation::DataList };
        let target = active.audit_target().data(&location, path.as_ref().map(WorkspacePath::as_str));
        target.inspect(operation, || {
            let grant = context.locations.allowed(active.owner, role)
                .find(|l| l.id == location).ok_or(Error::Forbidden)?;
            if let Some(path) = path {
                if !grant.paths.contains(&path) {
                    return Err(Error::Forbidden);
                }
                let (text, truncated) = grant.root.preview(&path)?;
                Ok(json!({ "document": document, "location": location, "path": path, "text": text, "truncated": truncated }))
            } else {
                Ok(json!({ "document": document, "location": location, "paths": grant.paths }))
            }
        })
    }).await?;
    if !Arc::ptr_eq(&checkout, &host.checkout(&headers)?) || host.role(&headers)? != role {
        return Err(Error::StaleInputs.into());
    }
    Ok(response)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn mounted_data_requires_separate_roots_and_explicit_unique_grants() {
        let dir = std::env::temp_dir().join(format!("klinx-data-{}", Uuid::new_v4()));
        let assets = dir.join("assets");
        let home = dir.join("home");
        let data = dir.join("data");
        let settings = dir.join("config.json");
        for path in [&assets, &home, &data, &home.join("nested")] {
            fs::create_dir_all(path).unwrap();
        }
        let grant =
            json!({"id":"orders","root":data,"roles":["viewer"],"paths":["inputs/orders.csv"]});
        let config = |locations| {
            serde_json::from_value::<oidc::Config>(json!({
                "issuer":"https://identity.example", "client_id":"klinx",
                "port":4175,"path":"pipeline.yaml",
                "accounts":[{"subject":"alice","root":home,"data_locations":locations}]
            }))
        };
        let mut host = Host::new("http://127.0.0.1:5555".into());
        let homes = std::slice::from_ref(&home);
        for (name, value) in [
            ("root", json!(assets)),
            ("root", json!(dir)),
            ("root", json!(home.join("nested"))),
            ("root", json!("relative")),
            ("id", json!("bad/name")),
            ("roles", json!([])),
            ("roles", json!(["editor", "editor"])),
            ("paths", json!([])),
            ("paths", json!(["hidden/.secret"])),
            ("paths", json!(["x", "x"])),
            ("paths", json!(["../other"])),
            ("paths", json!(["/absolute"])),
        ] {
            let mut bad = grant.clone();
            bad[name] = value;
            if let Ok(config) = config(json!([bad])) {
                assert!(
                    host.provision_data(&config, homes, &assets, &settings)
                        .is_err()
                );
            }
        }
        let duplicates = config(json!([grant, grant])).unwrap();
        assert!(
            host.provision_data(&duplicates, homes, &assets, &settings)
                .is_err()
        );
        let valid = config(json!([grant])).unwrap();
        assert!(
            host.provision_data(&valid, homes, &assets, &data.join("settings"))
                .is_err()
        );
        assert_eq!(
            host.provision_data(&valid, homes, &assets, &settings)
                .unwrap(),
            [data]
        );
        let alice = Some(blake3::hash(b"https://identity.example\0alice"));
        assert_eq!(host.locations.names(alice, Role::Viewer), ["orders"]);
        assert!(host.locations.names(alice, Role::Editor).is_empty());
        assert!(host.locations.names(None, Role::Viewer).is_empty());
        fs::remove_dir_all(dir).unwrap();
    }
}
