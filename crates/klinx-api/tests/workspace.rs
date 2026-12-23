use std::collections::HashMap;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::sync::Mutex;

use klinx_api::*;

// A single authenticated checkout and its observable side effects.
struct MemoryBackend {
    workspace: WorkspaceId,
    state: Mutex<State>,
}

#[derive(Default)]
struct State {
    files: HashMap<DocumentId, Document>,
    history: HashMap<(String, WorkspacePath), String>,
    events: Vec<FileChange>,
    pushes: usize,
}

// Fixture-only validator. Production uses the workspace content hash.
fn hash(text: &str) -> ContentHash {
    let mut hasher = DefaultHasher::new();
    text.hash(&mut hasher);
    ContentHash(format!("{:x}", hasher.finish()))
}

impl MemoryBackend {
    fn new(workspace: &str) -> Self {
        Self {
            workspace: WorkspaceId(workspace.into()),
            state: Mutex::default(),
        }
    }

    fn authorize(&self, id: &WorkspaceId) -> Result<(), WorkspaceError> {
        if id != &self.workspace {
            return Err(WorkspaceError::Forbidden);
        }
        Ok(())
    }

    fn create(&self, text: &str) -> WriteRequest {
        WriteRequest {
            document: DocumentId {
                workspace: self.workspace.clone(),
                path: WorkspacePath::try_from("orders.yaml").unwrap(),
            },
            text: text.into(),
            expected: WriteCondition::Create,
        }
    }
}

impl WorkspaceBackend for MemoryBackend {
    // Echo the draft so the test can distinguish it from persisted content.
    type View = String;

    fn read(&self, document: &DocumentId) -> Result<Document, WorkspaceError> {
        self.authorize(&document.workspace)?;
        self.state
            .lock()
            .unwrap()
            .files
            .get(document)
            .cloned()
            .ok_or(WorkspaceError::NotFound)
    }

    fn write(&self, request: &WriteRequest) -> Result<SavedDocument, WorkspaceError> {
        self.authorize(&request.document.workspace)?;
        let mut state = self.state.lock().unwrap();
        let id = &request.document;
        request
            .expected
            .check(state.files.get(id).map(|file| &file.hash))?;
        let hash = hash(&request.text);
        state.files.insert(
            id.clone(),
            Document {
                id: id.clone(),
                hash: hash.clone(),
                text: request.text.clone(),
            },
        );
        state.events.push(FileChange::Changed {
            path: id.path.clone(),
        });
        Ok(SavedDocument {
            document: id.clone(),
            hash,
        })
    }

    fn list(&self, request: &ListRequest) -> Result<Vec<Entry>, WorkspaceError> {
        self.authorize(&request.workspace)?;
        if request.directory.is_some() {
            return Err(WorkspaceError::NotFound);
        }
        Ok(self
            .state
            .lock()
            .unwrap()
            .files
            .keys()
            .map(|id| Entry {
                path: id.path.clone(),
                kind: EntryKind::File,
            })
            .collect())
    }

    fn search(&self, request: &SearchRequest) -> Result<Vec<SearchHit>, WorkspaceError> {
        self.authorize(&request.workspace)?;
        let Query::Text {
            query,
            regex: false,
            case_sensitive: true,
            whole_word: false,
        } = &request.query
        else {
            return Err(WorkspaceError::InvalidRequest);
        };
        let mut hits = vec![];
        for file in self.state.lock().unwrap().files.values() {
            for (line, content) in file.text.lines().enumerate() {
                for (offset, matched) in content.match_indices(query) {
                    hits.push(SearchHit::Text {
                        document: file.id.clone(),
                        line: (line + 1) as u32,
                        content: content.into(),
                        start_byte: offset as u32,
                        end_byte: (offset + matched.len()) as u32,
                    });
                }
            }
        }
        Ok(hits)
    }

    fn compile(&self, request: &CompileRequest) -> Result<CompileResponse<String>, WorkspaceError> {
        self.authorize(&request.identity.document.workspace)?;
        if request.identity.inputs_revision != "deps-1" {
            return Err(WorkspaceError::StaleInputs);
        }
        Ok(CompileResponse {
            schema_version: klinx_api::CompileSchema::V1,
            identity: request.identity.clone(),
            draft_hash: hash(&request.text),
            engine_revision: "test".into(),
            outcome: CompileOutcome::Resolved(request.text.clone()),
            diagnostics: vec![],
        })
    }

