//! Adapt workspace search hits for the desktop results panel.

use std::path::Path;

use klinx_api::{Query, SearchHit, SearchRequest, WorkspaceBackend};

use crate::local_backend::LocalBackend;
use crate::search::{
    StructuralSearchMatch, TextSearchFileResult, TextSearchMatch, TextSearchOptions,
};

fn search(root: &Path, query: Query) -> Vec<SearchHit> {
    // The panel clears its results on an invalid regex or unavailable workspace.
    LocalBackend::open(root)
        .and_then(|backend| {
            backend.search(&SearchRequest {
                workspace: backend.workspace_id().clone(),
                query,
            })
        })
        .unwrap_or_default()
}

pub(super) fn text_search(
    root: &Path,
    query: String,
    options: TextSearchOptions,
) -> Vec<TextSearchFileResult> {
    let query = Query::Text {
        query,
        regex: options.regex,
        case_sensitive: options.case_sensitive,
        whole_word: options.whole_word,
    };
    let mut files: Vec<TextSearchFileResult> = Vec::new();
    for hit in search(root, query) {
        let SearchHit::Text {
            document,
            line,
            content,
            start_byte,
            end_byte,
        } = hit
        else {
            continue;
        };
        // Local search emits consecutive matches in file and line order.
        let path = document.path.as_str();
        let item = TextSearchMatch {
            line: line as usize,
            content,
            match_start: start_byte as usize,
            match_end: end_byte as usize,
        };
        if let Some(file) = files.last_mut()
            && file.path == path
        {
            file.matches.push(item);
        } else {
            files.push(TextSearchFileResult {
                path: path.to_owned(),
                abs_path: root.join(path),
                matches: vec![item],
            });
        }
    }
    files
}

pub(super) fn structural_search(root: &Path, query: String) -> Vec<StructuralSearchMatch> {
    search(root, Query::Structural { query })
        .into_iter()
        .filter_map(|hit| match hit {
            SearchHit::Stage {
                document,
                stage,
                stage_type,
                detail,
            } => Some(StructuralSearchMatch {
                pipeline_path: document.path.as_str().to_owned(),
                stage_name: stage,
                stage_type,
                matched_detail: detail,
            }),
            SearchHit::Text { .. } => None,
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use uuid::Uuid;

    #[test]
    fn panel_groups_text_hits_and_keeps_original_byte_ranges() {
        let root = std::env::temp_dir().join(format!("klinx-search-{}", Uuid::new_v4()));
        fs::create_dir_all(root.join("pipelines")).unwrap();
        fs::write(root.join("a.yaml"), "# comment\né Foo foo Food Foo").unwrap();
        fs::write(root.join("pipelines/b.yml"), "Foo").unwrap();
        let options = TextSearchOptions {
            regex: true,
            case_sensitive: true,
            whole_word: true,
        };
        let files = text_search(&root, "Fo+".into(), options.clone());
        let invalid = text_search(&root, "[".into(), options);
        fs::remove_dir_all(&root).unwrap();

        assert!(invalid.is_empty());
        assert_eq!(files.len(), 2);
        assert_eq!(files[0].path, "a.yaml");
        assert_eq!(files[0].matches.len(), 2);
        for (item, start) in files[0].matches.iter().zip([3, 16]) {
            assert_eq!(item.line, 2);
            assert_eq!(item.content, "é Foo foo Food Foo");
            assert_eq!((item.match_start, item.match_end), (start, start + 3));
        }
        assert_eq!(files[1].path, "pipelines/b.yml");
        assert_eq!(files[1].abs_path, root.join("pipelines/b.yml"));
        assert_eq!(files[1].matches.len(), 1);
    }

    #[test]
    fn panel_keeps_structural_hit_navigation_and_details() {
        let root = std::env::temp_dir().join(format!("klinx-search-{}", Uuid::new_v4()));
        fs::create_dir_all(root.join("pipelines")).unwrap();
        let yaml = r#"
pipeline:
  name: sales
nodes:
  - type: source
    name: orders
    config:
      name: orders
      type: csv
      path: orders.csv
      schema:
        - { name: id, type: string }
  - type: sink
    name: report
    input: orders
    config:
      name: report
      type: csv
      path: report.csv
"#;
        fs::write(root.join("pipelines/sales.yaml"), yaml).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::ffi::OsStrExt;
            let invalid = std::ffi::OsStr::from_bytes(b"\xff.yaml");
            fs::write(root.join(invalid), yaml).unwrap();
            fs::write(root.join("�.yaml"), "# unrelated").unwrap();
        }
        let results = structural_search(&root, "input:orders".into());
        fs::remove_dir_all(root).unwrap();

        assert_eq!(
            results,
            vec![StructuralSearchMatch {
                pipeline_path: "pipelines/sales.yaml".into(),
                stage_name: "orders".into(),
                stage_type: "input".into(),
                matched_detail: "type: csv, path: orders.csv".into(),
            }]
        );
    }
}
