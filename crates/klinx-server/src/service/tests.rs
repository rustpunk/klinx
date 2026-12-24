use super::*;
use axum::{
    body::{Body, to_bytes},
    http::Request,
};
use klinx_api::{WorkspaceId, WorkspacePath};
use serde_json::Value;
use std::{fs, os::unix::fs::PermissionsExt, path::PathBuf};
use tower::ServiceExt;

struct TestHost {
    root: PathBuf,
    router: Router,
}
impl Drop for TestHost {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}
impl TestHost {
    fn start() -> Self {
        Self::with_history(false)
    }
    fn with_history(enabled: bool) -> Self {
        Self::configured(enabled, &[])
    }
    fn configured(enabled: bool, contracts: &[&str]) -> Self {
        Self::with_destinations(enabled, contracts, &["fresh.yaml"])
    }
    fn with_destinations(enabled: bool, contracts: &[&str], destinations: &[&str]) -> Self {
        let root = std::env::temp_dir().join(format!("klinx-test-{}", Uuid::new_v4()));
        fs::create_dir(&root).unwrap();
        let mut host = Host::new("http://127.0.0.1:5555".into());
        for name in ["first", "second"] {
            let dir = root.join(name);
            fs::create_dir(&dir).unwrap();
            fs::write(dir.join("pipeline.yaml"), name).unwrap();
            let workspace = WorkspaceId(name.into());
            let store = Storage::open(&dir, workspace.clone()).unwrap();
            let document = DocumentId {
                workspace,
                path: WorkspacePath::try_from("pipeline.yaml").unwrap(),
            };
            let git = if enabled && name == "first" {
                for args in [
                    &["init", "-q", "-b", "main"][..],
                    &["add", "pipeline.yaml"],
                    &["commit", "-qm", "private message"],
                ] {
                    assert!(
                        std::process::Command::new("git")
                            .current_dir(&dir)
                            .args([
                                "-c",
                                "user.name=Private Author",
                                "-c",
                                "user.email=private@example.invalid",
                                "-c",
                                "commit.gpgsign=false"
                            ])
                            .args(args)
                            .status()
                            .unwrap()
                            .success()
                    );
                }
                Some(Arc::new(
                    klinx_git::GitCliOps::private_checkout(&dir).unwrap(),
                ))
            } else {
                None
            };
            host.register(
                name,
                Checkout {
                    owner: None,
                    remote: None,
                    store,
                    document,
                    git,
                    templates: Arc::default(),
                    channels: None,
                    creatable: if name == "first" {
                        destinations
                            .iter()
                            .map(|name| WorkspacePath::try_from(*name).unwrap())
                            .collect::<Vec<_>>()
                            .into()
                    } else {
                        Arc::default()
                    },
                    pipelines: if name == "first" {
                        ["pipeline.yaml", "extra.yml"]
                            .into_iter()
                            .chain(contracts.iter().copied())
                            .map(|name| WorkspacePath::try_from(name).unwrap())
                            .collect::<Vec<_>>()
                            .into()
                    } else {
                        Arc::default()
                    },
                },
            );
        }
        Self {
            root,
            router: host.router(),
        }
    }
    async fn post(&self, url: &str, body: Value, cookie: &str, status: u16) -> (String, Value) {
        let request = Request::post(url)
            .header("host", "127.0.0.1:5555")
            .header("origin", "http://127.0.0.1:5555")
            .header("x-klinx", "1")
            .header("content-type", "application/json")
            .header("cookie", cookie)
            .body(Body::from(body.to_string()))
            .unwrap();
        let response = self.router.clone().oneshot(request).await.unwrap();
        assert_eq!(response.status(), status, "{url}");
        assert_eq!(response.headers()["cache-control"], "no-store");
        let cookie = response
            .headers()
            .get("set-cookie")
            .map(|h| h.to_str().unwrap().split(';').next().unwrap().to_owned())
            .unwrap_or_default();
        let value =
            serde_json::from_slice(&to_bytes(response.into_body(), 4096).await.unwrap()).unwrap();
        (cookie, value)
    }
}
#[tokio::test]
async fn only_v1_serves_workspace_json_and_unknown_versions_cannot_write() {
    let host = TestHost::start();
    let (cookie, _) = host
        .post("/api/v1/session", json!({"token":"first"}), "", 200)
        .await;
    let (_, open) = host.post("/api/v1/open", json!({}), &cookie, 200).await;
    let doc = &open["document"];
    let save = json!({"document":doc["id"],"expected":{"match":doc["hash"]},"text":"changed"});
    for prefix in ["/api", "/api/v2", "/api/v1/v1", ""] {
        for (path, body) in [("open", json!({})), ("save", save.clone())] {
            let req = Request::post(format!("{prefix}/{path}"))
                .header("host", "127.0.0.1:5555")
                .header("origin", "http://127.0.0.1:5555")
                .header("x-klinx", "1")
                .header("content-type", "application/json")
                .header("cookie", &cookie)
                .body(Body::from(body.to_string()))
                .unwrap();
            let response = host.router.clone().oneshot(req).await.unwrap();
            assert_eq!(response.status(), 404);
        }
    }
    assert_eq!(
        fs::read_to_string(host.root.join("first/pipeline.yaml")).unwrap(),
        "first"
    );
    host.post("/api/v1/save", save, &cookie, 200).await;
}

#[tokio::test]
async fn sessions_bind_checkout_before_save_or_compile_and_revoke_on_logout() {
    let host = TestHost::start();
    host.post("/api/v1/open", json!({}), "", 401).await;
    host.post("/api/v1/session", json!({"token":"bad"}), "", 401)
        .await;
    let (cookie, _) = host
        .post("/api/v1/session", json!({"token":"first"}), "", 200)
        .await;
    let (other, _) = host
        .post("/api/v1/session", json!({"token":"second"}), "", 200)
        .await;
    let (_, opened) = host.post("/api/v1/open", json!({}), &cookie, 200).await;
    let doc = &opened["document"];
    assert_eq!(doc["text"], "first");
    let write = json!({"document":doc["id"],"expected":{"match":doc["hash"]},"text":"updated"});
    let compile = json!({"identity":{"document":doc["id"],"target":"$document","draft_revision":"1","inputs_revision":compile::INPUTS,"channel":null},"text":"unsaved"});
    let raw = "/api/v1/compile?projection=raw";
    host.post(raw, compile.clone(), "", 401).await;
    host.post(raw, compile.clone(), &other, 403).await;
    host.post(
        "/api/v1/compile?projection=raw&projection=raw",
        compile.clone(),
        &cookie,
        400,
    )
    .await;
    host.post("/api/v1/compile", compile, &other, 403).await;
    host.post("/api/v1/save", write.clone(), &other, 403).await;
    host.post("/api/v1/save", write.clone(), &cookie, 200).await;
    host.post("/api/v1/save", write, &cookie, 409).await;
    assert_eq!(
        fs::read_to_string(host.root.join("first/pipeline.yaml")).unwrap(),
        "updated"
    );
    assert_eq!(
        fs::read_to_string(host.root.join("second/pipeline.yaml")).unwrap(),
        "second"
    );
    host.post("/api/v1/logout", json!({}), &cookie, 200).await;
    host.post("/api/v1/open", json!({}), &cookie, 401).await;
    host.post("/api/v1/open", json!({}), &other, 200).await;
}