    fn git(&self, request: &GitRequest) -> Result<GitResponse, WorkspaceError> {
        self.authorize(&request.workspace)?;
        if let GitOperation::YamlAtCommit { commit, path } = &request.operation {
            return self
                .state
                .lock()
                .unwrap()
                .history
                .get(&(commit.clone(), path.clone()))
                .cloned()
                .map(GitResponse::YamlAtCommit)
                .ok_or(WorkspaceError::NotFound);
        }
        if request.operation != GitOperation::Push {
            return Err(WorkspaceError::InvalidRequest);
        }
        self.state.lock().unwrap().pushes += 1;
        Ok(GitResponse::Completed)
    }

    fn events(&self, request: &EventRequest) -> Result<EventBatch, WorkspaceError> {
        self.authorize(&request.workspace)?;
        let state = self.state.lock().unwrap();
        let offset = request
            .after
            .as_deref()
            .unwrap_or("0")
            .parse::<usize>()
            .map_err(|_| WorkspaceError::InvalidRequest)?;
        Ok(EventBatch {
            workspace: request.workspace.clone(),
            cursor: state.events.len().to_string(),
            changes: state
                .events
                .get(offset..)
                .ok_or(WorkspaceError::InvalidRequest)?
                .to_vec(),
        })
    }
}

fn draft(document: DocumentId) -> CompileRequest {
    CompileRequest {
        identity: CompileIdentity {
            document,
            draft_revision: "editor-1".into(),
            inputs_revision: "deps-1".into(),
            channel: Some("west".into()),
            target: "orders".into(),
        },
        text: "emit amount = subtotal".into(),
    }
}

#[test]
fn stale_edits_cannot_overwrite_saved_text_or_trigger_events_or_git() {
    let memory = MemoryBackend::new("west");
    let backend: &dyn WorkspaceBackend<View = String> = &memory;
    let create = memory.create("value: 1\r\n");
    let missing = WriteRequest {
        expected: WriteCondition::Match(hash("")),
        ..create.clone()
    };
    assert_eq!(
        backend.write(&missing),
        Err(WorkspaceError::Conflict { current: None })
    );
    let saved = backend.write(&create).unwrap();
    assert_eq!(
        backend.write(&create),
        Err(WorkspaceError::Conflict {
            current: Some(saved.hash.clone())
        })
    );
    let mut events = EventRequest {
        workspace: memory.workspace.clone(),
        after: None,
    };
    let first = backend.events(&events).unwrap();
    assert_eq!(
        first.changes,
        [FileChange::Changed {
            path: saved.document.path.clone()
        }]
    );
    events.after = Some(first.cursor);

    let mut update = WriteRequest {
        expected: WriteCondition::Match(saved.hash),
        text: "value: 2\r\n".into(),
        ..create
    };
    let current = backend.write(&update).unwrap();
    update.text = "value: 3\r\n".into();
    assert_eq!(
        backend.write(&update),
        Err(WorkspaceError::Conflict {
            current: Some(current.hash)
        })
    );
    assert_eq!(update.text, "value: 3\r\n");
    assert_eq!(backend.read(&saved.document).unwrap().text, "value: 2\r\n");
    assert_eq!(backend.events(&events).unwrap().changes.len(), 1);
    assert_eq!(memory.state.lock().unwrap().pushes, 0);
    backend
        .git(&GitRequest {
            workspace: memory.workspace.clone(),
            operation: GitOperation::Push,
        })
        .unwrap();
    assert_eq!(memory.state.lock().unwrap().pushes, 1);
}

#[test]
fn every_operation_rejects_another_checkout_even_for_an_identical_path() {
    let backend = MemoryBackend::new("west");
    let other = MemoryBackend::new("east");
    let file = backend.create("west");
    let foreign = other.create("east");
    backend.write(&file).unwrap();
    other.write(&foreign).unwrap();
    let id = foreign.document.clone();
    let workspace = other.workspace;
    assert_eq!(backend.read(&id), Err(WorkspaceError::Forbidden));
    assert_eq!(backend.write(&foreign), Err(WorkspaceError::Forbidden));
    assert_eq!(backend.compile(&draft(id)), Err(WorkspaceError::Forbidden));
    assert_eq!(
        backend.list(&ListRequest {
            workspace: workspace.clone(),
            directory: None
        }),
        Err(WorkspaceError::Forbidden)
    );
    assert_eq!(
        backend.search(&SearchRequest {
            workspace: workspace.clone(),
            query: Query::Structural {
                query: "input:orders".into()
            }
        }),
        Err(WorkspaceError::Forbidden)
    );
    assert_eq!(
        backend.events(&EventRequest {
            workspace: workspace.clone(),
            after: None
        }),
        Err(WorkspaceError::Forbidden)
    );
    assert_eq!(
        backend.git(&GitRequest {
            workspace,
            operation: GitOperation::Push
        }),
        Err(WorkspaceError::Forbidden)
    );
    assert_eq!(backend.read(&file.document).unwrap().text, "west");
    assert_eq!(backend.state.lock().unwrap().pushes, 0);
}

