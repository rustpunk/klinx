#![cfg(target_os = "linux")]

use serde_json::Value;
use std::fs;
use std::path::PathBuf;
use std::process::{Command, Output};

const YAML: &str = include_str!("../../../examples/pipelines/customer_etl.yaml");
const FILE: &str = "pipelines/order [1].yaml";

struct Checkout(PathBuf);

impl Drop for Checkout {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

impl Checkout {
    fn command(&self, name: &str) -> Command {
        let mut cmd = Command::new(name);
        cmd.current_dir(&self.0)
            .env_clear()
            .env("PATH", "/usr/bin:/bin")
            .env("HOME", &self.0)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", "/dev/null");
        cmd
    }

    fn new() -> Self {
        let path = std::env::temp_dir().join(uuid::Uuid::new_v4().to_string());
        fs::create_dir(&path).unwrap();
        let checkout = Self(path);
        fs::create_dir(checkout.0.join("pipelines")).unwrap();
        checkout.git(&["init", "-q", "-b", "main"]);
        checkout
    }

    fn git(&self, args: &[&str]) -> String {
        let output = self.command("git").args(args).output().unwrap();
        assert!(output.status.success(), "{output:?}");
        String::from_utf8(output.stdout).unwrap().trim().to_owned()
    }

    fn commit(&self, text: &str) -> String {
        fs::write(self.0.join(FILE), text).unwrap();
        self.git(&["--literal-pathspecs", "add", "--", FILE]);
        self.git(&[
            "-c",
            "user.name=Test",
            "-c",
            "user.email=test@example.invalid",
            "commit",
            "-qm",
            "Private commit subject",
        ]);
        self.git(&["rev-parse", "HEAD"])
    }

    fn export(&self, path: &str, revisions: &[&str]) -> Output {
        self.command(env!("CARGO_BIN_EXE_klinx-server"))
            .args(["compare-json", ".", path])
            .args(revisions)
            .output()
            .unwrap()
    }

    fn reject(&self, path: &str, revisions: &[&str]) {
        let output = self.export(path, revisions);
        assert!(!output.status.success());
        assert!(output.stdout.is_empty(), "partial comparison was emitted");
    }
}

#[test]
fn exact_revisions_keep_their_own_diagnostics_and_never_touch_the_checkout() {
    let repo = Checkout::new();
    let base = repo.commit(YAML);
    let invalid = repo.commit("pipeline: [");
    let other = repo.commit(&YAML.replace("is_active", "is_current"));
    let path = repo.0.join(FILE);
    fs::write(&path, "staged changes").unwrap();
    repo.git(&["--literal-pathspecs", "add", "--", FILE]);
    fs::write(&path, "local edits").unwrap();
    let index = fs::read(repo.0.join(".git/index")).unwrap();

    let result = repo.export(FILE, &[&base, &invalid, &other]);
    assert!(result.status.success(), "{result:?}");
    let comparison: Value = serde_json::from_slice(&result.stdout).unwrap();
    let old = &comparison["base"];
    let bad = &comparison["draft"];
    let new = &comparison["revisions"][0];
    for (snapshot, oid) in [(old, &base), (bad, &invalid), (new, &other)] {
        assert_eq!(snapshot["identity"]["draft_revision"], *oid);
        assert_eq!(snapshot["identity"]["document"]["path"], FILE);
        assert_eq!(snapshot["engine_revision"], old["engine_revision"]);
    }
    assert_ne!(
        old["identity"]["document"]["workspace"],
        new["identity"]["document"]["workspace"]
    );
    assert_eq!(old["outcome"]["state"], "resolved");
    assert_eq!(bad["outcome"]["state"], "rejected");
    assert!(bad["outcome"].get("view").is_none());
    assert!(!bad["diagnostics"].as_array().unwrap().is_empty());
    assert!(
        new["outcome"]["view"]["field_edges"]
            .as_array()
            .unwrap()
            .iter()
            .any(|e| e["to_field"] == "is_current")
    );
    assert!(!comparison.to_string().contains("Private commit subject"));
    assert_eq!(fs::read_to_string(path).unwrap(), "local edits");
    assert_eq!(fs::read(repo.0.join(".git/index")).unwrap(), index);
    assert_eq!(repo.git(&["rev-parse", "HEAD"]), other);
    repo.reject(FILE, &[&invalid, &other]);
}

#[test]
fn invalid_or_oversized_selections_never_publish_a_partial_export() {
    let repo = Checkout::new();
    let base = repo.commit(YAML);
    let draft = repo.commit(&YAML.replace("is_active", "is_current"));
    let oversized = repo.commit(&"x".repeat(1024 * 1024 + 1));
    let composition = repo.commit(include_str!(
        "../../../examples/pipelines/compositions/clean_names.comp.yaml"
    ));
    repo.reject(FILE, &[&base]);
    repo.reject(FILE, &[&base, &base.to_ascii_uppercase()]);
    repo.reject(FILE, &[&base, &draft, "HEAD"]);
    repo.reject(FILE, &[&base, &draft[..12]]);
    repo.reject(FILE, &[&base, &draft, &oversized]);
    repo.reject(FILE, &[&base, &composition]);
    repo.reject("../pipeline.yaml", &[&base, &draft]);
    repo.reject(FILE, &[base.as_str(); 17]);
    let result = repo.export(FILE, &[&base, &draft]);
    assert!(result.status.success());
    let pair: Value = serde_json::from_slice(&result.stdout).unwrap();
    assert!(pair.get("revisions").is_none());
    assert_eq!(pair["draft"]["outcome"]["state"], "resolved");
}

#[test]
fn sixteen_distinct_revisions_must_also_fit_the_import_budget() {
    let repo = Checkout::new();
    let ids: Vec<String> = (0..16)
        .map(|i| repo.commit(&format!("{YAML}\n# Revision {i}\n")))
        .collect();
    let mut commits: Vec<_> = ids.iter().map(String::as_str).collect();
    let output = repo.export(FILE, &commits);
    assert!(output.status.success(), "{:?}", output.stderr);
    let value: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(value["revisions"].as_array().unwrap().len(), 14);

    // Descriptions survive projection, unlike comments that may be discarded.
    let padded = YAML.replace("Flag active customers", &"x".repeat(800_000));
    let large: Vec<_> = (0..12)
        .map(|i| repo.commit(&format!("{padded}\n# Revision {i}\n")))
        .collect();
    commits.truncate(2);
    commits.extend(large.iter().map(String::as_str));
    let oversized = repo.export(FILE, &commits);
    assert!(!oversized.status.success());
    assert!(oversized.stdout.is_empty());
    assert!(
        String::from_utf8_lossy(&oversized.stderr).contains("8 MiB"),
        "{:?}",
        oversized.stderr
    );
}
