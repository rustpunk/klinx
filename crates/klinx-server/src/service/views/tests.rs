use super::*;
use crate::storage::Storage;
use axum::{
    body::{Body, to_bytes},
    http::Request,
};
use klinx_api::WorkspaceId;
use std::os::unix::fs::PermissionsExt;
use tower::ServiceExt;

const ORIGIN: &str = "http://127.0.0.1:5555";

struct Folder(PathBuf);
impl Drop for Folder {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}
impl Folder {
    fn new() -> Self {
        let path = std::env::temp_dir().join(format!("klinx-views-{}", Uuid::new_v4()));
        fs::create_dir(&path).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o700)).unwrap();
        let folder = Self(path);
        fs::create_dir(folder.views()).unwrap();
        fs::set_permissions(folder.views(), fs::Permissions::from_mode(0o700)).unwrap();
        folder
    }
    fn views(&self) -> PathBuf {
        self.0.join("views")
    }
    fn store(&self) -> Store {
        Store::open(&self.views(), &[]).unwrap()
    }

    /// The server as it is after a start. Each person has a checkout of their
    /// own, with a pipeline of the same name.
    fn start(&self, views: Option<Store>) -> Router {
        let mut host = Host::new(ORIGIN.into());
        host.views = views;
        for (name, owner) in [
            ("ada", Some(blake3::hash(b"ada"))),
            ("ben", Some(blake3::hash(b"ben"))),
            ("local", None),
        ] {
            let root = self.0.join(name);
            fs::create_dir_all(&root).unwrap();
            for file in ["pipeline.yaml", "other.yaml"] {
                fs::write(root.join(file), "nodes: []").unwrap();
            }
            let workspace = WorkspaceId(Uuid::new_v4().to_string());
            let path = |name: &str| WorkspacePath::try_from(name).unwrap();
            host.register(
                name,
                Checkout {
                    owner,
                    remote: None,
                    git: None,
                    templates: Arc::default(),
                    creatable: Arc::default(),
                    pipelines: [path("pipeline.yaml"), path("other.yaml")].into(),
                    channels: None,
                    store: Storage::open(&root, workspace.clone()).unwrap(),
                    document: DocumentId {
                        workspace,
                        path: path("pipeline.yaml"),
                    },
                },
            );
        }
        host.router()
    }
}

async fn post(router: &Router, cookie: &str, path: &str, body: Value) -> (u16, String, Value) {
    let request = Request::post(format!("/api/v1/{path}"))
        .header("host", "127.0.0.1:5555")
        .header("origin", ORIGIN)
        .header("x-klinx", "1")
        .header("content-type", "application/json")
        .header("cookie", cookie)
        .body(Body::from(body.to_string()))
        .unwrap();
    let response = router.clone().oneshot(request).await.unwrap();
    let cookie = response
        .headers()
        .get("set-cookie")
        .map(|c| c.to_str().unwrap().split(';').next().unwrap().to_owned());
    let status = response.status().as_u16();
    let bytes = to_bytes(response.into_body(), 4 * 1024 * 1024)
        .await
        .unwrap();
    let value = serde_json::from_slice(&bytes).unwrap_or_default();
    (status, cookie.unwrap_or_default(), value)
}

struct Person<'a> {
    router: &'a Router,
    cookie: String,
}
impl<'a> Person<'a> {
    async fn enter(router: &'a Router, name: &str) -> Self {
        let (status, cookie, _) = post(router, "", "session", json!({ "token": name })).await;
        assert_eq!(status, 200);
        Self { router, cookie }
    }
    async fn ask(&self, path: &str, body: Value) -> (u16, Value) {
        let (status, _, value) = post(self.router, &self.cookie, path, body).await;
        (status, value)
    }
    async fn open(&self) -> Value {
        let (status, value) = self.ask("open", json!({})).await;
        assert_eq!(status, 200);
        value
    }
    async fn save(&self, view: Value) -> (u16, Value) {
        let document = self.open().await["document"]["id"].clone();
        self.ask("views/save", json!({ "document": document, "view": view }))
            .await
    }
}

fn names(reply: &Value) -> Vec<&str> {
    reply["views"]
        .as_array()
        .unwrap()
        .iter()
        .map(|view| view["name"].as_str().unwrap())
        .collect()
}