#[tokio::test]
async fn session_creation_requires_same_origin_and_custom_header() {
    let host = TestHost::start();
    for (origin, authority, marker) in [
        ("http://example.org", "127.0.0.1:5555", "1"),
        ("http://127.0.0.1:5555", "example.org", "1"),
        ("http://127.0.0.1:5555", "127.0.0.1:5555", ""),
    ] {
        let req = Request::post("/api/v1/session")
            .header("host", authority)
            .header("origin", origin)
            .header("x-klinx", marker)
            .header("content-type", "application/json")
            .body(Body::from(r#"{"token":"first"}"#))
            .unwrap();
        let res = host.router.clone().oneshot(req).await.unwrap();
        assert_eq!(res.status(), 403);
        assert!(!res.headers().contains_key("set-cookie"));
    }
}

#[tokio::test]
async fn yaml_attribution_returns_only_assigned_history_and_rejects_stale_bytes() {
    let host = TestHost::with_history(true);
    let (cookie, _) = host
        .post("/api/v1/session", json!({"token":"first"}), "", 200)
        .await;
    let (_, opened) = host.post("/api/v1/open", json!({}), &cookie, 200).await;
    let id = &opened["document"]["id"];
    let hash = &opened["document"]["hash"];
    let (_, history) = host
        .post("/api/v1/git/history", json!({"document":id}), &cookie, 200)
        .await;
    let endpoint = "/api/v1/git/attribution";
    let request = json!({"document":id,"hash":hash,"git_ref":null});
    let (_, result) = host.post(endpoint, request.clone(), &cookie, 200).await;
    assert_eq!(history["details"][0]["subject"], Value::Null);
    assert_eq!(
        result,
        json!({"document":id,"hash":hash,"git_ref":null,"lines":[0],"revisions":history["revisions"],"details":history["details"]})
    );
    assert!(!result.to_string().to_lowercase().contains("private"));
    let mut other = request.clone();
    other["document"]["path"] = json!("extra.yml");
    host.post(endpoint, other, &cookie, 403).await;
    fs::write(host.root.join("first/pipeline.yaml"), "changed").unwrap();
    host.post(endpoint, request, &cookie, 409).await;
    let (_, updated) = host.post("/api/v1/open", json!({}), &cookie, 200).await;
    host.post(
        endpoint,
        json!({"document":id,"hash":updated["document"]["hash"]}),
        &cookie,
        503,
    )
    .await;
}

#[tokio::test]
async fn version_returns_only_text_listed_in_the_open_documents_history() {
    let host = TestHost::with_history(true);
    let (cookie, _) = host
        .post("/api/v1/session", json!({"token":"first"}), "", 200)
        .await;
    let (_, opened) = host.post("/api/v1/open", json!({}), &cookie, 200).await;
    let id = &opened["document"]["id"];
    let (_, history) = host
        .post("/api/v1/git/history", json!({"document":id}), &cookie, 200)
        .await;
    let endpoint = "/api/v1/git/version";
    let request = json!({"document":id,"revision":history["revisions"][0]});
    let (_, version) = host.post(endpoint, request.clone(), &cookie, 200).await;
    assert_eq!(version["revision"], history["revisions"][0]);
    assert_eq!(version["text"], opened["document"]["text"]);
    let mut other = request.clone();
    other["document"]["path"] = json!("extra.yml");
    host.post(endpoint, other, &cookie, 403).await;
    for revision in ["a".repeat(40), "HEAD".into()] {
        let request = json!({"document":id,"revision":revision});
        host.post(endpoint, request, &cookie, 409).await;
    }
}

#[tokio::test]
async fn history_requires_session_document_and_operator_grant() {
    let host = TestHost::start();
    let (cookie, _) = host
        .post("/api/v1/session", json!({"token":"first"}), "", 200)
        .await;
    let (_, opened) = host.post("/api/v1/open", json!({}), &cookie, 200).await;
    assert_eq!(opened["history"], false);
    let mut request = json!({"document":opened["document"]["id"]});
    for route in [
        "/api/v1/git/history",
        "/api/v1/git/attribution",
        "/api/v1/git/compare",
        "/api/v1/git/version",
    ] {
        if route.ends_with("attribution") {
            request["hash"] = opened["document"]["hash"].clone();
        } else {
            request.as_object_mut().unwrap().remove("hash");
        }
        if route.ends_with("compare") {
            request["base"] = json!("a".repeat(40));
            request["draft"] = json!("b".repeat(40));
        }
        if route.ends_with("version") {
            request = json!({"document":request["document"],"revision":"a".repeat(40)});
        }
        host.post(route, request.clone(), "", 401).await;
        host.post(route, request.clone(), &cookie, 403).await;
        let mut foreign = request.clone();
        foreign["document"]["workspace"] = json!("second");
        host.post(route, foreign, &cookie, 403).await;
    }
}

#[tokio::test]
async fn proxy_rejects_ambiguous_authority_and_ignores_forwarded_headers() {
    let origin = "https://editor.example:8443";
    let address = "editor.example:8443";
    let host = Host::new(origin.into());
    assert_eq!(host.cookie_flags(), "; Secure");
    let router = host.router();
    for (authority, browser, duplicate, status) in [
        (address, origin, None, 401),
        (address, "http://editor.example:8443", None, 403),
        ("127.0.0.1:5555", origin, None, 403),
        (address, origin, Some("host"), 403),
        (address, origin, Some("origin"), 403),
    ] {
        let mut req = Request::post("/api/v1/open")
            .header("host", authority)
            .header("origin", browser)
            .header("forwarded", "proto=https;host=editor.example:8443")
            .header("x-forwarded-host", address)
            .header("x-forwarded-proto", "https")
            .header("x-klinx", "1")
            .header("content-type", "application/json");
        if let Some(name) = duplicate {
            req = req.header(name, "other.example");
        }
        let response = router
            .clone()
            .oneshot(req.body(Body::from("{}")).unwrap())
            .await
            .unwrap();
        assert_eq!(response.status(), status);
    }
}

#[tokio::test]
async fn events_return_only_the_assigned_path_and_version() {
    let host = TestHost::start();
    let (cookie, _) = host
        .post("/api/v1/session", json!({"token":"first"}), "", 200)
        .await;
    let (_, opened) = host.post("/api/v1/open", json!({}), &cookie, 200).await;
    assert_eq!(opened["events"], true);
    let route = "/api/v1/events";
    let start = json!({"workspace":"first"});
    host.post(route, start.clone(), "", 401).await;
    host.post(route, json!({"workspace":"second"}), &cookie, 403)
        .await;
    host.post(
        route,
        json!({"workspace":"first","after":"invalid"}),
        &cookie,
        400,
    )
    .await;
    let (_, batch) = host.post(route, start, &cookie, 200).await;
    let hash = &opened["document"]["hash"];
    assert_eq!(
        batch,
        json!({"workspace":"first","cursor":hash,"changes":[]})
    );

    let file = host.root.join("first/pipeline.yaml");
    let previous = json!({"workspace":"first","after":hash});
    let waiting = host.post(route, previous.clone(), &cookie, 200);
    tokio::pin!(waiting);
    tokio::select! {
        biased;
        _ = &mut waiting => panic!("unchanged document returned immediately"),
        _ = tokio::time::sleep(Duration::from_millis(30)) => {}
    }
    fs::write(&file, "updated").unwrap();
    let (_, event) = waiting.await;
    let cursor = blake3::hash(b"updated").to_hex().to_string();
    assert_eq!(
        event,
        json!({"workspace":"first","cursor":cursor,
        "changes":[{"kind":"changed","path":"pipeline.yaml"}]})
    );
    // A second tab can ask from the same original version.
    assert_eq!(host.post(route, previous, &cookie, 200).await.1, event);

    fs::remove_file(&file).unwrap();
    let (_, missing) = host
        .post(
            route,
            json!({"workspace":"first","after":cursor}),
            &cookie,
            200,
        )
        .await;
    assert_eq!(
        missing,
        json!({"workspace":"first","cursor":"removed",
        "changes":[{"kind":"removed","path":"pipeline.yaml"}]})
    );
    let removed = json!({"workspace":"first","after":"removed"});
    std::os::unix::fs::symlink("../second/pipeline.yaml", &file).unwrap();
    host.post(route, removed.clone(), &cookie, 400).await;
    fs::remove_file(&file).unwrap();
    fs::write(&file, "updated").unwrap();
    assert_eq!(host.post(route, removed, &cookie, 200).await.1, event);
}

#[tokio::test]
async fn events_bound_each_session_and_stop_after_sign_out() {
    let host = TestHost::start();
    let (cookie, _) = host
        .post("/api/v1/session", json!({"token":"first"}), "", 200)
        .await;
    let after = blake3::hash(b"first").to_hex().to_string();
    let watch = || {
        host.post(
            "/api/v1/events",
            json!({"workspace":"first","after":after}),
            &cookie,
            401,
        )
    };
    let waiting = async { tokio::join!(watch(), watch(), watch(), watch()) };
    tokio::pin!(waiting);
    tokio::select! {
        biased;
        _ = &mut waiting => panic!("watch ended before logout"),
        _ = tokio::time::sleep(Duration::from_millis(30)) => {}
    }
    host.post("/api/v1/events", json!({"workspace":"first"}), &cookie, 503)
        .await;
    host.post("/api/v1/logout", json!({}), &cookie, 200).await;
    fs::write(host.root.join("first/pipeline.yaml"), "private").unwrap();
    waiting.await;
}

#[tokio::test]
async fn schema_previews_require_current_catalog_membership_and_bound_reads() {
    let files = ["a.schema.yaml", "b.SCHEMA.yml", "c.schema.yaml"];
    let host = TestHost::configured(false, &files);
    let root = host.root.join("first");
    fs::write(root.join(files[0]), "_schema: {name: orders}").unwrap();
    fs::write(root.join(files[1]), "x".repeat(128 * 1024 + 1)).unwrap();
    fs::write(root.join("private.schema.yaml"), "unassigned").unwrap();
    std::os::unix::fs::symlink(root.join("private.schema.yaml"), root.join(files[2])).unwrap();
    let doc = json!({"workspace":"first","path":"pipeline.yaml"});
    let body = json!({"document":doc, "paths":files});
    let url = "/api/v1/schemas";
    host.post(url, body.clone(), "", 401).await;
    let (cookie, _) = host
        .post("/api/v1/session", json!({"token":"first"}), "", 200)
        .await;
    let (_, result) = host.post(url, body.clone(), &cookie, 200).await;
    assert_eq!(result["document"], doc);
    assert_eq!(result["documents"].as_array().unwrap().len(), 1);
    assert_eq!(result["documents"][0]["text"], "_schema: {name: orders}");
    for (paths, status) in [
        (json!([files[0], "private.schema.yaml"]), 403),
        (json!(["pipeline.yaml"]), 400),
        (json!([files[0], files[0]]), 400),
        (json!([]), 400),
    ] {
        host.post(url, json!({"document":doc,"paths":paths}), &cookie, status)
            .await;
    }
    host.post("/api/v1/schema-uses", body.clone(), "", 401)
        .await;
    host.post(
        "/api/v1/schema-uses",
        json!({"document":doc, "paths":["private.schema.yaml"]}),
        &cookie,
        403,
    )
    .await;
    host.post(
        "/api/v1/schema-uses",
        json!({"document":doc, "paths":["pipeline.yaml"]}),
        &cookie,
        400,
    )
    .await;
    let mut wrong = body.clone();
    wrong["document"]["workspace"] = json!("second");
    host.post(url, wrong, &cookie, 403).await;
    host.post(
        "/api/v1/select",
        json!({"document":doc,"path":files[0]}),
        &cookie,
        200,
    )
    .await;
    host.post(url, body, &cookie, 403).await;
}

#[tokio::test]
async fn a_schema_draft_is_checked_only_for_files_of_this_workspace() {
    let file = "orders.schema.yaml";
    let host = TestHost::configured(false, &[file]);
    let root = host.root.join("first");
    let ids = "- { name: id, type: string }\n";
    fs::write(root.join(file), ids).unwrap();
    fs::write(root.join("private.schema.yaml"), ids).unwrap();
    let doc = json!({"workspace":"first","path":"pipeline.yaml"});
    let url = "/api/v1/schema-check";
    let draft = |path: &str, text: &str| json!({"document":doc,"path":path,"text":text});
    host.post(url, draft(file, ids), "", 401).await;
    let (cookie, _) = host
        .post("/api/v1/session", json!({"token":"first"}), "", 200)
        .await;
    for (path, text, status) in [
        ("private.schema.yaml", ids.to_owned(), 403),
        ("pipeline.yaml", ids.to_owned(), 400),
        (file, "x".repeat(128 * 1024 + 1), 400),
    ] {
        host.post(url, draft(path, &text), &cookie, status).await;
    }
    let mut wrong = draft(file, ids);
    wrong["document"]["workspace"] = json!("second");
    host.post(url, wrong, &cookie, 403).await;
}

#[tokio::test]
async fn a_schema_is_saved_with_its_pipelines_or_not_at_all() {
    let file = "orders.schema.yaml";
    let host = TestHost::configured(false, &[file, "locked.yaml"]);
    let root = host.root.join("first");
    let texts = || {
        ["pipeline.yaml", file, "locked.yaml", "private.yaml"]
            .map(|name| fs::read_to_string(root.join(name)).unwrap())
    };
    for name in [file, "locked.yaml", "private.yaml"] {
        fs::write(root.join(name), format!("# {name}\n")).unwrap();
    }
    let (cookie, _) = host
        .post("/api/v1/session", json!({"token":"first"}), "", 200)
        .await;
    let doc = json!({"workspace":"first","path":"pipeline.yaml"});
    let (_, opened) = host
        .post(
            "/api/v1/select",
            json!({"document":doc,"path":file}),
            &cookie,
            200,
        )
        .await;
    let doc = opened["document"]["id"].clone();
    let before = texts();
    let hash = |text: &str| json!(blake3::hash(text.as_bytes()).to_hex().to_string());
    let one = |path: &str, was: &str| json!({"path":path,"expected":hash(was),"text":"new\n"});
    let body = |pipelines: Value| json!({"document":doc,"expected":hash(&before[1]),"text":"list\n","pipelines":pipelines});
    let url = "/api/v1/schema-save";
    let first = one("pipeline.yaml", &before[0]);
    host.post(url, body(json!([first])), "", 401).await;
    // A file outside the catalog, a list, one given twice, and an old version.
    for (second, status) in [
        (one("private.yaml", &before[3]), 403),
        (one(file, &before[1]), 400),
        (first.clone(), 400),
        (one("locked.yaml", "older"), 409),
    ] {
        host.post(url, body(json!([first, second])), &cookie, status)
            .await;
        assert_eq!(texts(), before);
    }
    // One that cannot be written puts back those before it.
    let locked = root.join("locked.yaml");
    let with = |mode| fs::set_permissions(&locked, fs::Permissions::from_mode(mode)).unwrap();
    with(0o400);
    let both = body(json!([first, one("locked.yaml", &before[2])]));
    host.post(url, both.clone(), &cookie, 403).await;
    assert_eq!(texts(), before);
    with(0o600);
    let (_, saved) = host.post(url, both, &cookie, 200).await;
    assert_eq!(saved["hash"], hash("list\n"));
    assert_eq!(texts(), ["new\n", "list\n", "new\n", "# private.yaml\n"]);
}

#[tokio::test]
async fn saved_search_options_preserve_unicode_ranges_and_catalog_scope() {
    let host = TestHost::start();
    let (cookie, _) = host
        .post("/api/v1/session", json!({"token":"first"}), "", 200)
        .await;
    let root = host.root.join("first");
    fs::write(
        root.join("extra.yml"),
        "# 🧪 K k sk k_2 K\r\nCafé CAFÉ caféine\r\n[.] [.x]\r\nxa-a-a\r\nİ i\r\n",
    )
    .unwrap();
    fs::write(root.join("private.yml"), "k").unwrap();
    let mut search = json!({"workspace":"first","all_occurrences":true,"path_filter":"extra",
        "query":{"mode":"text","query":"k","regex":false,"case_sensitive":false,"whole_word":true}});
    let (_, data) = host
        .post("/api/v1/search", search.clone(), &cookie, 200)
        .await;
    let hits = data["hits"].as_array().unwrap();
    assert_eq!(hits.len(), 3);
    assert_eq!(hits[0]["start_byte"], 7);
    assert_eq!(hits[0]["end_byte"], 10);
    assert_eq!(hits[1]["start_byte"], 11);
    assert_eq!(hits[2]["start_byte"], 20);
    search["all_occurrences"] = json!(false);
    let (_, data) = host
        .post("/api/v1/search", search.clone(), &cookie, 200)
        .await;
    assert_eq!(data["hits"], json!([hits[0]]));
    search["all_occurrences"] = json!(true);
    search["query"]["query"] = json!("café");
    let (_, data) = host
        .post("/api/v1/search", search.clone(), &cookie, 200)
        .await;
    assert_eq!(data["hits"].as_array().unwrap().len(), 2);
    search["query"]["case_sensitive"] = json!(true);
    search["query"]["query"] = json!("CAFÉ");
    let (_, data) = host
        .post("/api/v1/search", search.clone(), &cookie, 200)
        .await;
    assert_eq!(data["hits"].as_array().unwrap().len(), 1);
    assert_eq!(data["hits"][0]["start_byte"], 6);
    search["query"]["query"] = json!("a-a");
    let (_, data) = host
        .post("/api/v1/search", search.clone(), &cookie, 200)
        .await;
    assert_eq!(data["hits"][0]["start_byte"], 3);
    search["query"]["case_sensitive"] = json!(false);
    search["query"]["query"] = json!("i");
    let (_, data) = host
        .post("/api/v1/search", search.clone(), &cookie, 200)
        .await;
    assert_eq!(data["hits"].as_array().unwrap().len(), 1);
    assert_eq!(data["hits"][0]["start_byte"], 3);
    search["query"]["whole_word"] = json!(false);
    search["query"]["query"] = json!("[.]");
    let (_, data) = host
        .post("/api/v1/search", search.clone(), &cookie, 200)
        .await;
    assert_eq!(data["hits"].as_array().unwrap().len(), 1);
    search["path_filter"] = json!("private");
    search["query"]["query"] = json!("K");
    let (_, data) = host.post("/api/v1/search", search, &cookie, 200).await;
    assert_eq!(data["hits"], json!([]));
}

#[tokio::test]
async fn pipeline_search_and_switch_are_scoped_to_the_grant_and_session() {
    let host = TestHost::start();
    let login = |name: &str| host.post("/api/v1/session", json!({"token":name}), "", 200);
    let (cookie, _) = login("first").await;
    let (other, _) = login("first").await;
    let (single, _) = login("second").await;
    host.post(
        "/api/v1/pipelines",
        json!({"workspace":"second"}),
        &single,
        403,
    )
    .await;
    let (_, open) = host.post("/api/v1/open", json!({}), &cookie, 200).await;
    let original = &open["document"]["id"];
    let select = json!({"document":original,"path":"extra.yml"});
    let extra = host.root.join("first/extra.yml");
    let hidden = host.root.join("first/private.yml");
    fs::write(&hidden, "private match").unwrap();
    std::os::unix::fs::symlink(&hidden, &extra).unwrap();
    let search = json!({"workspace":"first","query":{"mode":"text","query":"match","regex":false,"case_sensitive":true,"whole_word":false}});
    let (_, result) = host
        .post("/api/v1/search", search.clone(), &cookie, 200)
        .await;
    assert_eq!(result["hits"], json!([]));
    assert_eq!(result["truncated"], true);
    host.post("/api/v1/select", select.clone(), &cookie, 400)
        .await;
    fs::remove_file(&extra).unwrap();
    fs::write(&extra, "# test\r\né match match\r\n").unwrap();
    let (_, result) = host
        .post("/api/v1/search", search.clone(), &cookie, 200)
        .await;
    assert_eq!(
        result["hits"],
        json!([{"kind":"text","document":{"workspace":"first","path":"extra.yml"},"line":2,"content":"é match match","start_byte":3,"end_byte":8}])
    );
    let mut scoped = search.clone();
    scoped["all_occurrences"] = json!(true);
    scoped["path_filter"] = json!("EXTRA");
    let primary = host.root.join("first/pipeline.yaml");
    let initial = fs::read(&primary).unwrap();
    fs::write(&primary, "match ".repeat(101)).unwrap();
    let (_, result) = host
        .post("/api/v1/search", scoped.clone(), &cookie, 200)
        .await;
    assert_eq!(result["truncated"], false);
    assert_eq!(result["hits"].as_array().unwrap().len(), 2);
    assert_eq!(result["hits"][1]["start_byte"], 9);
    assert_eq!(result["hits"][1]["end_byte"], 14);
    scoped["path_filter"] = json!("private");
    let (_, result) = host
        .post("/api/v1/search", scoped.clone(), &cookie, 200)
        .await;
    assert_eq!(result["hits"], json!([]));
    fs::write(primary, initial).unwrap();
    host.post("/api/v1/search", search.clone(), &single, 403)
        .await;
    let (_, next) = host
        .post("/api/v1/select", select.clone(), &cookie, 200)
        .await;
    assert_eq!(next["document"]["text"], "# test\r\né match match\r\n");
    host.post("/api/v1/search", search, &cookie, 403).await;
    host.post("/api/v1/select", select, &cookie, 403).await;
    let (_, unchanged) = host.post("/api/v1/open", json!({}), &other, 200).await;
    assert_eq!(unchanged, open);
    let (_, back) = host
        .post(
            "/api/v1/select",
            json!({"document":next["document"]["id"],"path":"pipeline.yaml"}),
            &cookie,
            200,
        )
        .await;
    assert_ne!(back["document"]["id"], *original);
    host.post(
        "/api/v1/save",
        json!({"document":original,"expected":{"match":open["document"]["hash"]},"text":"stale"}),
        &cookie,
        403,
    )
    .await;
}

#[test]
fn validate_extra_pipeline_assignments() {
    for paths in [
        json!([".git/private.yaml"]),
        json!(["../file.yml"]),
        json!(["pipeline.yaml"]),
        json!(["duplicate.yml", "duplicate.yml"]),
        json!(["secret.txt"]),
        json!(["bad\n.yml"]),
        json!(vec!["path.yml"; 32]),
    ] {
        let config = serde_json::from_value::<oidc::Config>(json!({
            "issuer":"https://identity.example","client_id":"klinx","port":4175,"path":"pipeline.yaml",
            "accounts":[{"subject":"alice","root":"one","pipelines":paths}]
        }));
        assert!(!config.is_ok_and(|c| c.validate().is_ok()));
    }
}

#[tokio::test]
async fn recover_only_the_current_sessions_last_committed_selection() {
    let host = TestHost::start();
    let login = || host.post("/api/v1/session", json!({"token":"first"}), "", 200);
    let (cookie, _) = login().await;
    let (other, _) = login().await;
    let (_, opened) = host.post("/api/v1/open", json!({}), &cookie, 200).await;
    let file = host.root.join("first/extra.yml");
    fs::write(&file, "# initial").unwrap();
    let mut select = json!({"document":opened["document"]["id"],"path":"extra.yml","request_id":Uuid::new_v4().to_string()});
    let mut recover = select.clone();
    recover["recover"] = json!(true);
    host.post("/api/v1/select", recover.clone(), &cookie, 403)
        .await;
    let (_, committed) = host
        .post("/api/v1/select", select.clone(), &cookie, 200)
        .await;
    host.post("/api/v1/select", select.clone(), &cookie, 409)
        .await;
    host.post("/api/v1/select", recover.clone(), &other, 403)
        .await;
    for (key, value) in [
        ("request_id", json!(Uuid::new_v4().to_string())),
        ("request_id", Value::Null),
        ("path", json!("pipeline.yaml")),
        ("document", committed["document"]["id"].clone()),
        ("git_ref", json!({"branch":"main","head":"a".repeat(40)})),
    ] {
        let mut wrong = recover.clone();
        wrong[key] = value;
        host.post("/api/v1/select", wrong.clone(), &cookie, 403)
            .await;
        if wrong["document"] == select["document"] {
            wrong["recover"] = json!(false);
            host.post("/api/v1/select", wrong, &cookie, 403).await;
        }
    }
    fs::write(&file, "# edited on disk").unwrap();
    let (_, recovered) = host
        .post("/api/v1/select", recover.clone(), &cookie, 200)
        .await;
    assert_eq!(recovered["document"]["id"], committed["document"]["id"]);
    assert_eq!(recovered["document"]["text"], "# edited on disk");
    let (_, current) = host.post("/api/v1/open", json!({}), &cookie, 200).await;
    assert_eq!(current, recovered);
    select["document"] = current["document"]["id"].clone();
    select["path"] = json!("pipeline.yaml");
    select["request_id"] = json!("invalid");
    host.post("/api/v1/select", select.clone(), &cookie, 400)
        .await;
    select["request_id"] = json!(Uuid::new_v4().to_string());
    let (_, back) = host.post("/api/v1/select", select, &cookie, 200).await;
    let (_, same_path) = host
        .post(
            "/api/v1/select",
            json!({"document":back["document"]["id"],"path":"extra.yml"}),
            &cookie,
            200,
        )
        .await;
    assert_ne!(same_path["document"]["id"], committed["document"]["id"]);
    host.post("/api/v1/select", recover, &cookie, 403).await;
}

#[tokio::test]
async fn schema_starters_separate_new_and_copy_destinations() {
    let a = "orders.schema.yaml";
    let b = "copy.SCHEMA.yml";
    let host = TestHost::with_destinations(false, &[], &[a, b, "moved.schema.yaml", "fresh.yaml"]);
    let (cookie, _) = host
        .post("/api/v1/session", json!({"token":"first"}), "", 200)
        .await;
    let doc = json!({"workspace":"first","path":"pipeline.yaml"});
    let (_, catalog) = host
        .post(
            "/api/v1/pipelines",
            json!({"workspace":"first"}),
            &cookie,
            200,
        )
        .await;
    assert_eq!(catalog["creatable"], json!(["fresh.yaml"]));
    let offer = &catalog["schema_starter"];
    assert_eq!(offer["paths"], json!([a, b, "moved.schema.yaml"]));
    assert_eq!(offer["text"], klinx_core::templates::SCHEMA_STARTER);
    let template = &offer["id"];
    let create = "/api/v1/create";
    let save = "/api/v1/save-as";
    for (path, id) in [
        (a, json!("csv_join")),
        (a, json!("workspace_stale")),
        (b, json!("schema_stale")),
        ("fresh.yaml", template.clone()),
    ] {
        host.post(
            create,
            json!({"document":doc,"path":path,"template":id}),
            &cookie,
            400,
        )
        .await;
    }
    host.post(
        save,
        json!({"document":doc,"path":b,"text":"pipeline:"}),
        &cookie,
        400,
    )
    .await;
    assert!(klinx_core::snapshot::schema_file(offer["text"].as_str().unwrap()).is_ok());
    let body = json!({"document":doc,"path":a,"template":template});
    host.post(create, body.clone(), "", 401).await;
    host.post(create, body.clone(), &cookie, 200).await;
    host.post(create, body.clone(), &cookie, 409).await;
    let root = host.root.join("first");
    // The fields of the open pipeline can get a file of their own.
    let list = "# kept\n- { name: id, type: int }\n";
    let moved = json!({"document":doc,"path":"moved.schema.yaml","text":list});
    host.post(save, moved, &cookie, 200).await;
    assert_eq!(
        fs::read_to_string(root.join("moved.schema.yaml")).unwrap(),
        list
    );
    assert_eq!(fs::read_to_string(root.join(a)).unwrap(), offer["text"]);
    let (_, opened) = host
        .post(
            "/api/v1/select",
            json!({"document":doc,"path":a}),
            &cookie,
            200,
        )
        .await;
    let current = &opened["document"]["id"];
    let text = "# draft 🧪\r\n- {";
    host.post(
        save,
        json!({"document":current,"path":"fresh.yaml","text":text}),
        &cookie,
        400,
    )
    .await;
    host.post(
        save,
        json!({"document":current,"path":b,"text":text}),
        &cookie,
        200,
    )
    .await;
    assert_eq!(fs::read_to_string(root.join(b)).unwrap(), text);
    assert!(!root.join("fresh.yaml").exists());
    host.post(create, body, &cookie, 403).await;
}

#[tokio::test]
async fn save_as_keeps_the_original_selection_and_only_creates_one_exact_copy() {
    let host = TestHost::start();
    let login = |name: &str| host.post("/api/v1/session", json!({"token":name}), "", 200);
    let (cookie, _) = login("first").await;
    let (other, _) = login("second").await;
    let (_, open) = host.post("/api/v1/open", json!({}), &cookie, 200).await;
    let id = &open["document"]["id"];
    let endpoint = "/api/v1/save-as";
    let draft = "# café 🧪\r\n_template: keep\r\nnodes: [";
    let save = json!({"document":id,"path":"fresh.yaml","text":draft});
    host.post(endpoint, save.clone(), "", 401).await;
    host.post(endpoint, save.clone(), &other, 403).await;
    for path in ["pipeline.yaml", "extra.yml", "other.yml"] {
        let mut wrong = save.clone();
        wrong["path"] = json!(path);
        host.post(endpoint, wrong, &cookie, 403).await;
    }
    let mut oversized = save.clone();
    oversized["text"] = json!("é".repeat(524_289));
    host.post(endpoint, oversized, &cookie, 400).await;
    let file = host.root.join("first/fresh.yaml");
    assert!(!file.exists());
    let (_, receipt) = host.post(endpoint, save.clone(), &cookie, 200).await;
    assert_eq!(receipt["document"]["path"], "fresh.yaml");
    assert_eq!(fs::read(&file).unwrap(), draft.as_bytes());
    assert_eq!(
        host.post("/api/v1/open", json!({}), &cookie, 200).await.1,
        open
    );
    fs::write(&file, "another writer").unwrap();
    host.post(endpoint, save.clone(), &cookie, 409).await;
    assert_eq!(fs::read_to_string(&file).unwrap(), "another writer");
    host.post(
        "/api/v1/select",
        json!({"document":id,"path":"fresh.yaml"}),
        &cookie,
        200,
    )
    .await;
    host.post(endpoint, save, &cookie, 403).await;
}

#[tokio::test]
async fn assigned_starters_create_once_without_switching_or_overwriting() {
    let host = TestHost::start();
    let login = |name: &str| host.post("/api/v1/session", json!({"token":name}), "", 200);
    let (cookie, _) = login("first").await;
    let (other, _) = login("second").await;
    let (_, open) = host.post("/api/v1/open", json!({}), &cookie, 200).await;
    let id = &open["document"]["id"];
    let catalog = json!({"workspace":"first"});
    let (_, list) = host
        .post("/api/v1/pipelines", catalog.clone(), &cookie, 200)
        .await;
    assert_eq!(list["creatable"], json!(["fresh.yaml"]));
    assert_eq!(list["templates"].as_array().unwrap().len(), 6);
    assert!(
        !list["paths"]
            .as_array()
            .unwrap()
            .contains(&json!("fresh.yaml"))
    );
    let create = json!({"document":id,"path":"fresh.yaml","template":"csv_transform"});
    host.post("/api/v1/create", create.clone(), &other, 403)
        .await;
    for (key, value, status) in [
        ("template", "unknown", 400),
        ("path", "unassigned.yaml", 403),
        ("path", "pipeline.yaml", 403),
    ] {
        let mut wrong = create.clone();
        wrong[key] = json!(value);
        host.post("/api/v1/create", wrong, &cookie, status).await;
    }
    let (_, receipt) = host
        .post("/api/v1/create", create.clone(), &cookie, 200)
        .await;
    assert_eq!(receipt["document"]["path"], "fresh.yaml");
    let file = host.root.join("first/fresh.yaml");
    let body = fs::read_to_string(&file).unwrap();
    assert!(body.starts_with("pipeline:"));
    assert!(!body.contains("_template:"));
    assert_eq!(
        host.post("/api/v1/open", json!({}), &cookie, 200).await.1,
        open
    );
    let (_, list) = host.post("/api/v1/pipelines", catalog, &cookie, 200).await;
    assert!(list["creatable"].is_null());
    assert!(
        list["paths"]
            .as_array()
            .unwrap()
            .contains(&json!("fresh.yaml"))
    );
    fs::write(&file, "other edit").unwrap();
    host.post("/api/v1/create", create.clone(), &cookie, 409)
        .await;
    assert_eq!(fs::read_to_string(&file).unwrap(), "other edit");
    host.post(
        "/api/v1/select",
        json!({"document":id,"path":"fresh.yaml"}),
        &cookie,
        200,
    )
    .await;
    host.post("/api/v1/create", create, &cookie, 403).await;
}

#[tokio::test]
async fn mounted_data_requires_a_session_and_current_document_even_for_listing() {
    let host = TestHost::start();
    let (cookie, _) = host
        .post("/api/v1/session", json!({"token":"first"}), "", 200)
        .await;
    let (_, open) = host.post("/api/v1/open", json!({}), &cookie, 200).await;
    assert!(open.get("data_locations").is_none());
    let mut body = json!({"document":open["document"]["id"],"location":"orders"});
    host.post("/api/v1/data/list", body.clone(), "", 401).await;
    host.post("/api/v1/data/list", body.clone(), &cookie, 403)
        .await;
    body["document"]["workspace"] = json!("second");
    host.post("/api/v1/data/list", body.clone(), &cookie, 403)
        .await;
    body["path"] = json!("orders.csv");
    host.post("/api/v1/data/read", body, &cookie, 403).await;
}

#[tokio::test]
async fn composition_drafts_require_current_selection_catalog_and_saved_versions() {
    let host = TestHost::start();
    let (cookie, _) = host
        .post("/api/v1/session", json!({"token":"first"}), "", 200)
        .await;
    let (_, open) = host.post("/api/v1/open", json!({}), &cookie, 200).await;
    let root = json!({"document": open["document"]["id"],"draft_revision":"1","text":"draft","saved_hash":open["document"]["hash"]});
    let mut child = root.clone();
    child["document"]["path"] = json!("unlisted.comp.yaml");
    let url = "/api/v1/composition";
    let request = |item: &Value| json!({"root":root,"contracts":[item]});
    host.post(url, request(&child), "", 401).await;
    host.post(url, request(&child), &cookie, 403).await;
    child["document"]["path"] = json!("extra.yml");
    fs::write(host.root.join("first/extra.yml"), "changed").unwrap();
    host.post(url, request(&child), &cookie, 409).await;
    child["document"]["workspace"] = json!("second");
    host.post(url, request(&child), &cookie, 403).await;
    host.post(url, json!({"root":child,"contracts":[root]}), &cookie, 403)
        .await;
    host.post(url, json!({"root":root,"contracts":[root]}), &cookie, 400)
        .await;
}

#[tokio::test]
async fn composition_versions_require_the_current_caller_and_distinct_granted_sources() {
    let host = TestHost::start();
    let (cookie, _) = host
        .post("/api/v1/session", json!({"token":"first"}), "", 200)
        .await;
    let (_, open) = host.post("/api/v1/open", json!({}), &cookie, 200).await;
    let root = json!({"document":open["document"]["id"],"saved_hash":open["document"]["hash"]});
    let mut leaf = root.clone();
    leaf["document"]["path"] = json!("extra.yml");
    let path = host.root.join("first/extra.yml");
    fs::write(&path, "first").unwrap();
    let url = "/api/v1/composition/current";
    let body = json!({"sources":[root,leaf]});
    host.post(url, body.clone(), "", 401).await;
    let (_, result) = host.post(url, body.clone(), &cookie, 200).await;
    assert_eq!(result, json!({"changed":null}));
    host.post(url, json!({"sources":[leaf,root]}), &cookie, 403)
        .await;
    host.post(url, json!({"sources":[root,root]}), &cookie, 400)
        .await;
    host.post(url, json!({"sources":[root]}), &cookie, 400)
        .await;
    host.post(url, json!({"sources":vec![root.clone();10]}), &cookie, 400)
        .await;
    host.post(
        url,
        json!({"sources":[root,leaf],"git_ref":{"branch":"main","head":"other"}}),
        &cookie,
        409,
    )
    .await;
    leaf["document"]["workspace"] = json!("second");
    host.post(url, json!({"sources":[root,leaf]}), &cookie, 403)
        .await;
    leaf["document"] = json!({"workspace":"first","path":"private.yml"});
    host.post(url, json!({"sources":[root,leaf]}), &cookie, 403)
        .await;
    fs::write(&path, "different").unwrap();
    let (_, changed) = host.post(url, body.clone(), &cookie, 200).await;
    assert_eq!(changed, json!({"changed":1}));
    fs::remove_file(&path).unwrap();
    host.post(url, body, &cookie, 404).await;
}

#[tokio::test]
async fn saved_contracts_preserve_selection_and_read_only_authorized_snapshots() {
    let a = "lib/a.comp.yaml";
    let b = "lib/b.comp.yaml";
    let host = TestHost::configured(false, &[a, b]);
    let root = host.root.join("first");
    fs::create_dir(root.join("lib")).unwrap();
    fs::write(root.join(a), "first\r\n").unwrap();
    fs::write(root.join(b), "second").unwrap();
    let (cookie, _) = host
        .post("/api/v1/session", json!({"token":"first"}), "", 200)
        .await;
    let (_, open) = host.post("/api/v1/open", json!({}), &cookie, 200).await;
    let id = &open["document"]["id"];
    let url = "/api/v1/composition/saved";
    let read = |paths: &[&str]| json!({"document":id,"paths":paths});
    host.post(url, read(&[a]), "", 401).await;
    let (_, docs) = host.post(url, read(&[b, a]), &cookie, 200).await;
    assert_eq!(docs[0]["id"]["workspace"], id["workspace"]);
    assert_eq!(docs[0]["id"]["path"], b);
    assert_eq!(docs[1]["text"], "first\r\n");
    assert_eq!(
        docs[1]["hash"],
        blake3::hash(b"first\r\n").to_hex().as_str()
    );
    for paths in [vec![], vec![a, a], vec!["extra.yml"], vec![a; 9]] {
        host.post(url, read(&paths), &cookie, 400).await;
    }
    let mut wrong = read(&[a]);
    wrong["document"]["workspace"] = json!("second");
    host.post(url, wrong, &cookie, 403).await;
    let mut moved = read(&[b]);
    moved["git_ref"] = json!({"branch":"main","head":"other"});
    host.post(url, moved, &cookie, 409).await;
    host.post(url, read(&[a, "private.comp.yaml"]), &cookie, 403)
        .await;
    fs::write(root.join(b), vec![b'x'; 1024 * 1024]).unwrap();
    host.post(url, read(&[a, b]), &cookie, 400).await;
    fs::remove_file(root.join(b)).unwrap();
    std::os::unix::fs::symlink("a.comp.yaml", root.join(b)).unwrap();
    host.post(url, read(&[a, b]), &cookie, 400).await;
    let (_, after) = host.post("/api/v1/open", json!({}), &cookie, 200).await;
    assert_eq!(open["document"], after["document"]);
}

#[tokio::test]
async fn composition_history_requires_each_grant_and_selected_definition_revision() {
    let path = "leaf.comp.yaml";
    let endpoint = "/api/v1/git/composition";
    for enabled in [false, true] {
        let host = TestHost::configured(enabled, &[path]);
        let (cookie, _) = host
            .post("/api/v1/session", json!({"token":"first"}), "", 200)
            .await;
        let (_, opened) = host.post("/api/v1/open", json!({}), &cookie, 200).await;
        let request = json!({"document":opened["document"]["id"],"contracts":[path],"target":path});
        host.post(endpoint, request.clone(), "", 401).await;
        if !enabled {
            host.post(endpoint, request, &cookie, 403).await;
            continue;
        }
        let mut other = request.clone();
        other["contracts"] = json!([path, "private.comp.yaml"]);
        host.post(endpoint, other, &cookie, 403).await;
        let mut stale = request.clone();
        stale["git_ref"] = json!({"branch":"main","head":"a".repeat(40)});
        host.post(endpoint, stale, &cookie, 409).await;
        let mut duplicate = request.clone();
        duplicate["contracts"] = json!([path, path]);
        host.post(endpoint, duplicate, &cookie, 400).await;
        let mut wrong = request.clone();
        wrong["target"] = json!("other.comp.yaml");
        host.post(endpoint, wrong, &cookie, 400).await;
        let mut foreign = request.clone();
        foreign["document"]["workspace"] = json!("second");
        host.post(endpoint, foreign, &cookie, 403).await;
        let (_, list) = host.post(endpoint, request.clone(), &cookie, 200).await;
        assert_eq!(list, json!({"revisions":[],"details":[]}));
        let mut unknown = request;
        unknown["pair"] = json!(["a".repeat(40), "b".repeat(40)]);
        host.post(endpoint, unknown, &cookie, 409).await;
    }
}

#[tokio::test]
async fn composition_history_accepts_files_created_at_assigned_destinations() {
    let path = "leaf.comp.yaml";
    let host = TestHost::with_destinations(true, &[], &[path]);
    let (cookie, _) = host
        .post("/api/v1/session", json!({"token":"first"}), "", 200)
        .await;
    let (_, opened) = host.post("/api/v1/open", json!({}), &cookie, 200).await;
    let request =
        |path: &str| json!({"document":opened["document"]["id"],"contracts":[path],"target":path});
    let endpoint = "/api/v1/git/composition";
    host.post(endpoint, request("private.comp.yaml"), &cookie, 403)
        .await;
    let (_, list) = host.post(endpoint, request(path), &cookie, 200).await;
    assert_eq!(list, json!({"revisions":[],"details":[]}));
}

#[tokio::test]
async fn events_stream_checks_access_and_releases_slots_on_drop() {
    use futures_core::Stream;
    use std::{future::poll_fn, pin::Pin};

    let host = TestHost::start();
    let (cookie, _) = host
        .post("/api/v1/session", json!({"token":"first"}), "", 200)
        .await;
    let hash = blake3::hash(b"first").to_hex().to_string();
    let subscribe = |session: &str, workspace: &str| {
        let request = Request::post("/api/v1/events")
            .header("host", "127.0.0.1:5555")
            .header("origin", "http://127.0.0.1:5555")
            .header("x-klinx", "1")
            .header("content-type", "application/json")
            .header("accept", "text/event-stream")
            .header("cookie", session)
            .body(Body::from(
                json!({"workspace":workspace,"after":hash}).to_string(),
            ))
            .unwrap();
        host.router.clone().oneshot(request)
    };
    assert_eq!(subscribe("", "first").await.unwrap().status(), 401);
    assert_eq!(subscribe(&cookie, "second").await.unwrap().status(), 403);
    let mut held = Vec::new();
    for _ in 0..4 {
        let response = tokio::time::timeout(Duration::from_secs(3), subscribe(&cookie, "first"))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(response.headers()["content-type"], "text/event-stream");
        assert_eq!(response.headers()["cache-control"], "no-store");
        held.push(response);
    }
    assert_eq!(subscribe(&cookie, "first").await.unwrap().status(), 503);
    drop(held);
    let response = subscribe(&cookie, "first").await.unwrap();
    let mut stream = response.into_body().into_data_stream();
    let first = poll_fn(|cx| Pin::new(&mut stream).poll_next(cx))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        std::str::from_utf8(&first).unwrap(),
        format!(
            "data: {}\n\n",
            json!({"workspace":"first","cursor":hash,"changes":[]})
        )
    );
    fs::remove_file(host.root.join("first/pipeline.yaml")).unwrap();
    let next = poll_fn(|cx| Pin::new(&mut stream).poll_next(cx))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        std::str::from_utf8(&next).unwrap(),
        format!(
            "data: {}\n\n",
            json!({"workspace":"first","cursor":"removed","changes":[{"kind":"removed","path":"pipeline.yaml"}]})
        )
    );
    assert!(
        poll_fn(|cx| Pin::new(&mut stream).poll_next(cx))
            .await
            .is_none()
    );
    let response = subscribe(&cookie, "first").await.unwrap();
    host.post("/api/v1/logout", json!({}), &cookie, 200).await;
    fs::write(host.root.join("first/pipeline.yaml"), "private").unwrap();
    let bytes = to_bytes(response.into_body(), 256).await.unwrap();
    assert_eq!(&bytes[..], b"data: {\"status\":401}\n\n");
}