#[test]
fn compile_distinguishes_unsaved_work_from_the_saved_snapshot() {
    let backend = MemoryBackend::new("west");
    let saved = backend.write(&backend.create("saved")).unwrap();
    let mut request = draft(saved.document.clone());
    let result = backend.compile(&request).unwrap();
    let payload = serde_json::to_string(&result).unwrap();
    assert_eq!(
        serde_json::from_str::<CompileResponse<String>>(&payload).unwrap(),
        result
    );
    assert_eq!(
        result.outcome,
        CompileOutcome::Resolved(request.text.clone())
    );
    assert_eq!(backend.read(&saved.document).unwrap().text, "saved");
    let hash = hash(&request.text);
    let identity = request.identity.clone();
    assert!(result.is_current(&identity, &hash, "test"));
    assert!(!result.is_current(&identity, &saved.hash, "test"));
    assert!(!result.is_current(&identity, &hash, "other"));
    for different in [
        CompileIdentity {
            document: DocumentId {
                workspace: WorkspaceId("east".into()),
                ..identity.document.clone()
            },
            ..identity.clone()
        },
        CompileIdentity {
            document: DocumentId {
                path: WorkspacePath::try_from("other.yaml").unwrap(),
                ..identity.document.clone()
            },
            ..identity.clone()
        },
        CompileIdentity {
            target: "other".into(),
            ..identity.clone()
        },
        CompileIdentity {
            draft_revision: "editor-2".into(),
            ..identity.clone()
        },
        CompileIdentity {
            channel: None,
            ..identity.clone()
        },
        CompileIdentity {
            inputs_revision: "deps-2".into(),
            ..identity.clone()
        },
    ] {
        assert!(!result.is_current(&different, &hash, "test"));
    }
    request.identity.inputs_revision = "old".into();
    assert_eq!(backend.compile(&request), Err(WorkspaceError::StaleInputs));
}

#[test]
fn paths_are_validated_on_decode_and_unknown_authority_fields_are_rejected() {
    for name in [
        "",
        "..",
        "/abs",
        "a/../b",
        "a/./b",
        "./f",
        "a/",
        "a//b",
        "a\\b",
        "C:/file",
        "f\0",
        ".Git/config",
    ] {
        let wire = serde_json::to_string(name).unwrap();
        assert!(
            serde_json::from_str::<WorkspacePath>(&wire).is_err(),
            "{name:?}"
        );
    }
    let path = WorkspacePath::try_from("dir/🧪 test.yaml").unwrap();
    let wire = serde_json::to_string(&path).unwrap();
    assert_eq!(serde_json::from_str::<WorkspacePath>(&wire).unwrap(), path);
    assert!(
        serde_json::from_str::<GitRequest>(
            r#"{"workspace":"west","user":"admin","operation":{"kind":"push"}}"#
        )
        .is_err()
    );
    assert!(
        serde_json::from_str::<WriteRequest>(
            r#"{"document":{"workspace":"west","path":"orders.yaml"},"text":"overwrite"}"#
        )
        .is_err()
    );
}

#[test]
fn historical_yaml_is_scoped_and_independent_of_the_live_document() {
    let backend = MemoryBackend::new("orders");
    let live = backend.create("value: current");
    backend.write(&live).unwrap();
    let commit = "a".repeat(40);
    let path = live.document.path.clone();
    backend
        .state
        .lock()
        .unwrap()
        .history
        .insert((commit.clone(), path.clone()), "value: previous\r\n".into());
    let read = GitRequest {
        workspace: backend.workspace.clone(),
        operation: GitOperation::YamlAtCommit { commit, path },
    };
    let mut json = serde_json::to_value(&read).unwrap();
    let decoded: GitRequest = serde_json::from_value(json.clone()).unwrap();
    assert_eq!(
        backend.git(&decoded),
        Ok(GitResponse::YamlAtCommit("value: previous\r\n".into()))
    );
    json["operation"]["max_bytes"] = serde_json::json!(123);
    assert!(serde_json::from_value::<GitRequest>(json).is_err());
    assert_eq!(
        backend.git(&GitRequest {
            workspace: WorkspaceId("other".into()),
            ..read
        }),
        Err(WorkspaceError::Forbidden)
    );
    assert_eq!(backend.read(&live.document).unwrap().text, live.text);
    assert_eq!(backend.state.lock().unwrap().pushes, 0);
}