#[tokio::test]
async fn views_follow_a_person_to_another_session_and_past_a_restart() {
    let folder = Folder::new();
    let router = folder.start(Some(folder.store()));
    let computer = Person::enter(&router, "ada").await;
    assert_eq!(computer.open().await["views"], json!([]));
    let view = json!({ "name": "Totals", "pinned": ["line_total"], "hidden": [], "widths": { "a": 90.5 } });
    let (status, reply) = computer.save(view.clone()).await;
    assert_eq!((status, &reply["views"]), (200, &json!([view])));

    let phone = Person::enter(&router, "ada").await;
    assert_eq!(phone.open().await["views"], json!([view]));
    drop(router);
    let router = folder.start(Some(folder.store()));
    let later = Person::enter(&router, "ada").await;
    assert_eq!(later.open().await["views"], json!([view]));
}

#[tokio::test]
async fn nobody_sees_or_changes_the_views_of_someone_else() {
    let folder = Folder::new();
    let router = folder.start(Some(folder.store()));
    let (ada, ben) = (
        Person::enter(&router, "ada").await,
        Person::enter(&router, "ben").await,
    );
    ada.save(json!({ "name": "Totals", "of": "ada" })).await;
    let opened = ben.open().await;
    assert_eq!(opened["views"], json!([]));
    ben.save(json!({ "name": "Totals", "of": "ben" })).await;
    let mine = opened["document"]["id"].clone();
    let hers = ada.open().await["document"]["id"].clone();
    for (path, body) in [
        ("views", json!({ "document": hers })),
        (
            "views/save",
            json!({ "document": hers, "view": { "name": "Mine" } }),
        ),
        (
            "views/remove",
            json!({ "document": hers, "name": "Totals" }),
        ),
    ] {
        assert_eq!(ben.ask(path, body.clone()).await.0, 403, "{path}");
        assert_eq!(post(&router, "", path, body).await.0, 401, "{path}");
    }
    // A request cannot name another person either.
    let (status, _) = ben
        .ask("views", json!({ "document": mine, "owner": "ada" }))
        .await;
    assert_eq!(status, 422);
    let (_, reply) = ben
        .ask(
            "views/remove",
            json!({ "document": mine, "name": "totals" }),
        )
        .await;
    assert_eq!(reply["views"], json!([]));
    assert_eq!(
        ada.open().await["views"],
        json!([{ "name": "Totals", "of": "ada" }])
    );
}

#[tokio::test]
async fn each_pipeline_has_its_own_views_and_finds_them_again() {
    let folder = Folder::new();
    let router = folder.start(Some(folder.store()));
    let ada = Person::enter(&router, "ada").await;
    let first = ada.open().await;
    ada.save(json!({ "name": "Totals" })).await;
    let go = async |path: &str| {
        let from = ada.open().await["document"]["id"].clone();
        let (status, opened) = ada
            .ask("select", json!({ "document": from, "path": path }))
            .await;
        assert_eq!(status, 200);
        opened
    };
    go("other.yaml").await;
    assert_eq!(ada.open().await["views"], json!([]));
    go("pipeline.yaml").await;
    let again = ada.open().await;
    assert_eq!(names(&again), ["Totals"]);
    // The workspace has another id by now, but it is the same place.
    assert_ne!(again["document"]["id"], first["document"]["id"]);
    assert_eq!(again["place"], first["place"]);
}

#[tokio::test]
async fn one_name_is_one_view_and_their_number_and_size_are_limited() {
    let folder = Folder::new();
    let router = folder.start(Some(folder.store()));
    let ada = Person::enter(&router, "ada").await;
    for n in 0..MOST {
        assert_eq!(
            ada.save(json!({ "name": format!("View {n}") })).await.0,
            200
        );
    }
    assert_eq!(ada.save(json!({ "name": "One more" })).await.0, 400);
    let (status, reply) = ada.save(json!({ "name": "VIEW 3", "dense": true })).await;
    assert_eq!(status, 200);
    assert_eq!(names(&reply).len(), MOST);
    assert_eq!(names(&reply)[3], "VIEW 3");
    for wrong in [
        json!({}),
        json!({ "name": 3 }),
        json!({ "name": "" }),
        json!({ "name": " View 1" }),
        json!({ "name": "View\n1" }),
        json!({ "name": "x".repeat(LONGEST_NAME + 1) }),
        json!({ "name": "View 1", "hidden": ["x".repeat(LARGEST)] }),
    ] {
        assert_eq!(ada.save(wrong).await.0, 400);
    }
}