#[tokio::test]
async fn job_streams_scope_progress_and_terminal_results_to_the_session() {
    let host = TestHost::start();
    let (cookie, _) = host
        .post("/api/v1/session", json!({"token":"first"}), "", 200)
        .await;
    let (_, opened) = host.post("/api/v1/open", json!({}), &cookie, 200).await;
    let subscribe = |endpoint: &str, body: Value, session: &str| {
        let request = Request::post(endpoint)
            .header("host", "127.0.0.1:5555")
            .header("origin", "http://127.0.0.1:5555")
            .header("x-klinx", "1")
            .header("content-type", "application/json")
            .header("accept", "text/event-stream")
            .header("cookie", session)
            .body(Body::from(body.to_string()))
            .unwrap();
        host.router.clone().oneshot(request)
    };
    let mut search = json!({"workspace":"second","query":{"mode":"text","query":"first","regex":false,"case_sensitive":true,"whole_word":false}});
    let route = "/api/v1/search";
    assert_eq!(
        subscribe(route, search.clone(), "").await.unwrap().status(),
        401
    );
    assert_eq!(
        subscribe(route, search.clone(), &cookie)
            .await
            .unwrap()
            .status(),
        403
    );
    search["workspace"] = json!("first");
    let response = subscribe(route, search.clone(), &cookie).await.unwrap();
    assert_eq!(response.headers()["content-type"], "text/event-stream");
    assert_eq!(response.headers()["cache-control"], "no-store");
    let bytes = to_bytes(response.into_body(), 8192).await.unwrap();
    let frames = std::str::from_utf8(&bytes)
        .unwrap()
        .trim_end()
        .split("\n\n")
        .map(|line| serde_json::from_str::<Value>(line.strip_prefix("data: ").unwrap()).unwrap())
        .collect::<Vec<_>>();
    assert_eq!(frames[0], json!({"operation":"search","elapsed":0}));
    let (_, expected) = host.post(route, search.clone(), &cookie, 200).await;
    assert_eq!(frames.last().unwrap()["result"], expected);
    let compile = json!({"identity":{"document":opened["document"]["id"],"target":"$document","draft_revision":"1","inputs_revision":compile::INPUTS,"channel":null},"text":"unsaved"});
    let (other, _) = host
        .post("/api/v1/session", json!({"token":"second"}), "", 200)
        .await;
    assert_eq!(
        subscribe("/api/v1/compile", compile.clone(), &other)
            .await
            .unwrap()
            .status(),
        403
    );
    let pending = subscribe("/api/v1/compile", compile, &cookie)
        .await
        .unwrap();
    assert_eq!(pending.headers()["content-type"], "text/event-stream");
    let waiting = subscribe(route, search, &cookie).await.unwrap();
    host.post("/api/v1/logout", json!({}), &cookie, 200).await;
    for response in [pending, waiting] {
        let body = to_bytes(response.into_body(), 512).await.unwrap();
        assert_eq!(&body[..], b"data: {\"status\":401}\n\n");
    }
}
