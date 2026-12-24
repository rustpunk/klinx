//! Export independent v1 compile responses without changing the checkout.
//! Only trusted, self-contained pipelines are supported by this local command.
use std::ffi::OsString;
use std::io::{self, Write};
use std::path::Path;

use klinx_api::{
    CompileResponse, GitOperation, GitRequest, GitResponse, WorkspaceBackend, WorkspacePath,
};
use klinx_core::pipeline_view::PipelineView;

use crate::local_backend::LocalBackend;

const USAGE: &str =
    "Usage: klinx compare-json <repo> <path> <full-base-oid> <full-draft-oid> [other-full-oid ...]";
type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;
type Snapshot = CompileResponse<PipelineView>;

#[derive(serde::Serialize)]
struct Comparison {
    base: Snapshot,
    draft: Snapshot,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    revisions: Vec<Snapshot>,
}

pub(crate) fn run(args: &[OsString]) -> Result<()> {
    if let [help] = args
        && help == "--help"
    {
        println!("{USAGE}");
        return Ok(());
    }
    let [repo, path, base, draft, additional @ ..] = args else {
        return Err(USAGE.into());
    };
    if additional.len() > 14 {
        return Err("select at most 16 revisions".into());
    }
    let mut seen = std::collections::HashSet::new();
    if args[2..]
        .iter()
        .any(|oid| !seen.insert(oid.to_ascii_lowercase()))
    {
        return Err("choose distinct commits".into());
    }
    let path = WorkspacePath::try_from(path.to_str().ok_or(USAGE)?)?;
    let repository = LocalBackend::open_repository(Path::new(repo))?;
    let read = |oid: &OsString, fallback| -> Result<Snapshot> {
        let revision = oid.to_str().ok_or(USAGE)?;
        let GitResponse::YamlAtCommit(text) = repository
            .git(&GitRequest {
                workspace: repository.workspace_id().clone(),
                operation: GitOperation::YamlAtCommit {
                    commit: revision.into(),
                    path: path.clone(),
                },
            })
            .map_err(|_| "expected a full commit ID and a regular YAML file up to 1 MiB")?
        else {
            return Err("unexpected response to historical YAML request".into());
        };
        compile(&path, revision, text, fallback)
    };
    let base = read(base, None)?;
    if !matches!(base.outcome, klinx_api::CompileOutcome::Resolved(_)) {
        return Err(format!("base compilation failed: {:?}", base.diagnostics).into());
    }
    let draft = read(draft, Some(base.identity.target.as_str()))?;
    let revisions = additional
        .iter()
        .map(|oid| read(oid, Some(base.identity.target.as_str())))
        .collect::<Result<Vec<_>>>()?;
    let pair = serde_json::to_vec(&Comparison {
        base,
        draft,
        revisions,
    })?;
    if pair.len() >= 8 * 1024 * 1024 {
        return Err("comparison exceeds 8 MiB, select fewer revisions".into());
    }
    let mut output = io::stdout().lock();
    output.write_all(&pair)?;
    output.write_all(b"\n")?;
    Ok(())
}

fn compile(
    path: &WorkspacePath,
    revision: &str,
    text: String,
    fallback: Option<&str>,
) -> Result<Snapshot> {
    // Clinker interpolates environment references even inside YAML comments.
    // Never let an exported graph depend on the caller's environment.
    if text.contains('\0') || text.contains("${") {
        return Err("NUL bytes and environment interpolation are unsupported".into());
    }
    let target = match crate::sync::parse_yaml(&text) {
        Ok(config) => {
            if !klinx_core::snapshot::independent(&text, &config) {
                return Err(
                    "comparison requires a self-contained pipeline with relative paths".into(),
                );
            }
            config.pipeline.name
        }
        // Keep malformed YAML as a rejected response with the backend's diagnostics.
        Err(_) => fallback.unwrap_or(path.as_str()).to_owned(),
    };
    Ok(LocalBackend::compile_snapshot(
        path, revision, text, target,
    )?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use klinx_api::CompileOutcome;

    const PIPELINE: &str = include_str!("../../../examples/pipelines/customer_etl.yaml");

    #[test]
    fn reject_duplicate_or_excess_revisions_before_opening_repository() {
        let mut args = vec![
            "repo".into(),
            "p.yaml".into(),
            OsString::from("a".repeat(40)),
            OsString::from("A".repeat(40)),
        ];
        assert!(run(&args).unwrap_err().to_string().contains("distinct"));
        args.resize(19, OsString::from("other"));
        assert!(run(&args).unwrap_err().to_string().contains("16 revisions"));
    }

    #[test]
    fn snapshots_are_independent_and_keep_literal_path_and_revision() {
        let path = WorkspacePath::try_from("nested/customer etl.yaml").unwrap();
        let base = compile(&path, &"a".repeat(40), PIPELINE.into(), None).unwrap();
        let changed = PIPELINE.replace("is_active", "is_current");
        let draft = compile(
            &path,
            &"b".repeat(40),
            changed.clone(),
            Some("customer_etl"),
        )
        .unwrap();
        assert_ne!(
            base.identity.document.workspace,
            draft.identity.document.workspace
        );
        assert_eq!(base.identity.document.path, path);
        assert_eq!(draft.identity.document.path, path);
        assert_eq!(base.identity.draft_revision, "a".repeat(40));
        assert_eq!(draft.identity.draft_revision, "b".repeat(40));
        assert_eq!(
            draft.draft_hash.0,
            blake3::hash(changed.as_bytes()).to_hex().to_string()
        );
        let CompileOutcome::Resolved(old) = base.outcome else {
            panic!("invalid baseline")
        };
        let CompileOutcome::Resolved(new) = draft.outcome else {
            panic!("invalid draft")
        };
        assert!(old.field_edges.iter().any(|e| e.to_field == "is_active"));
        assert!(new.field_edges.iter().any(|e| e.to_field == "is_current"));
        assert!(!new.field_edges.iter().any(|e| e.to_field == "is_active"));
    }

    #[test]
    fn invalid_draft_has_its_own_diagnostics_without_a_graph() {
        let path = WorkspacePath::try_from("customer.yaml").unwrap();
        let response = compile(&path, "draft", "pipeline: [".into(), Some("customer_etl")).unwrap();
        assert_eq!(response.identity.target, "customer_etl");
        assert!(matches!(response.outcome, CompileOutcome::Rejected));
        assert!(!response.diagnostics.is_empty());
    }

    #[test]
    fn unsupported_dependencies_are_refused_before_compilation() {
        let path = WorkspacePath::try_from("customer.yaml").unwrap();
        for text in [
            include_str!("../../../examples/pipelines/customer_clean.yaml").into(),
            PIPELINE.replace("./data/customers.csv", "../outside.csv"),
            PIPELINE.replace("./data/customers.csv", "/outside.csv"),
            PIPELINE.replace("./data/customers.csv", "${HOME}/customers.csv"),
            PIPELINE.replace("path: ./data/customers.csv", "glob: '*.csv'"),
            PIPELINE.replace(
                "name: customer_etl",
                "name: customer_etl\n  rules_path: rules.yaml",
            ),
            String::from("\0"),
        ] {
            assert!(compile(&path, "unsupported", text, None).is_err());
        }
    }
}