#[tokio::test]
async fn a_browser_keeps_them_where_the_server_does_not() {
    let folder = Folder::new();
    let without = folder.start(None);
    let with = folder.start(Some(folder.store()));
    let mut places = std::collections::HashSet::new();
    for (router, name) in [(&without, "ada"), (&without, "ben"), (&with, "local")] {
        let someone = Person::enter(router, name).await;
        let opened = someone.open().await;
        assert!(opened.get("views").is_none());
        assert!(places.insert(opened["place"].as_str().unwrap().to_owned()));
        assert_eq!(someone.save(json!({ "name": "Totals" })).await.0, 404);
    }
}

fn shelf(owner: &[u8], place: &str) -> Shelf {
    Shelf {
        owner: blake3::hash(owner),
        place: place.into(),
        path: WorkspacePath::try_from("pipeline.yaml").unwrap(),
    }
}
fn named(name: &str) -> Map<String, Value> {
    Map::from_iter([("name".to_owned(), json!(name))])
}

#[tokio::test]
async fn a_file_that_cannot_be_read_is_left_alone_and_the_pipeline_still_opens() {
    let folder = Folder::new();
    let file = folder.store().file(&shelf(b"ada", ""));
    let router = folder.start(Some(folder.store()));
    let ada = Person::enter(&router, "ada").await;
    for text in ["{", r#"{"version":2,"views":[]}"#] {
        fs::write(&file, text).unwrap();
        assert_eq!(ada.open().await["views"], Value::Null);
        assert_eq!(ada.save(json!({ "name": "Totals" })).await.0, 503);
        assert_eq!(fs::read_to_string(&file).unwrap(), text);
    }
}

#[test]
fn a_repository_has_views_apart_from_those_of_the_own_checkout() {
    let folder = Folder::new();
    let store = folder.store();
    let (own, linked) = (shelf(b"ada", ""), shelf(b"ada", "github:7"));
    store.save(&own, "Totals", named("Totals")).unwrap();
    assert_eq!(store.list(&linked).unwrap().len(), 0);
    store.remove(&linked, "Totals").unwrap();
    assert_eq!(store.list(&own).unwrap().len(), 1);
}

#[test]
fn views_saved_at_the_same_time_are_all_kept() {
    let folder = Folder::new();
    // Two of them, as while one release of the server follows another.
    let stores = [folder.store(), folder.store()];
    std::thread::scope(|scope| {
        for n in 0..MOST {
            let store = &stores[n % 2];
            scope.spawn(move || {
                let name = format!("View {n}");
                store.save(&shelf(b"ada", ""), &name, named(&name)).unwrap();
            });
        }
    });
    assert_eq!(stores[0].list(&shelf(b"ada", "")).unwrap().len(), MOST);
}

#[test]
fn one_person_cannot_fill_the_disk() {
    let folder = Folder::new();
    let store = folder.store();
    let mut view = named("Totals");
    view.insert("hidden".into(), json!(["x".repeat(LARGEST_FILE / 2)]));
    store
        .save(&shelf(b"ada", "github:1"), "Totals", view.clone())
        .unwrap();
    let more = store.save(&shelf(b"ada", "github:2"), "Totals", view);
    assert!(matches!(more, Err(Error::InvalidRequest)));
    assert_eq!(store.list(&shelf(b"ada", "github:1")).unwrap().len(), 1);
}

#[test]
fn the_folder_is_private_and_not_among_what_people_can_open() {
    let folder = Folder::new();
    let views = folder.views();
    let store = folder.store();
    store
        .save(&shelf(b"ada", ""), "Totals", named("Totals"))
        .unwrap();
    let files: Vec<_> = fs::read_dir(&views).unwrap().map(|f| f.unwrap()).collect();
    assert_eq!(files.len(), 1);
    assert_eq!(files[0].metadata().unwrap().mode() & 0o777, 0o600);
    let refused = |path: &Path, others: &[PathBuf]| Store::open(path, others).is_err();
    assert!(refused(&views, std::slice::from_ref(&folder.0)));
    assert!(refused(&views, std::slice::from_ref(&views)));
    assert!(refused(&views, &[views.join("checkout")]));
    assert!(refused(Path::new("views"), &[]));
    assert!(refused(&folder.0.join("missing"), &[]));
    assert!(!refused(&views, &[folder.0.join("checkout")]));
    fs::set_permissions(&views, fs::Permissions::from_mode(0o750)).unwrap();
    assert!(refused(&views, &[]));
}
