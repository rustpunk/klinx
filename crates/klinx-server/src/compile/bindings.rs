//! Explicit draft sets only. The worker receives no checkout location.
mod crossings;
mod direct;
use super::{Job, MIB, engine_revision, launch};
use clinker_plan::config::{CompileContext, parse_config};
use klinx_api::{ContentHash, DocumentId, WorkspaceError as Error, v1::Reference};
use klinx_core::pipeline_view::{StageKind, derive_call_site_view, derive_checked_body_scope};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{collections::BTreeMap, fs, io::Write, path::Path};

#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Draft {
    pub(crate) document: DocumentId,
    pub(crate) saved_hash: ContentHash,
    pub(crate) draft_revision: String,
    pub(crate) text: String,
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Request {
    pub(crate) root: Draft,
    pub(crate) contracts: Vec<Draft>,
    pub(crate) git_ref: Option<Reference>,
}

impl Request {
    // All inputs must come from the same authorized tree. No editor buffers
    // or checkout paths enter the historical compiler request.
    pub(crate) fn historical(
        document: &DocumentId,
        paths: &[klinx_api::WorkspacePath],
        oid: &str,
        git: &dyn klinx_git::GitOps,
        discover: Option<impl Fn(&[klinx_api::WorkspacePath]) -> Result<(), Error>>,
    ) -> Result<Self, Error> {
        let mut remaining = MIB as usize;
        let mut read = |path: &klinx_api::WorkspacePath| {
            let text = git
                .yaml_at_commit(oid, Path::new(path.as_str()), remaining)
                .map_err(|_| Error::InvalidRequest)?;
            remaining = remaining
                .checked_sub(text.len())
                .ok_or(Error::InvalidRequest)?;
            Ok::<_, Error>(Draft {
                document: DocumentId {
                    workspace: document.workspace.clone(),
                    path: path.clone(),
                },
                saved_hash: ContentHash(blake3::hash(text.as_bytes()).to_hex().to_string()),
                draft_revision: oid.to_owned(),
                text,
            })
        };
        let mut request = Self {
            root: read(&document.path)?,
            contracts: vec![],
            git_ref: None,
        };
        if let Some(authorize) = discover {
            // Process each unique blob once. The full binding worker still
            // checks cycles, invocation counts and the exact closed set.
            // Share one discovery deadline across all levels of this revision.
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(8);
            let mut found = Vec::new();
            let mut index = 0;
            while index <= request.contracts.len() {
                let parent = request
                    .drafts()
                    .nth(index)
                    .ok_or(Error::InvalidRequest)?
                    .clone();
                let bytes = super::launch_until(
                    &Job::Imports {
                        text: parent.text,
                        contract: index != 0,
                    },
                    deadline,
                )
                .map_err(|_| Error::Unavailable)?;
                let children = serde_json::from_slice::<Option<Vec<String>>>(&bytes)
                    .map_err(|_| Error::Unavailable)?
                    .ok_or(Error::InvalidRequest)?;
                let folder = parent
                    .document
                    .path
                    .as_str()
                    .rsplit_once('/')
                    .map(|(p, _)| p);
                for child in children {
                    let path = folder.map_or_else(|| child.clone(), |p| format!("{p}/{child}"));
                    let path = klinx_api::WorkspacePath::try_from(path.as_str())?;
                    if found.contains(&path) {
                        continue;
                    }
                    found.push(path.clone());
                    authorize(&found)?;
                    request.contracts.push(read(&path)?);
                }
                index += 1;
            }
        } else {
            request.contracts = paths.iter().map(read).collect::<Result<_, _>>()?;
        }
        request.validate()?;
        Ok(request)
    }

    pub(crate) fn drafts(&self) -> impl Iterator<Item = &Draft> + Clone {
        std::iter::once(&self.root).chain(&self.contracts)
    }

    pub(crate) fn validate(&self) -> Result<(), Error> {
        if !(1..=8).contains(&self.contracts.len())
            || self.drafts().any(|d| {
                d.draft_revision.trim().is_empty()
                    || d.draft_revision.len() > 128
                    || d.document.path.as_str().len() > 4096
                    || d.text.contains(['\0', '\u{feff}'])
                    || d.text.contains("${")
            })
            || self.drafts().map(|d| d.text.len()).sum::<usize>() > MIB as usize
        {
            return Err(Error::InvalidRequest);
        }
        let mut paths = std::collections::HashSet::new();
        for draft in self.drafts() {
            if draft.document.workspace != self.root.document.workspace {
                return Err(Error::Forbidden);
            }
            if !paths.insert(&draft.document.path) {
                return Err(Error::InvalidRequest);
            }
        }
        Ok(())
    }
}

pub(crate) fn run(request: &Request) -> Result<Value, Error> {
    let bytes = launch(&Job::Bind(Box::new(request.clone()))).map_err(|_| Error::Unavailable)?;
    serde_json::from_slice(&bytes).map_err(|_| Error::Unavailable)?
}

pub(crate) fn historical(request: &Request) -> Result<Value, Error> {
    let key = super::rule_expressions::document_key(&request.root.document)?;
    let bytes = launch(&Job::HistoricalBind(Box::new(request.clone()), key))
        .map_err(|_| Error::Unavailable)?;
    serde_json::from_slice(&bytes).map_err(|_| Error::Unavailable)?
}

// Body fields come from the bound rows. Value links intentionally omit
// audit columns, even when an earlier Reshape already stamped the row.
fn audit_additions(
    view: &klinx_core::pipeline_view::PipelineView,
) -> BTreeMap<&str, Vec<&'static str>> {
    use clinker_plan::config::pipeline_node::{
        RESHAPE_MUTATED_BY_COLUMN, RESHAPE_SYNTHESIZED_BY_COLUMN, RESHAPE_SYNTHETIC_COLUMN,
    };
    use std::collections::BTreeSet;

    let stamps = [
        RESHAPE_SYNTHETIC_COLUMN,
        RESHAPE_SYNTHESIZED_BY_COLUMN,
        RESHAPE_MUTATED_BY_COLUMN,
    ];
    let mut inputs = vec![Vec::new(); view.stages.len()];
    for edge in &view.connections {
        inputs[edge.to].push(edge.from);
    }
    let names = |slot: usize| {
        view.stages[slot]
            .fields
            .iter()
            .map(|f| f.name.as_str())
            .collect::<BTreeSet<_>>()
    };
    let mut result = BTreeMap::new();
    for (slot, stage) in view.stages.iter().enumerate() {
        if stage.kind != StageKind::Reshape {
            continue;
        }
        let [from] = inputs[slot].as_slice() else {
            continue;
        };
        let mut expected = names(*from);
        if expected.is_empty() {
            continue;
        }
        let added = stamps
            .into_iter()
            .filter(|name| expected.insert(name))
            .collect();
        if expected == names(slot) {
            result.insert(stage.id.as_str(), added);
        }
    }
    result
}

pub(super) fn evaluate(request: Request, scratch: &Path) -> Result<Value, Error> {
    evaluate_scoped(request, scratch, None)
}

pub(super) fn evaluate_scoped(
    request: Request,
    scratch: &Path,
    key: Option<&[u8; 32]>,
) -> Result<Value, Error> {
    request.validate()?;
    let sources: Vec<_> = request
        .drafts()
        .map(|d| {
            json!({
                "document":d.document,"draft_revision":d.draft_revision,"saved_hash":d.saved_hash,
                "draft_hash": format!("sha256:{:x}",Sha256::digest(d.text.as_bytes()))
            })
        })
        .collect();
    let prefix = request
        .root
        .document
        .path
        .as_str()
        .rsplit_once('/')
        .map_or("", |(folder, _)| {
            &request.root.document.path.as_str()[..=folder.len()]
        });
    let mut contracts = BTreeMap::new();
    let mut documents = BTreeMap::new();
    for draft in request.contracts {
        let path = draft
            .document
            .path
            .as_str()
            .strip_prefix(prefix)
            .ok_or(Error::InvalidPath)?
            .to_owned();
        documents.insert(path.clone(), draft.document);
        contracts.insert(path, draft.text);
    }
    let config = parse_config(&request.root.text).map_err(|_| Error::InvalidRequest)?;
    let bindings =
        klinx_core::snapshot::composition_bindings(&request.root.text, &config, &contracts)
            .ok_or(Error::InvalidRequest)?;
    let targets = bindings.calls;
    // Only create new regular files under the worker's empty private directory.
    for (path, text) in contracts {
        let file = scratch.join(path);
        fs::create_dir_all(file.parent().ok_or(Error::InvalidPath)?)
            .map_err(|_| Error::Unavailable)?;
        fs::File::create_new(file)
            .and_then(|mut f| f.write_all(text.as_bytes()))
            .map_err(|_| Error::Unavailable)?;
    }
    let plan = config
        .compile(&CompileContext::new(scratch))
        .map_err(|_| Error::InvalidRequest)?;
    let root = derive_call_site_view(&plan);
    let routes = crossings::routes(&plan, &root);
    let reverse = crossings::reverse_routes(&root, &routes);
    // composition_inputs visits parents before children. Each call chain
    // owns one scope even when siblings use the same signature.
    let mut scopes = BTreeMap::new();
    let mut calls = vec![Value::Null; targets.len()];
    let mut remaining: usize = 4096;
    let order: Vec<_> = targets.iter().map(|(chain, _)| chain.clone()).collect();
    let mut prepared = Vec::new();
    for (position, (chain, path)) in targets.into_iter().enumerate() {
        let names: Vec<_> = chain.iter().map(String::as_str).collect();
        let (id, body) =
            klinx_core::composition_scope::resolve(&plan, &names).ok_or(Error::InvalidRequest)?;
        if body.signature_path.to_str() != Some(&path) {
            return Err(Error::InvalidRequest);
        }
        let (mut scope, ports) = derive_checked_body_scope(body);
        scope.first_output = bindings.first_outputs.get(&path).cloned();
        scopes.insert(chain.clone(), (body, scope));
        let (call, parents) = chain.split_last().ok_or(Error::InvalidRequest)?;
        let slot = if parents.is_empty() {
            position
        } else {
            let (_, parent) = scopes.get(parents).ok_or(Error::InvalidRequest)?;
            parent
                .view
                .stages
                .iter()
                .position(|s| s.kind == StageKind::Composition && s.id == *call)
                .ok_or(Error::InvalidRequest)?
        };
        prepared.push((chain, path, id, ports, slot, position));
    }
    // Children prove their parent's terminal. Within one body, use the
    // compiled topological slots so a child feeding an Envelope proves
    // its fields before a later child reads them. Keep wire order stable.
    prepared.sort_by_key(|(chain, _, _, _, slot, _)| (std::cmp::Reverse(chain.len()), *slot));
    for (chain, path, id, ports, _, position) in prepared {
        let &(body, ref scope) = scopes.get(&chain).ok_or(Error::InvalidRequest)?;
        let crossings = if let [parents @ .., call] = chain.as_slice()
            && !parents.is_empty()
        {
            let &(parent, ref parent_scope) = scopes.get(parents).ok_or(Error::InvalidRequest)?;
            crossings::nested(parent, parent_scope, call, id, body, scope)
        } else {
            crossings::collect(&root, &routes, &chain, body, scope)
        };
        remaining = remaining
            .checked_sub(crossings.len())
            .ok_or(Error::InvalidRequest)?;
        let downstream = if chain.len() == 1 {
            crossings::downstream(&routes, &crossings, &mut remaining)?
        } else {
            vec![]
        };
        let stages = &scope.view.stages;
        let mut outputs: Vec<_> = scope.output_port_to_slot.iter().collect();
        outputs.sort_unstable();
        let outputs: Vec<_> = outputs
            .into_iter()
            .map(|(port, index)| json!({"port":port,"stage":stages[*index].id}))
            .collect();
        let mut links = Vec::new();
        let mut edges: Vec<_> = scope.view.field_edges.iter().enumerate().collect();
        edges.sort_by(|(_, a), (_, b)| {
            (a.to_node, &a.to_field, a.from_node, &a.from_field).cmp(&(
                b.to_node,
                &b.to_field,
                b.from_node,
                &b.from_field,
            ))
        });
        for (index, edge) in edges {
            if stages[edge.from_node].kind == StageKind::Composition
                || stages[edge.to_node].kind == StageKind::Composition
            {
                continue;
            }
            let Some((from, to, kind)) = crossings::body_link(&scope.view, edge) else {
                continue;
            };
            if remaining == 0 {
                return Err(Error::InvalidRequest);
            }
            remaining -= 1;
            let mut link = json!({"from_stage":stages[edge.from_node].id,"from_field":edge.from_field,
                "to_stage":stages[edge.to_node].id,"to_field":edge.to_field,"kind":kind,"from_type":from.ty,"to_type":to.ty});
            if let Some(port) = ports.get(&index) {
                link["from_port"] = json!(port.port);
                if let Some(alias) = &port.alias {
                    link["to_alias"] = json!(alias);
                }
            }
            links.push(link);
        }
        let mut call = json!({"chain":chain,"document":documents[&path],"outputs":outputs,"links":links,"crossings":crossings,"downstream":downstream});
        if !scope.view.rule_effects.is_empty() {
            // Count rule and assignment references for each invocation.
            // Repeated imports share a draft but have independent bodies.
            for rule in scope.view.rule_effects.values().flatten() {
                use klinx_core::pipeline_view::RuleEffect;
                let cost = match rule {
                    RuleEffect::Cull { .. } => 1,
                    RuleEffect::Reshape {
                        mutate, overrides, ..
                    } => 1 + mutate.len() + overrides.as_ref().map_or(0, Vec::len),
                };
                remaining = remaining.checked_sub(cost).ok_or(Error::InvalidRequest)?;
            }
            let additions = audit_additions(&scope.view);
            if !additions.is_empty() {
                for fields in additions.values() {
                    remaining = remaining
                        .checked_sub(1 + fields.len())
                        .ok_or(Error::InvalidRequest)?;
                }
                call["audit_added"] = json!(additions);
            }
            call["rule_effects"] = json!(scope.view.rule_effects);
            if let Some(key) = key {
                call["rule_expressions"] = json!(super::rule_expressions::imported(
                    body,
                    &documents[&path],
                    &chain,
                    key,
                )?);
            }
        }
        for (key, origins) in [
            ("literals", &scope.literal_fields),
            ("row_counts", &scope.row_counts),
        ] {
            if origins.is_empty() {
                continue;
            }
            remaining = remaining
                .checked_sub(origins.len())
                .ok_or(Error::InvalidRequest)?;
            call[key] = Value::Array(
                origins
                    .iter()
                    .map(|&(slot, index)| {
                        let stage = &stages[slot];
                        let field = &stage.fields[index];
                        json!({"stage":stage.id, "field":field.name, "type":field.ty})
                    })
                    .collect(),
            );
        }
        if chain.len() == 1 {
            let upstream = crossings::upstream(&reverse, &crossings, &mut remaining)?;
            if !upstream.is_empty() {
                call["upstream"] = json!(upstream);
            }
        }
        if outputs.len() > 1
            && let Some(port) = crossings::caller_port(body, scope)
        {
            call["default_output"] = json!(port);
        }
        if chain.len() > 1 {
            let parents = &chain[..chain.len() - 1];
            let values = crossings::nested_value_destinations(&scopes[parents].1, &crossings);
            scopes
                .get_mut(parents)
                .ok_or(Error::InvalidRequest)?
                .1
                .nested_value_fields
                .extend(values);
        }
        calls[position] = call;
    }
    // Sibling definitions may occur in either order in the YAML.
    for (chain, call) in order.iter().zip(&mut calls) {
        let incoming = direct::incoming(&plan, &scopes, chain, &mut remaining)?;
        if !incoming.is_empty() {
            call["incoming_calls"] = Value::Array(incoming);
        }
    }
    let mut response =
        json!({"engine_revision":engine_revision()?,"sources":sources,"calls":calls});
    #[cfg(feature = "debugger")]
    if key.is_none()
        && let Some(boundaries) = klinx_core::pipeline_view::debug_boundaries::project(&plan)
    {
        response["debug_boundaries"] = json!(boundaries);
    }
    if let Some(declarations) = root.pipeline_variables.filter(|vars| !vars.is_empty()) {
        response["pipeline_variables"] = json!(declarations);
        if let Some(evidence) = super::variable_projection::project(&plan) {
            response["variable_lineage"] = json!(evidence);
        }
    }
    Ok(response)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::compile::Scratch;
    use klinx_api::{WorkspaceId, WorkspacePath};

    fn draft(path: &str, text: &str) -> Draft {
        Draft {
            document: DocumentId {
                workspace: WorkspaceId("work".into()),
                path: WorkspacePath::try_from(path).unwrap(),
            },
            saved_hash: ContentHash("saved".into()),
            draft_revision: "edited".into(),
            text: text.into(),
        }
    }
    fn sample() -> Request {
        Request {
            git_ref: None,
            root: draft(
                "dir/root.yaml",
                include_str!("../../../../examples/pipelines/customer_clean.yaml"),
            ),
            contracts: vec![draft(
                "dir/compositions/clean_names.comp.yaml",
                include_str!("../../../../examples/pipelines/compositions/clean_names.comp.yaml"),
            )],
        }
    }
    fn directory() -> Scratch {
        let path = std::env::temp_dir().join(uuid::Uuid::new_v4().to_string());
        fs::create_dir(&path).unwrap();
        Scratch(path)
    }
    #[test]
    fn debug_boundary_binding_uses_full_invocation() {
        let scratch = directory();
        let result = evaluate(sample(), &scratch.0).unwrap();
        #[cfg(not(feature = "debugger"))]
        assert!(result.get("debug_boundaries").is_none());
        #[cfg(feature = "debugger")]
        {
            let list = result["debug_boundaries"].as_array().unwrap();
            let nested = list
                .iter()
                .find(|b| b["stage"] == "normalize_names")
                .unwrap();
            assert_eq!(nested["calls"], json!(["clean"]));
            assert_eq!(nested["kind"], "transform");
            assert_eq!(nested["outputs"], json!([null]));
        }
    }

    #[cfg(feature = "debugger")]
    #[test]
    fn nested_join_inputs_preserve_aliases_without_granting_replay() {
        let request = Request {
            git_ref: None,
            root: draft(
                "dir/root.yaml",
                r#"
pipeline: {name: pairs}
nodes:
  - type: source
    name: orders
    config: {name: orders, type: csv, path: orders.csv, schema: [{name: amount, type: int}]}
  - type: source
    name: returns
    config: {name: returns, type: csv, path: returns.csv, schema: [{name: amount, type: int}]}
  - type: composition
    name: first
    input: orders
    use: ./compositions/outer.comp.yaml
    inputs: {a: orders, b: returns}
  - type: composition
    name: second
    input: returns
    use: ./compositions/outer.comp.yaml
    inputs: {b: orders, a: returns}
  - type: sink
    name: out1
    input: first
    config: {name: out1, type: csv, path: first.csv}
  - type: sink
    name: out2
    input: second
    config: {name: out2, type: csv, path: second.csv}
"#,
            ),
            contracts: vec![
                draft(
                    "dir/compositions/outer.comp.yaml",
                    r#"
_compose:
  name: outer
  inputs:
    a: {schema: [{name: amount, type: int}]}
    b: {schema: [{name: amount, type: int}]}
  outputs: {out: nested}
  config_schema: {}
nodes:
  - type: composition
    name: nested
    input: a
    use: ./inner.comp.yaml
    inputs: {x: b, y: a}
"#,
                ),
                draft(
                    "dir/compositions/inner.comp.yaml",
                    r#"
_compose:
  name: inner
  inputs:
    x: {schema: [{name: amount, type: int}]}
    y: {schema: [{name: amount, type: int}]}
  outputs: {out: shape}
  config_schema: {}
nodes:
  - type: combine
    name: shape
    input: {facts: y, lookup: x}
    config:
      where: "facts.amount == lookup.amount"
      propagate_ck: driver
      match: first
      on_miss: null_fields
      cxl: emit total = facts.amount
"#,
                ),
            ],
        };
        let mut volatile = request.clone();
        volatile.contracts[1].text = volatile.contracts[1]
            .text
            .replace("emit total = facts.amount", "emit total = now");
        let denied = evaluate(volatile, &directory().0).unwrap();
        let mut joins = denied["debug_boundaries"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|b| b["stage"] == "shape");
        assert_eq!(joins.clone().count(), 2);
        assert!(joins.all(|b| b.get("batch_sources").is_none()));
        let result = evaluate(request, &directory().0).unwrap();
        let list = result["debug_boundaries"].as_array().unwrap();
        for call in ["first", "second"] {
            let mut stages = list
                .iter()
                .filter(|b| b["calls"] == json!([call, "nested"]) && b["stage"] == "shape");
            let boundary = stages.next().unwrap();
            assert!(stages.next().is_none());
            assert_eq!(boundary["kind"], "combine");
            assert_eq!(boundary["inputs"], json!(["facts", "lookup"]));
            let mut sources = boundary["batch_sources"].as_array().unwrap().clone();
            sources.sort_by_key(|value| value.as_str().unwrap().to_owned());
            assert_eq!(sources, [json!("orders"), json!("returns")]);
            assert_eq!(
                boundary["replay"],
                json!({"kind":"unsupported","requirement":"all_arms"})
            );
        }
    }

    fn assert_name_links(links: &[Value], last: &str) {
        assert_eq!(links.len(), 4, "{links:?}");
        for field in ["first_name", "last_name", "full_name", last] {
            assert!(
                links
                    .iter()
                    .any(|e| e["field"] == field && e["type"] == "string"),
                "{links:?}"
            );
        }
    }

    #[test]
    fn carried_columns_require_a_matching_seed_and_keep_expression_scope() {
        use clinker_plan::plan::row_type::ColumnLookup;
        use klinx_core::pipeline_view::carried_input_fields;
        let mut request = nested_sample();
        request.root.text = request.root.text.replace(
            "- { name: last_name, type: string }",
            "- { name: last_name, type: string }\n        - { name: ticket, type: int }",
        );
        let scratch = directory();
        let result = evaluate(request.clone(), &scratch.0).unwrap();
        for call in result["calls"].as_array().unwrap() {
            assert!(
                call["crossings"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|x| x["direction"] == "input"
                        && x["inner_field"] == "ticket"
                        && x["outer_field"] == "ticket"
                        && x["inner_type"] == "int"
                        && x["outer_type"] == "int"),
                "{call}"
            );
        }
        let plan = parse_config(&request.root.text)
            .unwrap()
            .compile(&CompileContext::new(&scratch.0))
            .unwrap();
        let (_, body) = klinx_core::composition_scope::resolve(&plan, &["clean"]).unwrap();
        let seed = &body.body_rows["names"];
        assert!(matches!(seed.lookup("ticket"), ColumnLookup::Unknown));
        assert_eq!(carried_input_fields(body, "clean", "names").count(), 1);
        assert_eq!(carried_input_fields(body, "other", "names").count(), 0);
        let mut changed = body.clone();
        changed.body_rows.remove("names");
        assert_eq!(carried_input_fields(&changed, "clean", "names").count(), 0);
    }

    fn serial_calls() -> Request {
        let mut request = sample();
        request.root.text = request.root.text.replace(
            "  - type: sink",
            "  - type: composition\n    name: again\n    input: clean\n    use: ./compositions/clean_names.comp.yaml\n    inputs: {names: clean}\n  - type: sink",
        ).replace("name: cleaned_people\n    input: clean", "name: cleaned_people\n    input: again");
        request
    }

    #[test]
    fn bindings_expose_declarations_without_values_or_invented_evidence() {
        let mut request = sample();
        request.root.text = request.root.text.replace(
            "name: customer_clean",
            "name: customer_clean\n  vars:\n    title: {type: string, default: private_fixture}",
        );
        let result = evaluate(request, &directory().0).unwrap();
        assert_eq!(
            result["pipeline_variables"],
            json!([{"name":"title","type":"string"}])
        );
        assert!(!result.to_string().contains("private_fixture"));
        assert_eq!(result["variable_lineage"]["reads"], json!([]));
        assert_eq!(result["variable_lineage"]["impacts"], json!([]));
    }

    fn two_outputs(mut request: Request, reversed: bool) -> Request {
        let outputs = if reversed {
            "archive: archive_names\n    cleaned: normalize_names"
        } else {
            "cleaned: normalize_names\n    archive: archive_names"
        };
        request.contracts[0].text = request.contracts[0]
            .text
            .replace("cleaned: normalize_names", outputs)
            + r#"  - type: transform
    name: archive_names
    input: names
    config:
      cxl: |
        emit full_name = last_name.trim()
        emit archive_only = first_name.trim()
"#;
        request
    }

    #[test]
    fn plain_consumer_tracks_bound_output_even_with_identical_field_names() {
        for reversed in [false, true] {
            let port = if reversed { "archive" } else { "cleaned" };
            let stage = if reversed {
                "archive_names"
            } else {
                "normalize_names"
            };
            for (request, index, direct) in [
                (sample(), 0, false),
                (nested_sample(), 1, false),
                (serial_calls(), 0, true),
            ] {
                let result = evaluate(two_outputs(request, reversed), &directory().0).unwrap();
                let call = &result["calls"][index];
                assert_eq!(call["default_output"], port);
                assert_eq!(call["outputs"][0]["port"], "archive");
                if direct {
                    let incoming = &result["calls"][1]["incoming_calls"];
                    let last = if reversed { "archive_only" } else { "name_key" };
                    assert_name_links(incoming.as_array().unwrap(), last);
                    assert!(
                        incoming
                            .as_array()
                            .unwrap()
                            .iter()
                            .all(|l| l["from_port"] == port && l["from_stage"] == stage)
                    );
                } else {
                    let exits: Vec<_> = call["crossings"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .filter(|c| c["direction"] == "output")
                        .collect();
                    assert!(
                        exits.iter().any(|c| c["inner_field"] == "full_name"),
                        "{call}"
                    );
                    assert!(
                        exits
                            .iter()
                            .all(|c| c["port"] == port && c["inner_stage"] == stage)
                    );
                }
            }
        }
    }

    fn add_archive(text: &mut String, terminal: &str, input: &str, field: &str, reversed: bool) {
        let port = format!("result: {terminal}");
        let outputs = if reversed {
            format!("archive: archived\n    {port}")
        } else {
            format!("{port}\n    archive: archived")
        };
        let expression = if field == "names_count" {
            "first_name.length()"
        } else {
            "first_name"
        };
        *text = text.replace(&port, &outputs);
        text.push_str(&format!(
            "  - type: transform\n    name: archived\n    input: {input}\n    config:\n      cxl: |\n        emit {field} = {expression}\n"
        ));
    }

    fn enclosing_cull() -> Request {
        let mut request = nested_sample();
        let wrapper = &mut request.contracts[1].text;
        wrapper.truncate(wrapper.find("  - type: transform").unwrap());
        wrapper.push_str(
            r#"  - type: cull
    name: finish
    input: nested
    config:
      partition_by: [name_key]
      removed_to: excluded
      rules:
        - name: skip_group
          drop_group_when: "sum(if full_name == 'Joe' then 1 else 0) > 0"
"#,
        );
        request
    }

    fn enclosing_envelope() -> Request {
        let mut request = nested_sample();
        let wrapper = &mut request.contracts[1].text;
        wrapper.truncate(wrapper.find("  - type: transform").unwrap());
        wrapper.push_str("  - type: envelope\n    name: finish\n    body: nested\n    config: {strategy: preserve}\n");
        request
    }

    #[test]
    fn sibling_input_uses_only_verified_envelope_body_fields() {
        for ambiguous in [false, true] {
            let mut request = enclosing_envelope();
            if ambiguous {
                let leaf = &mut request.contracts[0].text;
                *leaf = leaf.replace(
                    "cleaned: normalize_names",
                    "cleaned: normalize_names\n    other: normalize_names",
                );
            }
            let outer = &mut request.contracts[1].text;
            *outer = outer.replace("result: finish", "result: final_step");
            outer.push_str(
                r#"  - type: composition
    name: again
    input: finish
    use: ./clean_names.comp.yaml
    inputs: {names: finish}
  - type: transform
    name: final_step
    input: again
    config:
      cxl: |
        emit label = full_name.trim()
"#,
            );
            let result = evaluate(request, &directory().0).unwrap();
            let calls = result["calls"].as_array().unwrap();
            assert_eq!(calls[1]["chain"], json!(["clean", "nested"]));
            assert_eq!(calls[2]["chain"], json!(["clean", "again"]));
            let inputs = calls[2]["crossings"]
                .as_array()
                .unwrap()
                .iter()
                .filter(|c| c["direction"] == "input")
                .collect::<Vec<_>>();
            assert_eq!(inputs.len(), if ambiguous { 0 } else { 4 });
            if !ambiguous {
                for name in ["first_name", "last_name", "full_name", "name_key"] {
                    assert!(
                        inputs
                            .iter()
                            .any(|c| c["outer_stage"] == "finish" && c["inner_field"] == name)
                    );
                }
            }
        }
    }

    #[test]
    fn multiple_outputs_require_proven_child_values() {
        for mut request in [enclosing_reshape(), enclosing_envelope(), enclosing_cull()] {
            add_archive(
                &mut request.contracts[1].text,
                "finish",
                "names",
                "full_name",
                false,
            );
            let leaf = &mut request.contracts[0].text;
            *leaf = leaf.replace(
                "cleaned: normalize_names",
                "cleaned: normalize_names\n    other: normalize_names",
            );
            let result = evaluate(request, &directory().0).unwrap();
            let call = &result["calls"][0];
            assert_eq!(call["default_output"], "result");
            assert!(
                call["crossings"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .all(|c| c["direction"] != "output"),
                "{call}"
            );
        }
    }

    #[test]
    fn multiple_outputs_bind_siblings_only_to_distinct_terminals() {
        for mut request in [enclosing_reshape(), enclosing_envelope(), enclosing_cull()] {
            request.root.text = serial_calls().root.text.replacen(
                "use: ./compositions/clean_names.comp.yaml",
                "use: ./compositions/outer.comp.yaml",
                1,
            );
            add_archive(
                &mut request.contracts[1].text,
                "finish",
                "names",
                "full_name",
                false,
            );
            let result = evaluate(request.clone(), &directory().0).unwrap();
            let link = |value: &Value| {
                value["calls"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .find(|c| c["chain"] == json!(["again"]))
                    .unwrap()["incoming_calls"]
                    .clone()
            };
            let incoming = link(&result);
            let edges = incoming.as_array().unwrap();
            assert_name_links(edges, "name_key");
            assert!(
                edges
                    .iter()
                    .all(|e| e["from_port"] == "result" && e["from_stage"] == "finish")
            );
            let body = &mut request.contracts[1].text;
            *body = body.replace("archive: archived", "archive: finish");
            let ambiguous = evaluate(request, &directory().0).unwrap();
            assert!(ambiguous["calls"][0].get("default_output").is_none());
            assert!(link(&ambiguous).is_null());
        }
    }

    #[test]
    fn multiple_outputs_select_the_checked_value_terminal_in_declaration_order() {
        for (request, index, terminal, input, field) in [
            (enclosing_reshape(), 1, "finish", "names", "full_name"),
            (enclosing_envelope(), 1, "finish", "names", "full_name"),
            (enclosing_cull(), 1, "finish", "names", "full_name"),
            (joined_inputs(), 0, "joined", "left", "first_name"),
            (merged_parent(), 1, "finish", "names", "full_name"),
            (counted_parent(), 1, "finish", "names", "names_count"),
        ] {
            for reversed in [false, true] {
                let mut request = request.clone();
                add_archive(
                    &mut request.contracts[index].text,
                    terminal,
                    input,
                    field,
                    reversed,
                );
                let (port, stage) = if reversed {
                    ("archive", "archived")
                } else {
                    ("result", terminal)
                };
                let result = evaluate(request, &directory().0).unwrap();
                let call = &result["calls"][0];
                assert_eq!(call["default_output"], port, "{call}");
                assert_eq!(call["outputs"][0]["port"], "archive");
                let exits = call["crossings"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .filter(|c| c["direction"] == "output")
                    .collect::<Vec<_>>();
                assert!(exits.iter().any(|c| c["inner_field"] == field), "{call}");
                assert!(
                    exits
                        .iter()
                        .all(|c| c["inner_stage"] == stage && c["port"] == port),
                    "{call}"
                );
                if field == "names_count" && !reversed {
                    assert_eq!(exits.len(), 1, "{call}");
                }
            }
        }
    }

    #[test]
    fn default_join_rejects_an_unverified_expression_across_root_and_nested_calls() {
        for (mut request, index) in [(joined_inputs(), 0), (nested_joins(), 1)] {
            let text = &mut request.contracts[0].text;
            add_archive(text, "joined", "right", "first_name", false);
            text.push_str("        emit fixed = first_name.trim()\n");
            *text = text.replace(
                "emit first_name = l.first_name",
                "emit first_name = l.first_name\n        emit fixed = \"constant\".trim()",
            );
            let result = evaluate(request, &directory().0).unwrap();
            let call = &result["calls"][index];
            assert_eq!(call["default_output"], "result");
            let exits = call["crossings"]
                .as_array()
                .unwrap()
                .iter()
                .filter(|c| c["direction"] == "output")
                .collect::<Vec<_>>();
            assert_eq!(exits.len(), if index == 0 { 1 } else { 2 }, "{call}");
            assert!(exits.iter().all(|c| c["inner_stage"] == "joined"
                && c["inner_field"] == "first_name"
                && c["port"] == "result"));
            if index == 1 {
                assert!(
                    exits
                        .iter()
                        .any(|c| c["outer_field"] == "label" && c["kind"] == "derive")
                );
                assert!(
                    exits
                        .iter()
                        .any(|c| c["outer_field"] == "first_name" && c["kind"] == "access")
                );
            }
        }
    }

    #[test]
    fn mismatched_terminal_and_schema_order_cannot_prove_an_exit() {
        let request = two_outputs(sample(), false);
        let scratch = directory();
        evaluate(request.clone(), &scratch.0).unwrap();
        let plan = parse_config(&request.root.text)
            .unwrap()
            .compile(&CompileContext::new(&scratch.0))
            .unwrap();
        let (_, body) = klinx_core::composition_scope::resolve(&plan, &["clean"]).unwrap();
        let (scope, _) = derive_checked_body_scope(body);
        let mut changed = body.clone();
        changed.output_port_rows.swap_indices(0, 1);
        assert!(crossings::caller_port(&changed, &scope).is_none());
    }

    #[test]
    fn direct_calls_bind_the_selected_port_and_only_its_typed_rows() {
        let result = evaluate(serial_calls(), &directory().0).unwrap();
        let incoming = &result["calls"][1]["incoming_calls"];
        assert_eq!(
            incoming,
            &json!(
                ["first_name", "last_name", "full_name", "name_key"].map(|field| json!({
                  "from_call":"clean","from_port":"cleaned","from_stage":"normalize_names",
                  "to_port":"names","field":field,"type":"string"
                }))
            )
        );
        assert!(result["calls"][0].get("incoming_calls").is_none());
    }

    #[test]
    fn direct_calls_omit_ambiguous_output_even_for_a_shared_terminal() {
        let mut request = serial_calls();
        request.contracts[0].text = request.contracts[0].text.replace(
            "cleaned: normalize_names",
            "cleaned: normalize_names\n    other: normalize_names",
        );
        let result = evaluate(request, &directory().0).unwrap();
        assert!(result["calls"][1].get("incoming_calls").is_none());
    }

    #[test]
    fn direct_calls_are_local_to_a_nested_parent() {
        let mut request = nested_sample();
        request.contracts[1].text = request.contracts[1].text.replace(
            "  - type: transform\n    name: finish\n    input: nested",
            r#"  - type: composition
    name: again
    input: nested
    use: ./clean_names.comp.yaml
    inputs: {names: nested}
  - type: transform
    name: finish
    input: again"#,
        );
        let result = evaluate(request, &directory().0).unwrap();
        let again = &result["calls"][2];
        assert_eq!(again["chain"], json!(["clean", "again"]));
        let incoming = again["incoming_calls"].as_array().unwrap();
        assert_name_links(incoming, "name_key");
        assert!(incoming.iter().all(|v| v["from_call"] == "nested"));
    }

    #[test]
    fn composition_drafts_bind_only_in_private_tree() {
        let mut request = sample();
        request.contracts[0].text = request.contracts[0]
            .text
            .replace("cleaned: normalize_names", "cleaned: finish");
        request.contracts[0].text.push_str("\n  - type: transform\n    name: finish\n    input: normalize_names\n    config:\n      cxl: |\n        emit label = full_name.trim()\n");
        let scratch = directory();
        let path = scratch.0.clone();
        let result = evaluate(request.clone(), &path).unwrap();
        assert_eq!(result["calls"][0]["chain"], json!(["clean"]));
        assert_eq!(
            result["calls"][0]["outputs"],
            json!([{"port":"cleaned","stage":"finish"}])
        );
        assert!(result["calls"][0]["links"].as_array().unwrap().contains(&json!({"from_stage":"normalize_names","from_field":"full_name","to_stage":"finish","to_field":"label","kind":"derive","from_type":"string","to_type":"string"})));
        assert_eq!(result["sources"][1]["draft_revision"], "edited");
        drop(scratch);
        assert!(!path.exists());
        request.contracts[0].text.push_str("# edit\n");
        let next = evaluate(request, &directory().0).unwrap();
        assert_eq!(result["calls"], next["calls"]);
        assert_eq!(result["sources"][0], next["sources"][0]);
        assert_ne!(result["sources"][1], next["sources"][1]);
    }
    fn nested_sample() -> Request {
        let mut request = sample();
        request.root.text = request
            .root
            .text
            .replace("clean_names.comp.yaml", "outer.comp.yaml");
        request.contracts.push(draft(
            "dir/compositions/outer.comp.yaml",
            r#"_compose:
  name: outer
  inputs:
    names:
      schema:
        - { name: first_name, type: string }
        - { name: last_name, type: string }
  outputs:
    result: finish
  config_schema: {}
nodes:
  - type: composition
    name: nested
    input: names
    use: ./clean_names.comp.yaml
    inputs:
      names: names
  - type: transform
    name: finish
    input: nested
    config:
      cxl: |
        emit label = full_name.trim()
"#,
        ));
        request
    }

    fn enclosing_reshape() -> Request {
        let mut request = nested_sample();
        let body = &mut request.contracts[1].text;
        body.truncate(body.find("  - type: transform").unwrap());
        body.push_str(
            r#"  - type: reshape
    name: finish
    input: nested
    config:
      partition_by: [name_key]
      rules:
        - name: adjust
          when: "first_name == 'unknown'"
          mutate:
            set:
              full_name: name_key.trim()
"#,
        );
        request
    }

    #[test]
    fn enclosing_reshape_feeds_sibling_from_checked_child_results() {
        let mut request = reshape_terminal(enclosing_reshape());
        request.root.text = serial_calls().root.text.replacen(
            "use: ./compositions/clean_names.comp.yaml",
            "use: ./compositions/outer.comp.yaml",
            1,
        );
        let result = evaluate(request, &directory().0).unwrap();
        let again = result["calls"]
            .as_array()
            .unwrap()
            .iter()
            .find(|call| call["chain"] == json!(["again"]))
            .unwrap();
        for name in ["first_name", "last_name"] {
            assert!(
                again["incoming_calls"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|edge| edge["field"] == name
                        && edge["from_call"] == "clean"
                        && edge["from_stage"] == "finish")
            );
        }
    }

    #[test]
    fn enclosing_reshape_does_not_inherit_unverified_child_fields() {
        let request = reshape_terminal(enclosing_reshape());
        let scratch = directory();
        evaluate(request.clone(), &scratch.0).unwrap();
        let plan = parse_config(&request.root.text)
            .unwrap()
            .compile(&CompileContext::new(&scratch.0))
            .unwrap();
        let (_, parent) = klinx_core::composition_scope::resolve(&plan, &["clean"]).unwrap();
        let (id, child) =
            klinx_core::composition_scope::resolve(&plan, &["clean", "nested"]).unwrap();
        let (mut outer, _) = derive_checked_body_scope(parent);
        let (mut inner, _) = derive_checked_body_scope(child);
        let terminal = inner.output_port_to_slot["cleaned"];
        inner
            .view
            .field_edges
            .retain(|edge| edge.to_node != terminal || edge.to_field != "first_name");
        let edges = crossings::nested(parent, &outer, "nested", id, child, &inner);
        let values = crossings::nested_value_destinations(&outer, &edges);
        outer.nested_value_fields.extend(values);
        let output = crossings::terminal_rows(&outer, outer.output_port_to_slot["result"]);
        assert!(output("first_name").is_none());
        assert!(output("last_name").is_some());
        assert!(output("full_name").is_some());
    }

    #[test]
    fn nested_result_feeds_enclosing_reshape() {
        let request = enclosing_reshape();
        let result = evaluate(request, &directory().0).unwrap();
        let calls = result["calls"].as_array().unwrap();
        let exits = |idx: usize| {
            calls[idx]["crossings"]
                .as_array()
                .unwrap()
                .iter()
                .filter(|c| c["direction"] == "output")
                .collect::<Vec<_>>()
        };
        assert_eq!((exits(1).len(), exits(0).len()), (5, 4), "{result}");
        assert!(exits(1).iter().any(|c| c["kind"] == "possible_derive"
            && c["inner_field"] == "name_key"
            && c["outer_field"] == "full_name"));
        assert!(exits(1).iter().any(|c| c["kind"] == "possible_copy"
            && c["inner_field"] == "full_name"
            && c["outer_field"] == "full_name"));
        assert!(exits(0).iter().all(|c| c["kind"] == "copy"));
    }

    fn caller_reshape(expr: &str) -> Request {
        let mut request = sample();
        request.root.text = request
            .root
            .text
            .replace(
                "    input: clean\n    config:",
                "    input: adjust\n    config:",
            )
            .replace(
                "  - type: sink",
                &format!(
                    r#"  - type: reshape
    name: adjust
    input: clean
    config:
      partition_by: [name_key]
      rules:
        - name: change
          when: "name_key == 'x'"
          mutate:
            set:
              full_name: "{expr}"
  - type: sink"#
                ),
            );
        request
    }

    #[test]
    fn a_window_in_the_caller_keeps_the_values_it_reads_linked() {
        let mut request = sample();
        let sink = "    input: clean\n    config:";
        request.root.text = request
            .root
            .text
            .replace(sink, "    input: ranked\n    config:")
            .replace(
                "  - type: sink",
                r#"  - type: transform
    name: ranked
    input: clean
    config:
      analytic_window: {group_by: [name_key], sort_by: [{field: last_name}]}
      cxl: |
        emit before = $window.lag(1).full_name ?? full_name
        emit alike = $window.count()
  - type: sink"#,
            );
        let result = evaluate(request, &directory().0).unwrap();
        let exits: Vec<_> = result["calls"][0]["crossings"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|c| c["outer_stage"] == "ranked")
            .map(|c| ["inner_field", "outer_field", "kind"].map(|part| c[part].as_str().unwrap()))
            .collect();
        assert!(
            exits.contains(&["full_name", "before", "derive"]),
            "{exits:?}"
        );
        assert!(exits.iter().all(|[_, to, _]| *to != "alike"), "{exits:?}");
    }

    #[test]
    fn caller_reshape_rejects_disagreement_on_original_row_type() {
        let request = caller_reshape("name_key.trim()");
        let scratch = directory();
        evaluate(request.clone(), &scratch.0).unwrap();
        let plan = parse_config(&request.root.text)
            .unwrap()
            .compile(&CompileContext::new(&scratch.0))
            .unwrap();
        let (_, body) = klinx_core::composition_scope::resolve(&plan, &["clean"]).unwrap();
        let (mut scope, _) = derive_checked_body_scope(body);
        let root = derive_call_site_view(&plan);
        let routes = crossings::routes(&plan, &root);
        let exit = scope.output_port_to_slot["cleaned"];
        let field = scope.view.stages[exit]
            .fields
            .iter_mut()
            .find(|f| f.name == "name_key")
            .unwrap();
        field.ty = Some("int".into());
        let edges = crossings::collect(&root, &routes, &["clean".into()], body, &scope);
        let json = json!(edges);
        let outputs = json
            .as_array()
            .unwrap()
            .iter()
            .filter(|e| e["direction"] == "output")
            .collect::<Vec<_>>();
        assert_eq!(outputs.len(), 3);
        assert!(outputs.iter().all(|e| e["inner_field"] != "name_key"));
    }

    #[test]
    fn caller_reshape_distinguishes_original_values_writes_and_guards() {
        for (expr, calculated) in [("name_key.trim()", true), ("'unknown'", false)] {
            let request = caller_reshape(expr);
            let result = evaluate(request, &directory().0).unwrap();
            let call = &result["calls"][0];
            let exits: Vec<_> = call["crossings"]
                .as_array()
                .unwrap()
                .iter()
                .filter(|c| c["direction"] == "output")
                .collect();
            assert_eq!(exits.len(), 4 + usize::from(calculated), "{call}");
            for (source, target, kind) in [
                ("full_name", "full_name", "possible_copy"),
                ("first_name", "first_name", "copy"),
                ("last_name", "last_name", "copy"),
                ("name_key", "name_key", "copy"),
                ("name_key", "full_name", "possible_derive"),
            ] {
                assert_eq!(
                    exits.iter().any(|c| c["outer_stage"] == "adjust"
                        && c["inner_field"] == source
                        && c["outer_field"] == target
                        && c["kind"] == kind),
                    kind != "possible_derive" || calculated,
                    "{call}"
                );
            }
            let reads = call["downstream"].as_array().unwrap();
            assert_eq!(reads.len(), 4, "{call}");
            for field in ["name_key", "full_name", "first_name", "last_name"] {
                assert!(reads.iter().any(|l| l["from_stage"] == "adjust"
                    && l["to_stage"] == "cleaned_people"
                    && l["from_field"] == field
                    && l["to_field"] == field
                    && l["kind"] == "copy"));
            }
        }
    }

    #[test]
    fn conditional_input_does_not_erase_the_exact_next_body_copy() {
        let mut request = sample();
        let contract = &mut request.contracts[0].text;
        *contract = contract.replace("cleaned: normalize_names", "cleaned: frame");
        contract.push_str(
            r#"
  - type: reshape
    name: adjust
    input: normalize_names
    config:
      partition_by: [name_key]
      rules:
        - name: change
          when: "name_key == 'x'"
          mutate:
            set:
              full_name: "'unknown'"
  - type: envelope
    name: frame
    body: adjust
    config: {strategy: preserve}
"#,
        );
        let result = evaluate(request, &directory().0).unwrap();
        let call = &result["calls"][0];
        let links = call["links"].as_array().unwrap();
        let incoming: Vec<_> = links
            .iter()
            .filter(|l| l["to_stage"] == "adjust" && l["to_field"] == "full_name")
            .collect();
        assert_eq!(incoming.len(), 1);
        assert_eq!(incoming[0]["kind"], "possible_copy");
        assert_eq!(incoming[0]["from_field"], "full_name");
        assert!(links.iter().any(|l| l["from_stage"] == "adjust"
            && l["to_stage"] == "frame"
            && l["to_field"] == "full_name"
            && l["kind"] == "copy"));
        assert!(
            call["crossings"]
                .as_array()
                .unwrap()
                .iter()
                .any(|c| c["direction"] == "output"
                    && c["inner_stage"] == "frame"
                    && c["inner_field"] == "full_name")
        );
    }

    #[test]
    fn envelope_crossings_distinguish_body_and_header_at_both_depths() {
        for header_only in [false, true] {
            let mut request = nested_sample();
            let (body, header) = if header_only {
                ("names", "nested")
            } else {
                ("nested", "names")
            };
            let outer = &mut request.contracts[1].text;
            outer.truncate(outer.find("  - type: transform").unwrap());
            outer.push_str(&format!("  - type: envelope\n    name: finish\n    body: {body}\n    header: {header}\n    config: {{strategy: preserve}}\n"));
            let (body, header) = if header_only {
                ("people", "clean")
            } else {
                ("clean", "people")
            };
            request.root.text = request.root.text.replace("input: clean\n", "input: framed\n")
                .replace("  - type: sink", &format!("  - type: envelope\n    name: framed\n    body: {body}\n    header: {header}\n    config: {{strategy: preserve}}\n  - type: sink"));
            let result = evaluate(request, &directory().0).unwrap();
            for (index, destination) in [(0, "framed"), (1, "finish")] {
                let outputs: Vec<_> = result["calls"][index]["crossings"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .filter(|c| c["direction"] == "output")
                    .collect();
                if header_only {
                    assert!(outputs.is_empty(), "{outputs:?}");
                } else {
                    assert!(
                        outputs.iter().any(|c| c["outer_field"] == "full_name"),
                        "{outputs:?}"
                    );
                    assert!(outputs.iter().all(|c| c["kind"] == "copy"
                        && c["outer_stage"] == destination
                        && c["outer_field"] == c["inner_field"]
                        && c["outer_type"] == c["inner_type"]));
                }
            }
        }
    }

    fn merged_parent() -> Request {
        let mut request = nested_sample();
        let text = &mut request.contracts[1].text;
        text.truncate(text.find("  - type: transform").unwrap());
        text.push_str(
            r#"  - type: composition
    name: again
    input: names
    use: ./clean_names.comp.yaml
    inputs: {names: names}
  - type: composition
    name: unrelated
    input: names
    use: ./clean_names.comp.yaml
    inputs: {names: names}
  - type: merge
    name: finish
    inputs: [nested, again]
    config: {mode: concat}
"#,
        );
        request
    }

    #[test]
    fn nested_merge_preserves_distinct_call_instances() {
        let result = evaluate(merged_parent(), &directory().0).unwrap();
        for call in result["calls"].as_array().unwrap() {
            let exit = call["crossings"].as_array().unwrap().iter().any(|l| {
                l["direction"] == "output"
                    && l["inner_field"] == "full_name"
                    && l["outer_field"] == "full_name"
                    && l["kind"] == "copy"
            });
            assert_eq!(exit, call["chain"][1] != "unrelated", "{call}");
        }
    }

    #[test]
    fn nested_merge_requires_matching_order_and_data_edges() {
        let request = merged_parent();
        let scratch = directory();
        evaluate(request.clone(), &scratch.0).unwrap();
        let plan = parse_config(&request.root.text)
            .unwrap()
            .compile(&CompileContext::new(&scratch.0))
            .unwrap();
        let (_, body) = klinx_core::composition_scope::resolve(&plan, &["clean"]).unwrap();
        for mode in 0..3 {
            let mut changed = body.clone();
            let finish = changed.name_to_idx["finish"];
            let graph = &mut changed.graph;
            let idx = graph
                .edge_indices()
                .find(|&e| graph.edge_endpoints(e).unwrap().1 == finish)
                .unwrap();
            match mode {
                0 => changed.node_input_refs.get_mut("finish").unwrap().reverse(),
                1 => graph[idx].producer_port = Some("unknown".into()),
                _ => {
                    graph.remove_edge(idx);
                }
            }
            let (scope, _) = derive_checked_body_scope(&changed);
            let slot = scope.output_port_to_slot["result"];
            assert!(
                !scope
                    .view
                    .field_edges
                    .iter()
                    .any(|edge| edge.to_node == slot)
            );
            assert!(crossings::row(&scope.view.stages[slot], "full_name").is_none());
        }
    }

    #[test]
    fn nested_merge_preserves_branch_ports_through_a_chain() {
        let mut request = merged_parent();
        let text = &mut request.contracts[1].text;
        text.truncate(text.find("  - type: merge").unwrap());
        text.push_str(
            r#"  - type: route
    name: choose
    input: nested
    config:
      mode: exclusive
      conditions:
        selected: 'name_key == "amy_lee"'
      default: remaining
  - type: merge
    name: gathered
    inputs: [choose.selected, choose.remaining]
    config: {mode: concat}
  - type: merge
    name: finish
    inputs: [gathered, again]
    config: {mode: concat}
"#,
        );
        let result = evaluate(request, &directory().0).unwrap();
        let links = result["calls"][0]["links"].as_array().unwrap();
        for port in ["selected", "remaining"] {
            assert!(
                links.iter().any(|l| l["from_port"] == port
                    && l["to_stage"] == "gathered"
                    && l["from_field"] == "full_name"
                    && l["kind"] == "copy"),
                "{links:?}"
            );
        }
        assert!(links.iter().any(|l| l["from_stage"] == "gathered"
            && l["to_stage"] == "finish"
            && l["from_field"] == "full_name"));
    }

    #[test]
    fn caller_merge_can_feed_a_second_checked_merge() {
        let mut request = merged_calls(false);
        request.root.text = request
            .root
            .text
            .replace(
                "  - type: sink",
                r#"  - type: merge
    name: finish
    inputs: [gathered, again]
    config: {mode: concat}
  - type: sink"#,
            )
            .replace("input: gathered", "input: finish");
        let result = evaluate(request, &directory().0).unwrap();
        let links = result["calls"][0]["downstream"].as_array().unwrap();
        assert!(links.iter().any(|l| l["from_stage"] == "gathered"
            && l["to_stage"] == "finish"
            && l["from_field"] == "full_name"));
        assert!(links.iter().any(|l| l["from_stage"] == "finish"
            && l["to_stage"] == "cleaned_people"
            && l["from_field"] == "full_name"));
    }

    #[test]
    fn nested_merge_named_input_checks_concrete_and_any_types() {
        let request = nested_sample();
        let scratch = directory();
        evaluate(request.clone(), &scratch.0).unwrap();
        let plan = parse_config(&request.root.text)
            .unwrap()
            .compile(&CompileContext::new(&scratch.0))
            .unwrap();
        let (_, body) = klinx_core::composition_scope::resolve(&plan, &["clean"]).unwrap();
        let (id, child) =
            klinx_core::composition_scope::resolve(&plan, &["clean", "nested"]).unwrap();
        let (mut scope, _) = derive_checked_body_scope(body);
        let (child_scope, _) = derive_checked_body_scope(child);
        let root = derive_call_site_view(&plan);
        let routes = crossings::routes(&plan, &root);
        for (ty, valid) in [
            (Some("string"), true),
            (Some("any"), true),
            (Some("int"), false),
            (None, false),
        ] {
            scope.view.stages[scope.input_port_to_slot["names"]]
                .fields
                .iter_mut()
                .find(|f| f.name == "first_name")
                .unwrap()
                .ty = ty.map(str::to_owned);
            for edges in [
                crossings::collect(&root, &routes, &["clean".into()], body, &scope),
                crossings::nested(body, &scope, "nested", id, child, &child_scope),
            ] {
                let json = serde_json::to_value(edges).unwrap();
                let contains = |field: &str| {
                    json.as_array()
                        .unwrap()
                        .iter()
                        .any(|e| e["direction"] == "input" && e["inner_field"] == field)
                };
                assert_eq!(contains("first_name"), valid);
                assert!(contains("last_name"));
            }
        }
    }

    fn cull_terminal(mut request: Request) -> Request {
        let inner = &mut request.contracts[0].text;
        *inner = inner.replace("cleaned: normalize_names", "cleaned: screen");
        inner.push_str(
            r#"
  - type: cull
    name: screen
    input: normalize_names
    config:
      partition_by: [name_key]
      removed_to: excluded
      rules:
        - name: skip_group
          drop_group_when: "sum(if full_name == 'Joe' then 1 else 0) > 0"
"#,
        );
        request
    }

    #[test]
    fn cull_terminal_preserves_kept_values_across_call_boundaries() {
        for (request, stage, field) in [
            (sample(), "cleaned_people", "first_name"),
            (nested_sample(), "finish", "full_name"),
        ] {
            let result = evaluate(cull_terminal(request), &directory().0).unwrap();
            let call = result["calls"]
                .as_array()
                .unwrap()
                .iter()
                .find(|c| c["outputs"][0]["stage"] == "screen")
                .unwrap();
            assert!(
                call["crossings"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|c| c["direction"] == "output"
                        && c["inner_stage"] == "screen"
                        && c["inner_field"] == field
                        && c["outer_stage"] == stage
                        && c["kind"] == if stage == "finish" { "derive" } else { "copy" }),
                "{call}"
            );
        }
        let result = evaluate(cull_terminal(serial_calls()), &directory().0).unwrap();
        let again = result["calls"]
            .as_array()
            .unwrap()
            .iter()
            .find(|c| c["chain"] == json!(["again"]))
            .unwrap();
        let incoming = again["incoming_calls"].as_array().unwrap();
        assert_name_links(incoming, "name_key");
        for field in ["first_name", "last_name", "full_name", "name_key"] {
            assert!(incoming.iter().any(|l| l["from_stage"] == "screen"
                && l["from_call"] == "clean"
                && l["field"] == field
                && l["type"] == "string"));
        }
    }

    #[test]
    fn cull_terminal_requires_kept_output_and_each_original_copy() {
        let request = cull_terminal(sample());
        let scratch = directory();
        evaluate(request.clone(), &scratch.0).unwrap();
        let plan = parse_config(&request.root.text)
            .unwrap()
            .compile(&CompileContext::new(&scratch.0))
            .unwrap();
        let (_, body) = klinx_core::composition_scope::resolve(&plan, &["clean"]).unwrap();
        let (mut scope, _) = derive_checked_body_scope(body);
        for (port, reference, allowed) in [
            ("cleaned", "screen.excluded", false),
            ("other", "screen", false),
            ("cleaned", "screen.main", true),
            ("cleaned", "screen", true),
        ] {
            scope.first_output = Some((port.into(), reference.into()));
            assert_eq!(crossings::caller_port(body, &scope).is_some(), allowed);
        }
        let terminal = scope.output_port_to_slot["cleaned"];
        scope.view.field_edges.retain(|edge| {
            edge.to_node != terminal
                || edge.to_field != "full_name"
                || edge.kind == klinx_core::pipeline_view::FieldEdgeKind::Filter
        });
        let output = crossings::terminal_rows(&scope, terminal);
        assert!(output("full_name").is_none());
        assert!(output("last_name").is_some());
    }

    fn reshape_terminal(mut request: Request) -> Request {
        let inner = &mut request.contracts[0].text;
        *inner = inner.replace("cleaned: normalize_names", "cleaned: adjust");
        inner.push_str(
            r#"
  - type: reshape
    name: adjust
    input: normalize_names
    config:
      partition_by: [name_key]
      rules:
        - name: revise
          when: "name_key == 'unknown'"
          mutate:
            set:
              first_name: "last_name.trim()"
              full_name: "'anonymous'"
"#,
        );
        request
    }

    #[test]
    fn history_scopes_rule_expressions_to_each_call_without_exposing_source() {
        let request = reshape_terminal(serial_calls());
        let live = evaluate(request.clone(), &directory().0).unwrap();
        assert!(live["calls"][0].get("rule_expressions").is_none());
        let snapshot = |request| evaluate_scoped(request, &directory().0, Some(&[5; 32])).unwrap();
        let base = snapshot(request.clone());
        let mut edited = request;
        edited.contracts[0].text = edited.contracts[0].text.replace("anonymous", "hidden");
        let draft = snapshot(edited);
        let first = &base["calls"][0]["rule_expressions"];
        let second = &base["calls"][1]["rule_expressions"];
        assert!(first["scope"].is_string() && second["scope"].is_string());
        assert_ne!(first["scope"], second["scope"]);
        for i in 0..2 {
            let before = &base["calls"][i]["rule_expressions"];
            let after = &draft["calls"][i]["rule_expressions"];
            assert_eq!(before["scope"], after["scope"]);
            let left = &before["stages"]["adjust"][0];
            let right = &after["stages"]["adjust"][0];
            assert_eq!(left["condition"], right["condition"]);
            assert_eq!(left["mutate"]["first_name"], right["mutate"]["first_name"]);
            assert_ne!(left["mutate"]["full_name"], right["mutate"]["full_name"]);
            assert!(!before.to_string().contains("anonymous"));
            assert!(!after.to_string().contains("hidden"));
        }
    }

    #[test]
    fn reshape_audit_columns_are_counted_once_in_each_nested_body() {
        let mut request = reshape_terminal(nested_sample());
        let text = &mut request.contracts[0].text;
        let (_, stage) = text.split_once("  - type: reshape").unwrap();
        let repeated = stage
            .replace("name: adjust", "name: repeat")
            .replace("input: normalize_names", "input: adjust");
        *text =
            text.replace("cleaned: adjust", "cleaned: repeat") + "  - type: reshape" + &repeated;
        let result = evaluate(request, &directory().0).unwrap();
        let calls = result["calls"].as_array().unwrap();
        let child = calls
            .iter()
            .find(|c| c["chain"].as_array().unwrap().len() == 2)
            .unwrap();
        assert_eq!(
            child["audit_added"],
            json!({"adjust":["$meta.synthetic","$meta.synthesized_by","$meta.mutated_by"], "repeat":[]})
        );
        assert!(
            calls
                .iter()
                .filter(|c| c["chain"].as_array().unwrap().len() == 1)
                .all(|c| c.get("audit_added").is_none())
        );
    }

    #[test]
    fn reshape_terminal_carries_the_result_to_each_consumer() {
        for (request, stage, field) in [
            (sample(), "cleaned_people", "first_name"),
            (nested_sample(), "finish", "full_name"),
        ] {
            let result = evaluate(reshape_terminal(request), &directory().0).unwrap();
            let call = result["calls"]
                .as_array()
                .unwrap()
                .iter()
                .find(|c| c["outputs"][0]["stage"] == "adjust")
                .unwrap();
            assert_eq!(call["rule_effects"]["adjust"][0]["name"], "revise");
            let effects = call["rule_effects"]["adjust"][0]["mutate"]
                .as_array()
                .unwrap();
            assert_eq!(effects.len(), 2);
            assert!(
                effects.contains(&json!("first_name")) && effects.contains(&json!("full_name"))
            );
            assert!(!call["rule_effects"].to_string().contains("anonymous"));
            for other in result["calls"].as_array().unwrap() {
                if other["chain"] != call["chain"] {
                    assert!(other.get("rule_effects").is_none());
                }
            }
            assert!(
                call["crossings"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|c| c["direction"] == "output"
                        && c["inner_stage"] == "adjust"
                        && c["inner_field"] == field
                        && c["outer_stage"] == stage
                        && c["kind"] == if stage == "finish" { "derive" } else { "copy" }),
                "{call}"
            );
        }
        let result = evaluate(reshape_terminal(serial_calls()), &directory().0).unwrap();
        let again = result["calls"]
            .as_array()
            .unwrap()
            .iter()
            .find(|c| c["chain"] == json!(["again"]))
            .unwrap();
        let incoming = again["incoming_calls"].as_array().unwrap();
        assert_name_links(incoming, "name_key");
        for field in ["first_name", "last_name", "full_name", "name_key"] {
            assert!(incoming.iter().any(|l| l["from_stage"] == "adjust"
                && l["from_call"] == "clean"
                && l["field"] == field
                && l["type"] == "string"));
        }
    }

    #[test]
    fn reshape_terminal_guard_and_another_field_cannot_prove_an_exit() {
        let request = reshape_terminal(sample());
        let scratch = directory();
        evaluate(request.clone(), &scratch.0).unwrap();
        let plan = parse_config(&request.root.text)
            .unwrap()
            .compile(&CompileContext::new(&scratch.0))
            .unwrap();
        let (_, body) = klinx_core::composition_scope::resolve(&plan, &["clean"]).unwrap();
        let (mut scope, _) = derive_checked_body_scope(body);
        let terminal = scope.output_port_to_slot["cleaned"];
        scope.view.field_edges.retain(|edge| {
            edge.to_node != terminal
                || edge.to_field != "first_name"
                || edge.kind == klinx_core::pipeline_view::FieldEdgeKind::Conditional
        });
        let root = derive_call_site_view(&plan);
        let routes = crossings::routes(&plan, &root);
        let exits = serde_json::to_value(crossings::collect(
            &root,
            &routes,
            &["clean".into()],
            body,
            &scope,
        ))
        .unwrap();
        let has = |name: &str| {
            exits
                .as_array()
                .unwrap()
                .iter()
                .any(|c| c["direction"] == "output" && c["inner_field"] == name)
        };
        assert!(!has("first_name"));
        assert!(has("last_name") && has("full_name"));
    }

    #[test]
    fn nested_envelope_terminal_supplies_parent_and_sibling() {
        let mut request = nested_sample();
        request.root.text = serial_calls().root.text.replacen(
            "use: ./compositions/clean_names.comp.yaml",
            "use: ./compositions/outer.comp.yaml",
            1,
        );
        let inner = &mut request.contracts[0].text;
        *inner = inner.replace("cleaned: normalize_names", "cleaned: framed");
        inner.push_str("\n  - type: envelope\n    name: framed\n    body: normalize_names\n    config: {strategy: preserve}\n");
        let outer = &mut request.contracts[1].text;
        outer.truncate(outer.find("  - type: transform").unwrap());
        outer.push_str("  - type: envelope\n    name: finish\n    body: nested\n    config: {strategy: preserve}\n");
        let result = evaluate(request, &directory().0).unwrap();
        let calls = result["calls"].as_array().unwrap();
        let nested = calls
            .iter()
            .find(|call| call["chain"] == json!(["clean", "nested"]))
            .unwrap();
        let again = calls
            .iter()
            .find(|call| call["chain"] == json!(["again"]))
            .unwrap();
        for field in ["first_name", "last_name"] {
            assert!(
                nested["crossings"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|c| c["direction"] == "output"
                        && c["inner_stage"] == "framed"
                        && c["outer_stage"] == "finish"
                        && c["kind"] == "copy"
                        && c["outer_field"] == field)
            );
            assert!(
                again["incoming_calls"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|c| c["field"] == field
                        && c["from_call"] == "clean"
                        && c["from_stage"] == "finish")
            );
        }
    }

    #[test]
    fn nested_merge_terminal_supplies_a_sibling_call() {
        let mut request = merged_parent();
        request.root.text = serial_calls().root.text.replacen(
            "use: ./compositions/clean_names.comp.yaml",
            "use: ./compositions/outer.comp.yaml",
            1,
        );
        let result = evaluate(request, &directory().0).unwrap();
        let again = result["calls"]
            .as_array()
            .unwrap()
            .iter()
            .find(|c| c["chain"] == json!(["again"]))
            .unwrap();
        let inputs = again["incoming_calls"].as_array().unwrap();
        for field in ["first_name", "last_name"] {
            assert!(inputs.iter().any(|l| l["field"] == field
                && l["from_stage"] == "finish"
                && l["from_call"] == "clean"
                && l["to_port"] == "names"));
        }
    }

    #[test]
    fn nested_merge_supplies_child_named_input() {
        let mut request = nested_sample();
        let text = &mut request.contracts[1].text;
        *text = text
            .replace("input: names", "input: gathered")
            .replace("names: names", "names: gathered")
            .replace(
                "  - type: composition",
                r#"  - type: route
    name: split
    input: names
    config:
      mode: exclusive
      conditions:
        selected: 'first_name == "Amy"'
      default: remaining
  - type: merge
    name: gathered
    inputs: [split.selected, split.remaining]
    config: {mode: concat}
  - type: composition"#,
            );
        let result = evaluate(request, &directory().0).unwrap();
        let links = result["calls"][1]["crossings"].as_array().unwrap();
        for field in ["first_name", "last_name"] {
            assert!(links.iter().any(|l| l["inner_field"] == field
                && l["outer_stage"] == "gathered"
                && l["port"] == "names"
                && l["kind"] == "copy"));
        }
    }

    fn counted_parent() -> Request {
        let mut request = nested_sample();
        let text = &mut request.contracts[1].text;
        text.truncate(text.find("  - type: transform").unwrap());
        text.push_str(
            r#"  - type: aggregate
    name: finish
    input: nested
    config:
      group_by: [name_key]
      cxl: |
        emit name_key = name_key
        emit names_count = count(full_name)
"#,
        );
        request
    }

    #[test]
    fn filtered_origins_keep_counts_and_literals_separate_from_predicate_fields() {
        let mut request = counted_parent();
        let text = &mut request.contracts[1].text;
        *text = text
            .replace(
                "emit name_key = name_key",
                "filter name_key != 'skip'\n        emit name_key = name_key",
            )
            .replace("count(full_name)", "count(*)");
        let result = evaluate(request, &directory().0).unwrap();
        let call = &result["calls"][0];
        assert_eq!(
            call["row_counts"],
            json!([{"stage":"finish","field":"names_count","type":"int"}])
        );
        assert!(
            call["crossings"]
                .as_array()
                .unwrap()
                .iter()
                .any(|c| c["direction"] == "output" && c["inner_field"] == "names_count")
        );
        assert!(
            !call["links"]
                .as_array()
                .unwrap()
                .iter()
                .any(|l| l["to_field"] == "names_count")
        );

        let mut request = serial_calls();
        request.contracts[0].text.push_str(
            "        filter last_name != 'skip'\n        emit first_name = 'private_literal'\n",
        );
        let result = evaluate(request, &directory().0).unwrap();
        assert!(!result.to_string().contains("private_literal"));
        for call in result["calls"].as_array().unwrap() {
            assert_eq!(
                call["literals"],
                json!([{"stage":"normalize_names","field":"first_name","type":"string"}])
            );
            assert!(
                !call["links"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|l| l["to_field"] == "first_name")
            );
        }
    }

    #[test]
    fn row_count_origin_crosses_the_call_without_a_column_operand() {
        for (expr, is_count) in [
            ("count(*)", true),
            ("count(full_name)", false),
            ("count(*) + 1", false),
        ] {
            let mut request = counted_parent();
            let parent = &mut request.contracts[1].text;
            *parent = parent.replace("count(full_name)", expr);
            let result = evaluate(request, &directory().0).unwrap();
            let call = &result["calls"][0];
            assert!(call.get("literals").is_none());
            if is_count {
                assert_eq!(
                    call["row_counts"],
                    json!([{"stage":"finish", "field":"names_count", "type":"int"}])
                );
                assert!(call["crossings"].as_array().unwrap().iter().any(|c| {
                    c["direction"] == "output"
                        && c["inner_stage"] == "finish"
                        && c["inner_field"] == "names_count"
                        && c["outer_stage"] == "cleaned_people"
                }));
                assert!(
                    !result["calls"][1]["crossings"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .any(|c| c["outer_stage"] == "finish" && c["outer_field"] == "names_count")
                );
                assert!(result["calls"][1].get("row_counts").is_none());
            } else {
                assert!(call.get("row_counts").is_none(), "{expr}");
            }
        }
    }

    #[test]
    fn nested_aggregate_follows_only_the_folded_value_into_the_parent() {
        let result = evaluate(counted_parent(), &directory().0).unwrap();
        let links = result["calls"][1]["crossings"].as_array().unwrap();
        let outputs: Vec<_> = links
            .iter()
            .filter(|l| l["direction"] == "output")
            .collect();
        assert_eq!(outputs.len(), 1, "{result}");
        assert_eq!(outputs[0]["kind"], "derive");
        assert_eq!(outputs[0]["inner_field"], "full_name");
        assert_eq!(outputs[0]["outer_stage"], "finish");
        assert_eq!(outputs[0]["outer_field"], "names_count");
        assert_eq!(outputs[0]["outer_type"], "int");
        assert!(
            result["calls"][0]["crossings"]
                .as_array()
                .unwrap()
                .iter()
                .any(|c| c["inner_field"] == "names_count" && c["outer_stage"] == "cleaned_people")
        );
    }

    #[test]
    fn nested_aggregate_terminal_passes_a_typed_result_to_a_sibling() {
        let mut request = counted_parent();
        request.contracts.push(draft(
            "dir/compositions/report.comp.yaml",
            r#"_compose:
  name: report
  inputs:
    counts:
      schema:
        - { name: name_key, type: string }
        - { name: names_count, type: int }
  outputs:
    result: finish
  config_schema: {}
nodes:
  - type: transform
    name: finish
    input: counts
    config:
      cxl: |
        emit doubled = names_count * 2
"#,
        ));
        request.root.text = request.root.text.replace(
            "  - type: sink\n    name: cleaned_people\n    input: clean",
            r#"  - type: composition
    name: summarize
    input: clean
    use: ./compositions/report.comp.yaml
    inputs: {counts: clean}
  - type: sink
    name: cleaned_people
    input: summarize"#,
        );
        for multi in [false, true] {
            let mut request = request.clone();
            if multi {
                add_archive(
                    &mut request.contracts[1].text,
                    "finish",
                    "names",
                    "names_count",
                    false,
                );
            }
            let result = evaluate(request, &directory().0).unwrap();
            let report = result["calls"]
                .as_array()
                .unwrap()
                .iter()
                .find(|c| c["chain"] == json!(["summarize"]))
                .unwrap();
            assert_eq!(
                report["incoming_calls"],
                json!([{"from_call":"clean","from_port":"result","from_stage":"finish","to_port":"counts","field":"names_count","type":"int"}])
            );
        }
    }

    #[test]
    fn nested_aggregate_on_both_sides_of_a_named_input() {
        let mut request = nested_sample();
        let text = &mut request.contracts[1].text;
        text.truncate(text.find("  - type: composition").unwrap());
        text.push_str(
            r#"  - type: aggregate
    name: prepare
    input: names
    config:
      group_by: [last_name]
      cxl: |
        emit last_name = last_name
        emit names_count = count(first_name)
  - type: composition
    name: nested
    input: prepare
    use: ./clean_names.comp.yaml
    inputs: {counts: prepare}
  - type: transform
    name: finish
    input: nested
    config:
      cxl: |
        emit doubled = total * 2
"#,
        );
        request.contracts[0].text = r#"_compose:
  name: clean_names
  inputs:
    counts:
      schema:
        - { name: names_count, type: int }
  outputs:
    cleaned: finish
  config_schema: {}
nodes:
  - type: aggregate
    name: finish
    input: counts
    config:
      group_by: []
      cxl: |
        emit total = sum(names_count)
"#
        .into();
        let result = evaluate(request, &directory().0).unwrap();
        let child = &result["calls"][1];
        let links = child["crossings"].as_array().unwrap();
        assert!(
            links.iter().any(|l| l["direction"] == "input"
                && l["outer_stage"] == "prepare"
                && l["inner_field"] == "names_count"
                && l["port"] == "counts"),
            "{child}"
        );
        assert!(
            links.iter().any(|l| l["direction"] == "output"
                && l["inner_field"] == "total"
                && l["outer_field"] == "doubled"
                && l["kind"] == "derive"),
            "{child}"
        );
        assert!(
            child["links"]
                .as_array()
                .unwrap()
                .iter()
                .any(|l| l["from_field"] == "names_count"
                    && l["to_field"] == "total"
                    && l["kind"] == "derive")
        );
    }

    #[test]
    fn composition_drafts_verify_nested_signature_selection() {
        let mut request = nested_sample();
        let result = evaluate(request.clone(), &directory().0).unwrap();
        let crossings = result["calls"][1]["crossings"].as_array().unwrap();
        assert_eq!(crossings.len(), 7);
        assert!(crossings.iter().any(|c| c["kind"] == "access"
            && c["inner_field"] == "full_name"
            && c["outer_field"] == "full_name"));
        assert!(
            result["calls"][1]["links"]
                .as_array()
                .unwrap()
                .iter()
                .any(|l| l["kind"] == "access"
                    && l["from_field"] == "first_name"
                    && l["to_field"] == "first_name")
        );
        assert!(crossings.contains(&json!({"direction":"input","kind":"copy","port":"names",
            "outer_stage":"names","inner_stage":"names","outer_field":"first_name","inner_field":"first_name",
            "outer_type":"string","inner_type":"string"})));
        assert!(crossings.contains(&json!({"direction":"output","kind":"derive","port":"cleaned",
            "outer_stage":"finish","inner_stage":"normalize_names","outer_field":"label","inner_field":"full_name",
            "outer_type":"string","inner_type":"string"})));
        assert!(crossings.contains(&json!({"direction":"output","kind":"copy","port":"cleaned",
            "outer_stage":"finish","inner_stage":"normalize_names","outer_field":"name_key","inner_field":"name_key",
            "outer_type":"string","inner_type":"string"})));
        request.contracts[0].text = request.contracts[0].text.replace("name_key", "edited_key");
        let edited = evaluate(request, &directory().0).unwrap();
        let exits = edited["calls"][1]["crossings"].as_array().unwrap();
        assert!(exits.iter().any(|x| x["inner_field"] == "edited_key"));
        assert!(exits.iter().all(|x| x["inner_field"] != "name_key"));
        assert_eq!(result["calls"][0]["links"], json!([]));
        assert_eq!(result["calls"][1]["downstream"], json!([]));
        assert_eq!(result["calls"][1]["chain"], json!(["clean", "nested"]));
        assert_eq!(
            result["calls"][1]["document"],
            result["sources"][1]["document"]
        );
        assert_eq!(
            result["calls"][0]["document"],
            result["sources"][2]["document"]
        );
    }

    #[test]
    fn nested_calls_use_named_edges_even_when_header_names_another_source() {
        let mut request = nested_sample();
        request.contracts[1].text.push_str(
            r#"
  - type: transform
    name: prepared
    input: names
    config:
      cxl: |
        emit first_name = first_name.trim()
  - type: composition
    name: sibling
    input: names
    use: ./clean_names.comp.yaml
    inputs:
      names: prepared
  - type: transform
    name: other_finish
    input: sibling
    config:
      cxl: |
        emit other_label = name_key.trim()
"#,
        );
        let result = evaluate(request, &directory().0).unwrap();
        assert_eq!(result["calls"].as_array().unwrap().len(), 3);
        for (idx, call, producer, consumer) in [
            (1, "nested", "names", "finish"),
            (2, "sibling", "prepared", "other_finish"),
        ] {
            let body = &result["calls"][idx];
            assert_eq!(body["chain"], json!(["clean", call]));
            let edges = body["crossings"].as_array().unwrap();
            assert_eq!(edges.len(), 7);
            for edge in edges {
                assert_eq!(
                    edge["outer_stage"],
                    if edge["direction"] == "input" {
                        producer
                    } else {
                        consumer
                    }
                );
            }
        }
    }

    #[test]
    fn nested_shared_outputs_do_not_identify_a_port() {
        let mut request = nested_sample();
        request.contracts[0].text = request.contracts[0].text.replace(
            "cleaned: normalize_names",
            "cleaned: normalize_names\n    also: normalize_names",
        );
        let result = evaluate(request, &directory().0).unwrap();
        let edges = result["calls"][1]["crossings"].as_array().unwrap();
        assert_eq!(edges.len(), 2);
        assert!(edges.iter().all(|edge| edge["direction"] == "input"));
    }

    #[test]
    fn missing_or_duplicate_nested_port_tags_never_fall_back_to_names() {
        let request = nested_sample();
        let scratch = directory();
        evaluate(request.clone(), &scratch.0).unwrap();
        let plan = parse_config(&request.root.text)
            .unwrap()
            .compile(&CompileContext::new(&scratch.0))
            .unwrap();
        let (_, parent) = klinx_core::composition_scope::resolve(&plan, &["clean"]).unwrap();
        let (id, child) =
            klinx_core::composition_scope::resolve(&plan, &["clean", "nested"]).unwrap();
        let (scope, _) = derive_checked_body_scope(child);
        for duplicate in [false, true] {
            let mut parent = parent.clone();
            let graph = &mut parent.graph;
            let idx = graph
                .edge_indices()
                .find(|&i| graph[i].port.as_deref() == Some("names"))
                .unwrap();
            if duplicate {
                let (from, to) = graph.edge_endpoints(idx).unwrap();
                graph.add_edge(from, to, graph[idx].clone());
            } else {
                graph[idx].port = None;
            }
            let (parent_scope, _) = derive_checked_body_scope(&parent);
            let edges = crossings::nested(&parent, &parent_scope, "nested", id, child, &scope);
            assert_eq!(edges.len(), 5);
            assert!(
                serde_json::to_value(edges)
                    .unwrap()
                    .as_array()
                    .unwrap()
                    .iter()
                    .all(|edge| edge["direction"] == "output")
            );
        }
    }

    #[test]
    fn composition_drafts_reject_before_staging() {
        let scratch = directory();
        for path in [
            "dir/other/clean_names.comp.yaml",
            "other/compositions/clean_names.comp.yaml",
            "dir/root.yaml",
        ] {
            let mut request = sample();
            request.contracts[0].document.path = WorkspacePath::try_from(path).unwrap();
            assert!(evaluate(request, &scratch.0).is_err());
        }
        for text in ["# ${ENV}", &"x".repeat(MIB as usize)] {
            let mut request = sample();
            request.contracts[0].text.push_str(text);
            assert!(evaluate(request, &scratch.0).is_err());
        }
        assert_eq!(fs::read_dir(&scratch.0).unwrap().count(), 0);
    }

    fn duplicate_source(request: &mut Request) {
        let (start, nodes) = request.root.text.split_once("nodes:\n").unwrap();
        let (source, rest) = nodes.split_once("  - type: composition").unwrap();
        request.root.text = format!(
            "{start}nodes:\n{source}{}  - type: composition{rest}",
            source.replace("people", "others")
        );
    }

    #[test]
    fn repeated_calls_keep_inputs_and_sinks_separate() {
        let mut request = sample();
        duplicate_source(&mut request);
        let (_, tail) = request
            .root
            .text
            .split_once("  - type: composition")
            .unwrap();
        request.root.text.push_str(&format!(
            "\n  - type: composition{}",
            tail.replace("people", "others")
                .replace("name: clean\n", "name: second\n")
                .replace("input: clean\n", "input: second\n")
        ));
        let result = evaluate(request, &directory().0).unwrap();
        for (idx, source) in ["people", "others"].into_iter().enumerate() {
            let crossings = result["calls"][idx]["crossings"].as_array().unwrap();
            assert_eq!(crossings.len(), 6);
            assert!(
                crossings.contains(&json!({"kind":"copy","direction":"input","port":"names",
                "outer_stage":source,"inner_stage":"names",
                "outer_field":"first_name","inner_field":"first_name",
                "outer_type":"string","inner_type":"string"}))
            );
            assert!(crossings.contains(
                &json!({"kind":"copy","direction":"output","port":"cleaned",
                "outer_stage":format!("cleaned_{source}"),"inner_stage":"normalize_names",
                "outer_field":"full_name","inner_field":"full_name",
                "outer_type":"string","inner_type":"string"})
            ));
        }
    }

    fn joined_inputs() -> Request {
        let mut request = sample();
        duplicate_source(&mut request);
        request.root.text = request
            .root
            .text
            .replace("names: people", "left: others\n      right: people");
        request.contracts[0].text = r#"_compose:
  name: clean_names
  inputs:
    left:
      schema: [{ name: first_name, type: string }]
    right:
      schema: [{ name: first_name, type: string }]
  outputs:
    result: joined
  config_schema: {}
nodes:
  - type: combine
    name: joined
    input: { l: left, r: right }
    config:
      where: "l.first_name == r.first_name"
      match: first
      on_miss: skip
      propagate_ck: all
      cxl: |
        emit first_name = l.first_name
"#
        .into();
        request
    }

    #[test]
    fn three_input_join_distinguishes_values_from_predicate_keys() {
        let mut request = joined_inputs();
        let root = &mut request.root.text;
        let first = root.find("  - type: source").unwrap();
        let second = first + 1 + root[first + 1..].find("  - type: source").unwrap();
        let third = root[first..second].replace("people", "extra");
        root.insert_str(first, &third);
        *root = root.replace("right: people", "right: people\n      third: extra");
        let text = &mut request.contracts[0].text;
        *text = text
            .replace(
                "  outputs:",
                "    third:\n      schema: [{ name: first_name, type: string }]\n  outputs:",
            )
            .replace("r: right }", "r: right, t: third }")
            .replace(
                "l.first_name == r.first_name",
                "l.first_name == r.first_name and r.first_name == t.first_name",
            );
        text.push_str(
            r#"        emit pair = l.first_name.trim() + t.first_name.trim()
        emit middle = r.first_name.trim()
        emit together = l.first_name.trim() + r.first_name.trim() + t.first_name.trim()
"#,
        );
        let scratch = directory();
        let result = evaluate(request.clone(), &scratch.0).unwrap();
        let plan = parse_config(&request.root.text)
            .unwrap()
            .compile(&CompileContext::new(&scratch.0))
            .unwrap();
        let (_, body) = klinx_core::composition_scope::resolve(&plan, &["clean"]).unwrap();
        let join = &body.graph[body.name_to_idx["joined"]];
        // The planner can decompose top-level joins. A bound contract still
        // has one typed producer map for this authored three-input join.
        let clinker_plan::plan::execution::PlanNode::Combine {
            typed: Some(_),
            combine_inputs: Some(inputs),
            decomposed_from: None,
            ..
        } = join
        else {
            panic!("expected a single typed join in the bound contract");
        };
        assert_eq!(inputs.len(), 3);
        let links = result["calls"][0]["links"].as_array().unwrap();
        assert_eq!(links.len(), 7, "{links:?}");
        for (target, kind, sources) in [
            ("first_name", "access", &["left"][..]),
            ("pair", "derive", &["left", "third"]),
            ("middle", "derive", &["right"]),
            ("together", "derive", &["left", "right", "third"]),
        ] {
            for source in sources {
                assert!(links.contains(&json!({"from_stage":source,"from_field":"first_name","from_type":"string","to_stage":"joined","to_field":target,"to_type":"string","kind":kind})), "{links:?}");
            }
        }
    }

    fn routed_join() -> Request {
        let mut request = joined_inputs();
        request.contracts[0].text = request.contracts[0]
            .text
            .replace(
                "  - type: combine",
                r#"  - type: route
    name: split
    input: left
    config:
      mode: exclusive
      conditions:
        selected: 'first_name == "Amy"'
      default: remainder
  - type: combine"#,
            )
            .replace("l: left", "l: split.selected");
        request
    }

    #[test]
    fn routed_join_preserves_the_selected_branch() {
        let result = evaluate(routed_join(), &directory().0).unwrap();
        let links = &result["calls"][0]["links"];
        assert!(links.as_array().unwrap().contains(&json!({"from_stage":"split","from_port":"selected","to_alias":"l","from_field":"first_name","to_stage":"joined","to_field":"first_name","from_type":"string","to_type":"string","kind":"copy"})));
    }

    #[test]
    fn routed_join_separates_same_field_on_parallel_branches() {
        let mut request = routed_join();
        let text = &mut request.contracts[0].text;
        *text = text.replace("r: right", "r: split.remainder");
        text.push_str("        emit other = r.first_name.trim()\n");
        let result = evaluate(request, &directory().0).unwrap();
        let links = result["calls"][0]["links"].as_array().unwrap();
        for (target, port, kind) in [
            ("first_name", "selected", "copy"),
            ("other", "remainder", "derive"),
        ] {
            let mut matches = links
                .iter()
                .filter(|l| l["to_stage"] == "joined" && l["to_field"] == target);
            let link = matches.next().unwrap();
            assert_eq!(link["from_port"], port);
            assert_eq!(link["kind"], kind);
            assert!(matches.next().is_none());
        }
    }

    #[test]
    fn routed_join_requires_matching_compiled_edge() {
        let request = routed_join();
        let scratch = directory();
        evaluate(request.clone(), &scratch.0).unwrap();
        let plan = parse_config(&request.root.text)
            .unwrap()
            .compile(&CompileContext::new(&scratch.0))
            .unwrap();
        let (_, body) = klinx_core::composition_scope::resolve(&plan, &["clean"]).unwrap();
        for replacement in [None, Some("remainder".to_string())] {
            let mut changed = body.clone();
            let graph = &mut changed.graph;
            let idx = graph
                .edge_indices()
                .find(|&i| graph[i].producer_port.as_deref() == Some("selected"))
                .unwrap();
            graph[idx].producer_port = replacement;
            let (scope, ports) = derive_checked_body_scope(&changed);
            assert!(ports.is_empty());
            assert!(
                !scope
                    .view
                    .field_edges
                    .iter()
                    .any(|e| scope.view.stages[e.to_node].id == "joined")
            );
        }
    }

    fn nested_joins() -> Request {
        let mut request = joined_inputs();
        request.root.text = request
            .root
            .text
            .replace("clean_names.comp.yaml", "outer.comp.yaml");
        let mut outer = request.contracts[0]
            .text
            .replace("name: clean_names", "name: outer")
            .replace("result: joined", "result: finish")
            .replace(
                "emit first_name = l.first_name",
                "emit first_name = r.first_name.trim()",
            );
        outer.push_str(
            r#"  - type: composition
    name: nested
    input: joined
    use: ./clean_names.comp.yaml
    inputs:
      left: joined
      right: left
  - type: transform
    name: finish
    input: nested
    config:
      cxl: |
        emit label = first_name.trim()
"#,
        );
        request
            .contracts
            .push(draft("dir/compositions/outer.comp.yaml", &outer));
        request
    }

    #[test]
    fn nested_joins_keep_same_named_stages_and_aliases_separate() {
        let result = evaluate(nested_joins(), &directory().0).unwrap();
        let parent = &result["calls"][0];
        let child = &result["calls"][1];
        assert_eq!(parent["links"][0]["from_stage"], "right");
        assert_eq!(parent["links"][0]["kind"], "derive");
        assert_eq!(child["links"][0]["from_stage"], "left");
        assert_eq!(child["links"][0]["kind"], "copy");
        let edges = child["crossings"].as_array().unwrap();
        assert!(edges.contains(&json!({"direction":"input","kind":"copy","port":"left",
            "outer_stage":"joined","outer_field":"first_name","inner_stage":"left","inner_field":"first_name",
            "outer_type":"string","inner_type":"string"})));
        assert!(edges.contains(&json!({"direction":"output","kind":"derive","port":"result",
            "outer_stage":"finish","outer_field":"label","inner_stage":"joined","inner_field":"first_name",
            "outer_type":"string","inner_type":"string"})));
    }

    fn nested_route(before: bool) -> Request {
        let mut request = nested_sample();
        let outer = &mut request.contracts[1].text;
        let route = r#"  - type: route
    name: split
    input: nested
    config:
      mode: exclusive
      conditions:
        selected: 'first_name == "Amy"'
      default: remainder
"#;
        if before {
            *outer = outer
                .replace(
                    "  - type: composition",
                    &format!(
                        "{}  - type: composition",
                        route.replace("input: nested", "input: names")
                    ),
                )
                .replace("names: names", "names: split.selected")
                .replace(
                    "name: nested\n    input: names",
                    "name: nested\n    input: split.selected",
                );
        } else {
            outer.truncate(outer.find("  - type: transform").unwrap());
            outer.push_str(route);
            outer.push_str(
                r#"  - type: transform
    name: picked
    input: split.selected
    config:
      cxl: |
        emit label = full_name.trim()
  - type: transform
    name: rest
    input: split.remainder
    config:
      cxl: |
        emit label = full_name.trim()
  - type: combine
    name: finish
    input: { l: picked, r: rest }
    config:
      where: "l.first_name == r.first_name"
      match: first
      on_miss: skip
      propagate_ck: all
      cxl: |
        emit picked_name = l.label
        emit other_name = r.label
"#,
            );
        }
        request
    }

    fn nested_cull() -> Request {
        let mut request = nested_route(false);
        let outer = &mut request.contracts[1].text;
        let consumers = outer.split_off(outer.find("  - type: transform").unwrap());
        outer.truncate(outer.find("  - type: route").unwrap());
        outer.push_str(
            r#"  - type: cull
    name: split
    input: nested
    config:
      partition_by: [last_name]
      removed_to: dropped
      rules:
        - name: skip_joe
          drop_group_when: "sum(if first_name == 'Joe' then 1 else 0) > 0"
"#,
        );
        outer.push_str(
            &consumers
                .replace("split.selected", "split")
                .replace("split.remainder", "split.dropped"),
        );
        request
    }

    #[test]
    fn nested_cull_output() {
        let request = nested_cull();
        let mut explicit = request.clone();
        explicit.contracts[1].text = explicit.contracts[1]
            .text
            .replace("input: split\n", "input: split.main\n");
        let result = evaluate(request, &directory().0).unwrap();
        let calls = &result["calls"];
        assert_eq!(calls, &evaluate(explicit, &directory().0).unwrap()["calls"]);
        let exits: Vec<_> = calls[1]["crossings"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|c| c["direction"] == "output")
            .collect();
        assert!(exits.iter().any(|e| e["outer_field"] == "full_name"));
        assert!(exits.iter().all(|e| e["outer_stage"] == "split"
            && e["kind"] == "copy"
            && e["outer_type"] == e["inner_type"]
            && e["outer_field"] == e["inner_field"]));
        for (stage, port) in [("picked", "main"), ("rest", "dropped")] {
            let links: Vec<_> = calls[0]["links"]
                .as_array()
                .unwrap()
                .iter()
                .filter(|l| l["from_stage"] == "split" && l["to_stage"] == stage)
                .collect();
            assert!(links.iter().any(|l| l["from_field"] == "full_name"
                && l["to_field"] == "label"
                && l["kind"] == "derive"));
            assert!(links.iter().all(|l| l["from_port"] == port));
        }
    }

    #[test]
    fn nested_cull_join_keeps_typed_inputs_separate() {
        for kept in ["split", "split.main"] {
            let mut request = nested_cull();
            let outer = &mut request.contracts[1].text;
            let combine = outer.split_off(outer.find("  - type: combine").unwrap());
            outer.truncate(outer.find("  - type: transform").unwrap());
            outer.push_str(
                &combine
                    .replace(
                        "l: picked, r: rest",
                        &format!("l: {kept}, r: split.dropped"),
                    )
                    .replace(".label", ".full_name"),
            );
            let result = evaluate(request, &directory().0).unwrap();
            let links = result["calls"][0]["links"].as_array().unwrap();
            assert_eq!(links.len(), 2);
            for (field, port, alias) in
                [("picked_name", "main", "l"), ("other_name", "dropped", "r")]
            {
                assert!(
                    links.iter().any(|l| l["from_stage"] == "split"
                        && l["from_field"] == "full_name"
                        && l["from_port"] == port
                        && l["to_alias"] == alias
                        && l["to_stage"] == "finish"
                        && l["to_field"] == field
                        && l["kind"] == "derive"),
                    "{links:?}"
                );
            }
        }
    }

    #[test]
    fn nested_route_output() {
        let result = evaluate(nested_route(false), &directory().0).unwrap();
        let calls = &result["calls"];
        let exits: Vec<_> = calls[1]["crossings"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|c| c["direction"] == "output")
            .collect();
        assert_eq!(exits.len(), 4, "{calls}");
        assert!(exits.iter().all(|e| e["outer_stage"] == "split"
            && e["kind"] == "copy"
            && e["outer_field"] == e["inner_field"]));
        for (stage, port) in [("picked", "selected"), ("rest", "remainder")] {
            assert!(
                calls[0]["links"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|l| l["from_stage"] == "split"
                        && l["from_port"] == port
                        && l["from_field"] == "full_name"
                        && l["to_stage"] == stage
                        && l["to_field"] == "label"
                        && l["kind"] == "derive"),
                "{calls}"
            );
        }
    }

    #[test]
    fn nested_route_unary_requires_a_unique_declared_port() {
        let request = nested_route(false);
        let scratch = directory();
        evaluate(request.clone(), &scratch.0).unwrap();
        let plan = parse_config(&request.root.text)
            .unwrap()
            .compile(&CompileContext::new(&scratch.0))
            .unwrap();
        let (_, body) = klinx_core::composition_scope::resolve(&plan, &["clean"]).unwrap();
        for replacement in [None, Some("missing"), Some("duplicate")] {
            let mut changed = body.clone();
            let graph = &mut changed.graph;
            let idx = graph
                .edge_indices()
                .find(|&i| graph[i].producer_port.as_deref() == Some("selected"))
                .unwrap();
            if replacement == Some("duplicate") {
                let (from, to) = graph.edge_endpoints(idx).unwrap();
                graph.add_edge(from, to, graph[idx].clone());
            } else {
                graph[idx].producer_port = replacement.map(str::to_owned);
            }
            let (scope, ports) = derive_checked_body_scope(&changed);
            assert!(
                !scope
                    .view
                    .field_edges
                    .iter()
                    .any(|e| scope.view.stages[e.from_node].id == "split"
                        && scope.view.stages[e.to_node].id == "picked")
            );
            assert!(
                scope
                    .view
                    .field_edges
                    .iter()
                    .enumerate()
                    .any(|(i, e)| scope.view.stages[e.to_node].id == "rest"
                        && ports.get(&i).is_some_and(|p| p.port == "remainder"))
            );
        }
    }

    #[test]
    fn nested_route_input() {
        let mut request = nested_route(true);
        // The pinned compiler cannot bind a branch directly as a named
        // composition input. Do not infer an input from the header.
        assert!(matches!(
            evaluate(request.clone(), &directory().0),
            Err(Error::InvalidRequest)
        ));
        let outer = &mut request.contracts[1].text;
        *outer = outer.replace("split.selected", "picked").replace(
            "  - type: composition",
            r#"  - type: transform
    name: picked
    input: split.selected
    config:
      cxl: |
        emit first_name = first_name.trim()
  - type: composition"#,
        );
        let result = evaluate(request, &directory().0).unwrap();
        let inputs: Vec<_> = result["calls"][1]["crossings"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|c| c["direction"] == "input")
            .collect();
        assert_eq!(inputs.len(), 2, "{result}");
        assert!(
            inputs
                .iter()
                .all(|e| e["outer_stage"] == "picked" && e["port"] == "names")
        );
        assert!(
            result["calls"][0]["links"]
                .as_array()
                .unwrap()
                .iter()
                .any(|l| l["from_port"] == "selected"
                    && l["to_stage"] == "picked"
                    && l["to_field"] == "first_name")
        );
    }

    #[test]
    fn nested_exit_into_parent_join() {
        for three in [false, true] {
            let mut request = nested_joins();
            let outer = &mut request.contracts[1].text;
            outer.truncate(outer.find("  - type: transform").unwrap());
            let (third, predicate) = if three {
                (", t: right", " and r.first_name == t.first_name")
            } else {
                ("", "")
            };
            outer.push_str(&format!(
                r#"  - type: combine
    name: finish
    input: {{ l: nested, r: left{third} }}
    config:
      where: "l.first_name == r.first_name{predicate}"
      match: first
      on_miss: skip
      propagate_ck: all
      cxl: |
        emit first_name = l.first_name
        emit label = l.first_name.trim()
        emit unrelated = r.first_name
"#
            ));
            let result = evaluate(request, &directory().0).unwrap();
            let calls = &result["calls"];
            let exits: Vec<_> = calls[1]["crossings"]
                .as_array()
                .unwrap()
                .iter()
                .filter(|c| c["direction"] == "output")
                .collect();
            assert_eq!(exits.len(), 2, "{calls}");
            for (kind, field) in [("access", "first_name"), ("derive", "label")] {
                assert!(exits.iter().any(|e| e["kind"] == kind
                    && e["outer_stage"] == "finish"
                    && e["outer_field"] == field
                    && e["inner_stage"] == "joined"
                    && e["inner_field"] == "first_name"));
            }
            assert!(
                calls[0]["links"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .all(|l| l["from_stage"] != "nested")
            );
        }
    }

    #[test]
    fn nested_join_evidence_is_per_field() {
        for contract in [0, 1] {
            for (expr, literal) in [(r#""fixed""#, true), (r#""fixed".trim()"#, false)] {
                let mut request = nested_joins();
                let text = &mut request.contracts[contract].text;
                let start = text.find("emit first_name =").unwrap();
                let end = start + text[start..].find('\n').unwrap();
                text.replace_range(
                    start..end,
                    &format!("emit first_name = {expr}\n        emit other_name = r.first_name"),
                );
                let result = evaluate(request, &directory().0).unwrap();
                let emitter = &result["calls"][1 - contract];
                assert_eq!(emitter.get("literals").is_some(), literal);
                assert!(
                    emitter["links"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .all(|l| l["to_stage"] != "joined" || l["to_field"] != "first_name")
                );
                let edges = result["calls"][1]["crossings"].as_array().unwrap();
                assert!(
                    edges
                        .iter()
                        .any(|e| e["inner_stage"] == "right" && e["outer_stage"] == "left")
                );
                assert_eq!(
                    edges.iter().any(|e| if contract == 0 {
                        e["inner_stage"] == "joined" && e["inner_field"] == "first_name"
                    } else {
                        e["outer_stage"] == "joined" && e["outer_field"] == "first_name"
                    }),
                    literal,
                    "{result}"
                );
            }
        }
    }

    #[test]
    fn literal_origins_are_scoped_to_the_emitter_and_never_export_values() {
        let mut request = serial_calls();
        request.contracts[0]
            .text
            .push_str("        emit first_name = \"private_literal\"\n");
        let result = evaluate(request, &directory().0).unwrap();
        assert!(!result.to_string().contains("private_literal"));
        for call in result["calls"].as_array().unwrap() {
            assert_eq!(
                call["literals"],
                json!([{"stage":"normalize_names","field":"first_name","type":"string"}])
            );
            assert!(
                call["links"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .all(|l| l["to_field"] != "first_name")
            );
        }
        assert!(
            result["calls"][1]["incoming_calls"]
                .as_array()
                .unwrap()
                .iter()
                .any(|link| link["from_call"] == "clean" && link["field"] == "first_name")
        );
    }

    #[test]
    fn combine_access_is_scoped_to_the_copied_input() {
        for (alias, expected) in [("l", "access"), ("r", "copy")] {
            let mut request = joined_inputs();
            request.contracts[0]
                .text
                .push_str(&format!("        emit label = {alias}.first_name.trim()\n"));
            let result = evaluate(request, &directory().0).unwrap();
            let links = result["calls"][0]["links"].as_array().unwrap();
            let carry = links
                .iter()
                .find(|l| l["to_field"] == "first_name")
                .unwrap();
            assert_eq!(carry["from_stage"], "left");
            assert_eq!(carry["kind"], expected);
        }
    }

    #[test]
    fn combine_emissions_require_explicit_value_reads() {
        let mut request = joined_inputs();
        request.contracts[0].text = request.contracts[0].text.replace(
            "emit first_name = l.first_name",
            r#"emit first_name = r.first_name.trim()
        emit alias = l.first_name
        emit both = l.first_name.trim() + " " + r.first_name.trim()
        emit fixed = "constant""#,
        );
        let result = evaluate(request, &directory().0).unwrap();
        let links = result["calls"][0]["links"].as_array().unwrap();
        assert_eq!(links.len(), 4, "{links:?}");
        for (source, target) in [
            ("right", "first_name"),
            ("left", "alias"),
            ("left", "both"),
            ("right", "both"),
        ] {
            assert!(links.contains(&json!({"from_stage":source,"from_field":"first_name","from_type":"string","to_stage":"joined","to_field":target,"to_type":"string","kind":"derive"})));
        }
    }

    #[test]
    fn combine_constant_never_inherits_a_same_named_column() {
        let mut request = joined_inputs();
        request.contracts[0].text = request.contracts[0].text.replace(
            "emit first_name = l.first_name",
            r#"emit first_name = "fixed""#,
        );
        let result = evaluate(request, &directory().0).unwrap();
        let call = &result["calls"][0];
        assert_eq!(call["links"], json!([]));
        assert_eq!(
            call["literals"],
            json!([{"stage":"joined","field":"first_name","type":"string"}])
        );
        assert!(!result.to_string().contains("fixed"));
        assert!(
            call["crossings"]
                .as_array()
                .unwrap()
                .iter()
                .any(|c| c["direction"] == "output"
                    && c["inner_field"] == "first_name"
                    && c["outer_stage"] == "cleaned_people"
                    && c["kind"] == "copy")
        );
    }

    #[test]
    fn multi_input_uses_the_bound_producer_per_port() {
        let request = joined_inputs();
        let result = evaluate(request, &directory().0).unwrap();
        let crossings = result["calls"][0]["crossings"].as_array().unwrap();
        let inputs: Vec<_> = crossings
            .iter()
            .filter(|x| x["direction"] == "input")
            .collect();
        assert_eq!(inputs.len(), 4);
        assert_eq!(
            result["calls"][0]["links"],
            json!([{"from_stage":"left","from_field":"first_name","from_type":"string","to_stage":"joined","to_field":"first_name","to_type":"string","kind":"copy"}])
        );
        for (port, producer) in [("left", "others"), ("right", "people")] {
            for name in ["first_name", "last_name"] {
                assert!(inputs.iter().any(|x| x["inner_stage"] == port
                    && x["port"] == port
                    && x["inner_field"] == name
                    && x["outer_field"] == name
                    && x["outer_stage"] == producer));
            }
        }
    }

    #[test]
    fn shared_outputs_have_no_unique_crossing() {
        let mut request = sample();
        request.contracts[0].text = request.contracts[0].text.replace(
            "cleaned: normalize_names",
            "cleaned: normalize_names\n    also: normalize_names",
        );
        let result = evaluate(request, &directory().0).unwrap();
        let crossings = result["calls"][0]["crossings"].as_array().unwrap();
        assert_eq!(crossings.len(), 2);
        assert!(crossings.iter().all(|x| x["direction"] == "input"));
    }

    fn check_caller_combine(three_inputs: bool) {
        use clinker_plan::plan::execution::PlanNode;
        let mut request = sample();
        let extra = request
            .root
            .text
            .split_once("nodes:\n")
            .unwrap()
            .1
            .split_once("  - type: composition")
            .unwrap()
            .0
            .replace("people", "extra");
        duplicate_source(&mut request);
        let root = &mut request.root.text;
        *root = root.replace(
            "  - type: sink\n    name: cleaned_people\n    input: clean",
            r#"  - type: combine
    name: joined
    input: { l: clean, r: others }
    config:
      where: "l.first_name == r.first_name"
      match: first
      on_miss: skip
      propagate_ck: all
      cxl: |
        emit full_name = l.full_name
        emit name_key = l.name_key
        emit pair = l.full_name.trim() + r.last_name.trim()
        emit first_name = r.first_name
  - type: transform
    name: finish
    input: joined
    config:
      cxl: |
        emit label = pair.trim()
        emit unrelated = first_name.trim()
  - type: sink
    name: cleaned_people
    input: finish"#,
        );
        if three_inputs {
            root.insert_str(root.find("  - type: composition").unwrap(), &extra);
            *root = root
                .replace("r: others }", "r: others, t: extra }")
                .replace(
                    "l.first_name == r.first_name",
                    "l.first_name == r.first_name and r.first_name == t.first_name",
                )
                .replace(
                    "r.last_name.trim()",
                    "r.last_name.trim() + t.last_name.trim()",
                );
        }
        let scratch = directory();
        let result = evaluate(request.clone(), &scratch.0).unwrap();
        let plan = parse_config(&request.root.text)
            .unwrap()
            .compile(&CompileContext::new(&scratch.0))
            .unwrap();
        let steps = plan.dag().graph.node_weights().filter(|node| {
            matches!(node, PlanNode::Combine { decomposed_from: Some(name), .. } if name.as_str() == "joined")
        }).count();
        assert_eq!(steps, if three_inputs { 2 } else { 0 });

        let call = &result["calls"][0];
        let exits: Vec<_> = call["crossings"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|c| c["direction"] == "output")
            .collect();
        // The join key comes from r alone. The same-named l key only participates
        // in the predicate, so neither it nor its descendants belong here.
        assert_eq!(exits.len(), 3, "{exits:?}");
        for (from, to, kind) in [
            ("full_name", "full_name", "access"),
            ("name_key", "name_key", "copy"),
            ("full_name", "pair", "derive"),
        ] {
            assert!(
                exits.contains(&&json!({"kind":kind,"direction":"output","port":"cleaned",
                "outer_stage":"joined","inner_stage":"normalize_names",
                "outer_field":to,"inner_field":from,"outer_type":"string","inner_type":"string"})),
                "{exits:?}"
            );
        }
        let downstream = call["downstream"].as_array().unwrap();
        let mut expected = Vec::new();
        for (from, to, kind) in [
            ("full_name", "full_name", "copy"),
            ("name_key", "name_key", "copy"),
            ("pair", "pair", "access"),
            ("pair", "label", "derive"),
        ] {
            expected.push(
                json!({"from_stage":"joined","from_field":from,"from_type":"string",
                "to_stage":"finish","to_field":to,"to_type":"string","kind":kind}),
            );
            expected.push(
                json!({"from_stage":"finish","from_field":to,"from_type":"string",
                "to_stage":"cleaned_people","to_field":to,"to_type":"string","kind":"copy"}),
            );
        }
        assert_eq!(downstream.len(), expected.len(), "{downstream:?}");
        for link in expected {
            assert!(
                downstream.contains(&link),
                "missing {link} in {downstream:?}"
            );
        }
    }

    #[test]
    fn caller_combine_binary_preserves_typed_value_aliases() {
        check_caller_combine(false);
    }

    #[test]
    fn caller_combine_decomposed_preserves_authored_endpoints() {
        check_caller_combine(true);
    }

    #[test]
    fn filtered_composition_preserves_value_crossings_and_predicate_roles() {
        use klinx_core::pipeline_view::{FieldEdgeKind, derive_resolved_pipeline_view};
        let request = Request {
            git_ref: None,
            root: draft(
                "dir/root.yaml",
                r#"
pipeline: {name: filtered_call}
nodes:
  - type: source
    name: sales
    config:
      name: sales
      type: csv
      path: data/sales.csv
      schema:
        - {name: id, type: int}
        - {name: enabled, type: bool}
        - {name: accepted, type: bool}
        - {name: amount, type: int}
  - type: source
    name: rates
    config: {name: rates, type: csv, path: data/rates.csv, schema: [{name: id, type: int}, {name: amount, type: int}]}
  - type: transform
    name: prepare
    input: sales
    config:
      cxl: |
        filter enabled
        emit id = id
        emit accepted = accepted
        emit amount = amount
  - type: composition
    name: clean
    input: prepare
    use: ./compositions/filtered.comp.yaml
    inputs: {rows: prepare}
  - type: combine
    name: joined
    input: {facts: clean, lookup: rates}
    config:
      where: "facts.id == lookup.id"
      propagate_ck: driver
      match: first
      on_miss: skip
      cxl: |
        filter lookup.amount > 0
        emit total = facts.amount
  - type: transform
    name: finish
    input: joined
    config:
      cxl: |
        filter total > 0
        emit net = total + 1
  - type: sink
    name: out
    input: finish
    config: {name: out, type: csv, path: data/out.csv}
"#,
            ),
            contracts: vec![draft(
                "dir/compositions/filtered.comp.yaml",
                r#"
_compose:
  name: filtered
  inputs:
    rows:
      schema:
        - {name: id, type: int}
        - {name: accepted, type: bool}
        - {name: amount, type: int}
  outputs: {result: select_sales}
  config_schema: {}
nodes:
  - type: transform
    name: select_sales
    input: rows
    config:
      cxl: |
        filter accepted
        emit id = id
        emit amount = amount
"#,
            )],
        };
        let scratch = directory();
        let result = evaluate(request.clone(), &scratch.0).unwrap();
        let call = &result["calls"][0];
        let crossings = call["crossings"].as_array().unwrap();
        for name in ["id", "amount", "accepted"] {
            assert!(
                crossings.iter().any(|c| c["direction"] == "input"
                    && c["outer_stage"] == "prepare"
                    && c["inner_stage"] == "rows"
                    && c["inner_field"] == name
                    && c["outer_field"] == name),
                "{crossings:?}"
            );
        }
        let exits = crossings
            .iter()
            .filter(|c| c["direction"] == "output")
            .collect::<Vec<_>>();
        assert_eq!(exits.len(), 1, "{exits:?}");
        assert_eq!(exits[0]["inner_field"], "amount");
        assert_eq!(exits[0]["outer_field"], "total");
        let links = call["links"].as_array().unwrap();
        assert!(
            links
                .iter()
                .any(|l| l["from_field"] == "amount" && l["to_field"] == "amount")
        );
        assert!(
            !links
                .iter()
                .any(|l| l["from_field"] == "accepted" && l["to_field"] == "amount")
        );
        assert!(
            call["downstream"]
                .as_array()
                .unwrap()
                .iter()
                .any(|l| l["from_stage"] == "joined"
                    && l["from_field"] == "total"
                    && l["to_stage"] == "finish"
                    && l["to_field"] == "net"
                    && l["kind"] == "derive"),
            "{call:?}"
        );

        let plan = parse_config(&request.root.text)
            .unwrap()
            .compile(&CompileContext::new(&scratch.0))
            .unwrap();
        let view = derive_resolved_pipeline_view(&plan);
        let crossing = |field: &str| {
            view.field_edges
                .iter()
                .filter(|e| {
                    view.stages[e.from_node].id == "clean"
                        && e.from_field == field
                        && view.stages[e.to_node].id == "joined"
                        && e.to_field == "total"
                })
                .map(|e| e.kind)
                .collect::<Vec<_>>()
        };
        assert_eq!(crossing("amount"), [FieldEdgeKind::Boundary]);
        assert_eq!(crossing("id"), [FieldEdgeKind::JoinKey]);

        // A filter cannot excuse an ambiguous or degraded value source.
        let (_, body) = klinx_core::composition_scope::resolve(&plan, &["clean"]).unwrap();
        let (scope, _) = derive_checked_body_scope(body);
        for duplicate in [true, false] {
            let mut root = derive_call_site_view(&plan);
            let outer = root.stages.iter_mut().find(|s| s.id == "prepare").unwrap();
            let index = outer
                .fields
                .iter()
                .position(|f| f.name == "amount")
                .unwrap();
            if duplicate {
                outer.fields.push(outer.fields[index].clone());
            } else {
                outer.fields[index].lineage_precision =
                    klinx_core::pipeline_view::Precision::Approximate;
            }
            let routes = crossings::routes(&plan, &root);
            let edges = crossings::collect(&root, &routes, &["clean".into()], body, &scope);
            let evidence = serde_json::to_value(&edges).unwrap();
            let has_input = |name: &str| {
                evidence
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|c| c["direction"] == "input" && c["outer_field"] == name)
            };
            assert!(has_input("id"));
            assert!(!has_input("amount"));
        }
    }

    fn transformed() -> Request {
        let mut request = sample();
        request.root.text = request.root.text.replace(
            "  - type: sink\n    name: cleaned_people\n    input: clean",
            r#"  - type: transform
    name: next
    input: clean
    config:
      cxl: |
        emit full_name = full_name.trim()
        emit label = first_name.trim()
        emit unrelated = "constant"
  - type: transform
    name: finish
    input: next
    config:
      cxl: |
        emit display = label.trim() + " " + full_name.trim()
        emit extra = unrelated.trim()
  - type: sink
    name: cleaned_people
    input: finish"#,
        );
        request
    }

    #[test]
    fn transformed_consumer_preserves_roles_and_reachable_fields() {
        let result = evaluate(transformed(), &directory().0).unwrap();
        let call = &result["calls"][0];
        let crossings = call["crossings"].as_array().unwrap();
        assert_eq!(crossings.len(), 7);
        for (from, to, kind) in [
            ("full_name", "full_name", "derive"),
            ("first_name", "label", "derive"),
            ("first_name", "first_name", "access"),
            ("name_key", "name_key", "copy"),
        ] {
            assert!(
                crossings.contains(&json!({"kind":kind,"direction":"output","port":"cleaned",
                "outer_stage":"next","inner_stage":"normalize_names",
                "outer_field":to,"inner_field":from,"outer_type":"string","inner_type":"string"}))
            );
        }
        let downstream = call["downstream"].as_array().unwrap();
        assert_eq!(downstream.len(), 13);
        for from in ["full_name", "label"] {
            assert!(downstream.contains(&json!({"from_stage":"next","from_field":from,
                "to_stage":"finish","to_field":from,"kind":"access","from_type":"string","to_type":"string"})));
            assert!(downstream.contains(&json!({"from_stage":"next","from_field":from,
                "to_stage":"finish","to_field":"display","kind":"derive","from_type":"string","to_type":"string"})));
        }
        assert!(downstream.contains(&json!({"from_stage":"finish","from_field":"display",
            "to_stage":"cleaned_people","to_field":"display","kind":"copy","from_type":"string","to_type":"string"})));
        assert!(
            downstream
                .iter()
                .all(|e| e["to_field"] != "extra" && e["to_field"] != "unrelated")
        );
    }

    fn prepared_join(three: bool) -> Request {
        let mut request = sample();
        duplicate_source(&mut request);
        let root = &mut request.root.text;
        let extra = root
            .split_once("nodes:\n")
            .unwrap()
            .1
            .split_once("  - type: source\n    name: others")
            .unwrap()
            .0
            .replace("people", "extra");
        *root = root
            .replace(
                "  - type: composition",
                r#"  - type: combine
    name: prepared
    input: { l: people, r: others }
    config:
      where: "l.first_name == r.first_name"
      match: first
      on_miss: skip
      propagate_ck: all
      cxl: |
        emit first_name = r.first_name
        emit last_name = l.last_name.trim()
  - type: composition"#,
            )
            .replace(
                "name: clean\n    input: people",
                "name: clean\n    input: prepared",
            )
            .replace("names: people", "names: prepared");
        if three {
            root.insert_str(root.find("  - type: combine").unwrap(), &extra);
            *root = root
                .replace("r: others }", "r: others, t: extra }")
                .replace(
                    "l.first_name == r.first_name",
                    "l.first_name == r.first_name and r.first_name == t.first_name",
                )
                .replace(
                    "l.last_name.trim()",
                    "l.last_name.trim() + t.last_name.trim()",
                );
        }
        request
    }

    #[test]
    fn upstream_prepared_join() {
        for three in [false, true] {
            let result = evaluate(prepared_join(three), &directory().0).unwrap();
            let call = &result["calls"][0];
            let links = call["upstream"].as_array().unwrap();
            let mut expected = vec![
                ("others", "r", "first_name", "copy"),
                ("people", "l", "last_name", "derive"),
            ];
            if three {
                expected.push(("extra", "t", "last_name", "derive"));
            }
            assert_eq!(links.len(), expected.len());
            for (stage, alias, field, kind) in expected {
                assert!(links.contains(&json!({
                    "from_stage":stage, "from_field":field, "from_type":"string",
                    "to_stage":"prepared", "to_alias":alias, "to_field":field, "to_type":"string", "kind":kind
                })), "{links:?}");
            }
        }
    }

    #[test]
    fn upstream_join_requires_evidence_for_each_ingredient() {
        let request = prepared_join(true);
        let scratch = directory();
        evaluate(request.clone(), &scratch.0).unwrap();
        let plan = parse_config(&request.root.text)
            .unwrap()
            .compile(&CompileContext::new(&scratch.0))
            .unwrap();
        let (_, body) = klinx_core::composition_scope::resolve(&plan, &["clean"]).unwrap();
        let (scope, _) = derive_checked_body_scope(body);
        let mut root = derive_call_site_view(&plan);
        // Keep the column and the matching predicate key, but remove exact precision for
        // one contributor. The other contributor cannot prove the result alone.
        let extra = root.stages.iter_mut().find(|s| s.id == "extra").unwrap();
        extra
            .fields
            .iter_mut()
            .find(|f| f.name == "last_name")
            .unwrap()
            .lineage_precision = klinx_core::pipeline_view::Precision::Approximate;
        let routes = crossings::routes(&plan, &root);
        let edges = crossings::collect(&root, &routes, &["clean".into()], body, &scope);
        let reverse = crossings::reverse_routes(&root, &routes);
        let links = crossings::upstream(&reverse, &edges, &mut 1).unwrap();
        assert_eq!(
            serde_json::to_value(&links).unwrap()[0]["to_field"],
            "first_name"
        );
        assert_eq!(links.len(), 1);
    }

    #[test]
    fn caller_join_constant_does_not_inherit_the_predicate_key() {
        let mut request = prepared_join(false);
        request.root.text = request.root.text.replace(
            "emit first_name = r.first_name",
            r#"emit first_name = "fixed""#,
        );
        let result = evaluate(request, &directory().0).unwrap();
        let call = &result["calls"][0];
        assert_eq!(call["upstream"].as_array().unwrap().len(), 1);
        assert_eq!(call["upstream"][0]["to_field"], "last_name");
        assert!(
            call["crossings"]
                .as_array()
                .unwrap()
                .iter()
                .all(|edge| edge["direction"] != "input" || edge["outer_field"] != "first_name")
        );
    }

    #[test]
    fn upstream_follows_only_typed_inputs_and_charges_each_link_once() {
        let mut request = sample();
        request.root.text = request
            .root
            .text
            .replace(
                "  - type: composition",
                r#"  - type: transform
    name: trim
    input: people
    config:
      cxl: |
        emit first_name = first_name.trim()
  - type: transform
    name: prepare
    input: trim
    config:
      cxl: |
        emit first_name = first_name.trim() + " " + last_name.trim()
  - type: composition"#,
            )
            .replace(
                "name: clean\n    input: people",
                "name: clean\n    input: prepare",
            )
            .replace("names: people", "names: prepare");
        let scratch = directory();
        let result = evaluate(request.clone(), &scratch.0).unwrap();
        let links = result["calls"][0]["upstream"].as_array().unwrap();
        assert_eq!(links.len(), 5, "{links:?}");
        assert!(links.contains(&json!({"from_stage":"trim","from_field":"last_name","from_type":"string","to_stage":"prepare","to_field":"first_name","to_type":"string","kind":"derive"})));
        let plan = parse_config(&request.root.text)
            .unwrap()
            .compile(&CompileContext::new(&scratch.0))
            .unwrap();
        let (_, body) = klinx_core::composition_scope::resolve(&plan, &["clean"]).unwrap();
        let (scope, _) = derive_checked_body_scope(body);
        let mut root = derive_call_site_view(&plan);
        let chain = ["clean".into()];
        let routes = crossings::routes(&plan, &root);
        let edges = crossings::collect(&root, &routes, &chain, body, &scope);
        let reverse = crossings::reverse_routes(&root, &routes);
        assert!(crossings::upstream(&reverse, &edges, &mut 4).is_err());
        let mut remaining = 5;
        assert_eq!(
            crossings::upstream(&reverse, &edges, &mut remaining)
                .unwrap()
                .len(),
            5
        );
        assert_eq!(remaining, 0);
        for field in &mut root
            .stages
            .iter_mut()
            .find(|s| s.id == "people")
            .unwrap()
            .fields
        {
            field.ty = None;
        }
        let routes = crossings::routes(&plan, &root);
        let reverse = crossings::reverse_routes(&root, &routes);
        let edges = crossings::collect(&root, &routes, &chain, body, &scope);
        assert_eq!(
            crossings::upstream(&reverse, &edges, &mut 3).unwrap().len(),
            3
        );
    }

    #[test]
    fn downstream_requires_typed_crossings_and_shares_the_response_budget() {
        let request = transformed();
        let scratch = directory();
        evaluate(request.clone(), &scratch.0).unwrap();
        let plan = parse_config(&request.root.text)
            .unwrap()
            .compile(&CompileContext::new(&scratch.0))
            .unwrap();
        let (_, body) = klinx_core::composition_scope::resolve(&plan, &["clean"]).unwrap();
        let (scope, _) = derive_checked_body_scope(body);
        let mut root = derive_call_site_view(&plan);
        let chain = ["clean".into()];
        let routes = crossings::routes(&plan, &root);
        let edges = crossings::collect(&root, &routes, &chain, body, &scope);
        let mut remaining = 12;
        assert!(crossings::downstream(&routes, &edges, &mut remaining).is_err());
        let mut remaining = 13;
        assert_eq!(
            crossings::downstream(&routes, &edges, &mut remaining)
                .unwrap()
                .len(),
            13
        );
        assert_eq!(remaining, 0);

        let stage = root.stages.iter_mut().find(|s| s.id == "next").unwrap();
        for field in &mut stage.fields {
            field.ty = None;
        }
        let routes = crossings::routes(&plan, &root);
        let edges = crossings::collect(&root, &routes, &chain, body, &scope);
        assert_eq!(edges.len(), 2);
        assert!(
            crossings::downstream(&routes, &edges, &mut remaining)
                .unwrap()
                .is_empty()
        );
    }

    #[test]
    fn repeated_calls_keep_root_transforms_separate() {
        let mut request = transformed();
        duplicate_source(&mut request);
        let (_, tail) = request
            .root
            .text
            .split_once("  - type: composition")
            .unwrap();
        request.root.text.push_str(&format!(
            "\n  - type: composition{}",
            tail.replace("people", "others")
                .replace("name: clean\n", "name: second\n")
                .replace("input: clean\n", "input: second\n")
                .replace("next", "second_next")
                .replace("finish", "second_finish")
        ));
        let result = evaluate(request, &directory().0).unwrap();
        for (idx, stages) in [
            ["next", "finish", "cleaned_people"],
            ["second_next", "second_finish", "cleaned_others"],
        ]
        .iter()
        .enumerate()
        {
            let links = result["calls"][idx]["downstream"].as_array().unwrap();
            assert_eq!(links.len(), 13);
            for link in links {
                assert!(
                    stages
                        .windows(2)
                        .any(|pair| link["from_stage"] == pair[0] && link["to_stage"] == pair[1])
                );
            }
        }
    }

    #[test]
    fn caller_aggregate_traces_folded_values_without_group_keys() {
        let mut request = sample();
        request.root.text = request.root.text.replace(
            "  - type: sink\n    name: cleaned_people\n    input: clean",
            r#"  - type: aggregate
    name: totals
    input: clean
    config:
      group_by: [last_name]
      cxl: |
        emit last_name = last_name
        emit names_count = count(full_name)
  - type: sink
    name: cleaned_people
    input: totals"#,
        );
        let result = evaluate(request, &directory().0).unwrap();
        let call = &result["calls"][0];
        let outputs = call["crossings"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|c| c["direction"] == "output")
            .collect::<Vec<_>>();
        assert_eq!(outputs.len(), 1, "{call}");
        assert_eq!(outputs[0]["inner_field"], "full_name");
        assert_eq!(outputs[0]["outer_stage"], "totals");
        assert_eq!(outputs[0]["outer_field"], "names_count");
        assert_eq!(outputs[0]["kind"], "derive");
        assert_eq!(outputs[0]["inner_type"], "string");
        let links = call["downstream"].as_array().unwrap();
        assert_eq!(links.len(), 1);
        assert_eq!(links[0]["from_field"], "names_count");
        assert_eq!(links[0]["to_stage"], "cleaned_people");
        assert_eq!(links[0]["kind"], "copy");
    }

    #[test]
    fn caller_aggregate_supplies_a_second_composition_by_typed_field() {
        let mut request = sample();
        request.root.text = request.root.text.replace(
            "  - type: sink\n    name: cleaned_people\n    input: clean",
            r#"  - type: transform
    name: prepared
    input: clean
    config:
      cxl: |
        emit label = full_name.trim()
  - type: aggregate
    name: totals
    input: prepared
    config:
      group_by: [last_name]
      cxl: |
        emit last_name = last_name
        emit names_count = count(label)
  - type: composition
    name: summarize
    input: totals
    use: ./compositions/summary.comp.yaml
    inputs:
      counts: totals
  - type: sink
    name: cleaned_people
    input: summarize"#,
        );
        request.contracts.push(draft(
            "dir/compositions/summary.comp.yaml",
            r#"_compose:
  name: summary
  inputs:
    counts:
      schema:
        - { name: names_count, type: int }
  outputs:
    result: report
  config_schema: {}
nodes:
  - type: transform
    name: report
    input: counts
    config:
      cxl: |
        emit doubled = names_count * 2
"#,
        ));
        let result = evaluate(request, &directory().0).unwrap();
        let first = result["calls"][0]["downstream"].as_array().unwrap();
        let second = result["calls"][1]["upstream"].as_array().unwrap();
        assert_eq!(first, second);
        assert_eq!(second.len(), 1, "{result}");
        assert_eq!(second[0]["from_field"], "label");
        assert_eq!(second[0]["to_field"], "names_count");
        assert_eq!(second[0]["kind"], "derive");
    }

    #[test]
    fn caller_merge_supplies_a_named_composition_input() {
        let mut request = sample();
        request.root.text = request
            .root
            .text
            .replace(
                "name: clean\n    input: people",
                "name: clean\n    input: gathered",
            )
            .replace("names: people", "names: gathered")
            .replace(
                "  - type: composition",
                r#"  - type: route
    name: choose
    input: people
    config:
      mode: exclusive
      conditions:
        selected: 'first_name == "Amy"'
      default: remaining
  - type: merge
    name: gathered
    inputs:
      - choose.selected
      - choose.remaining
    config: {mode: concat}
  - type: composition"#,
            );
        let result = evaluate(request, &directory().0).unwrap();
        let links = result["calls"][0]["upstream"].as_array().unwrap();
        for field in ["first_name", "last_name"] {
            for branch in ["selected", "remaining"] {
                assert!(links.iter().any(|l| l["from_port"] == branch
                    && l["to_stage"] == "gathered"
                    && l["to_field"] == field
                    && l["kind"] == "copy"));
            }
        }
    }

    fn merged_calls(split: bool) -> Request {
        let mut request = sample();
        let fragment = if split {
            r#"  - type: route
    name: choose
    input: clean
    config:
      mode: exclusive
      conditions:
        selected: 'name_key == "amy_lee"'
      default: remaining
  - type: merge
    name: gathered
    inputs: [choose.selected, choose.remaining]
    config: {mode: concat}
"#
        } else {
            r#"  - type: composition
    name: again
    input: people
    use: ./compositions/clean_names.comp.yaml
    inputs: {names: people}
  - type: merge
    name: gathered
    inputs: [clean, again]
    config: {mode: concat}
"#
        };
        request.root.text = request
            .root
            .text
            .replace("  - type: sink", &format!("{fragment}  - type: sink"))
            .replace(
                "name: cleaned_people\n    input: clean",
                "name: cleaned_people\n    input: gathered",
            );
        request
    }

    #[test]
    fn caller_merge_preserves_both_arms_and_independent_consumers() {
        let mut request = merged_calls(true);
        request.root.text.push_str(
            r#"
  - type: sink
    name: archive
    input: gathered
    config: {name: archive, type: csv, path: ./archive.csv}
"#,
        );
        let result = evaluate(request, &directory().0).unwrap();
        let links = result["calls"][0]["downstream"].as_array().unwrap();
        let full: Vec<_> = links
            .iter()
            .filter(|l| l["from_field"] == "full_name")
            .collect();
        assert_eq!(full.len(), 4, "{result}");
        for port in ["selected", "remaining"] {
            assert!(
                full.iter()
                    .any(|l| l["from_port"] == port && l["to_stage"] == "gathered")
            );
        }
        for consumer in ["cleaned_people", "archive"] {
            assert!(
                full.iter()
                    .any(|l| l["from_stage"] == "gathered" && l["to_stage"] == consumer)
            );
        }
        assert!(
            full.iter()
                .all(|l| l["kind"] == "copy" && l["to_field"] == "full_name")
        );
    }

    #[test]
    fn caller_merge_distinguishes_both_invocations_and_rejects_mismatched_rows() {
        let request = merged_calls(false);
        let scratch = directory();
        let result = evaluate(request.clone(), &scratch.0).unwrap();
        for call in result["calls"].as_array().unwrap() {
            assert!(
                call["crossings"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|l| l["inner_field"] == "full_name"
                        && l["outer_stage"] == "gathered"
                        && l["kind"] == "copy"),
                "{result}"
            );
        }
        let plan = parse_config(&request.root.text)
            .unwrap()
            .compile(&CompileContext::new(&scratch.0))
            .unwrap();
        let mut root = derive_call_site_view(&plan);
        let again = root.stages.iter_mut().find(|s| s.id == "again").unwrap();
        again
            .fields
            .iter_mut()
            .find(|f| f.name == "full_name")
            .unwrap()
            .ty = Some("int".into());
        let routes = crossings::routes(&plan, &root);
        assert!(!routes.forward["clean"].contains_key("full_name"));
        assert!(!routes.forward["gathered"].contains_key("full_name"));
        assert!(routes.forward["clean"].contains_key("first_name"));
    }

    #[test]
    fn caller_routes_preserve_each_named_output() {
        for (input, consumer) in [("clean", "next"), ("next", "finish")] {
            let mut request = transformed();
            request.root.text = request.root.text.replace(
                &format!("  - type: transform\n    name: {consumer}\n    input: {input}"),
                &format!(
                    r#"  - type: route
    name: choose
    input: {input}
    config:
      mode: exclusive
      conditions:
        match_name: 'first_name == "Joe"'
      default: other
  - type: transform
    name: {consumer}
    input: choose.match_name"#
                ),
            );
            request.root.text.push_str(
                r#"
  - type: sink
    name: remaining
    input: choose.other
    config:
      name: remaining
      type: csv
      path: ./data/remaining.csv
"#,
            );
            let result = evaluate(request, &directory().0).unwrap();
            let call = &result["calls"][0];
            let links = call["downstream"].as_array().unwrap();
            let entries = if input == "clean" {
                call["crossings"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .filter(|c| c["outer_stage"] == "choose")
                    .collect::<Vec<_>>()
            } else {
                links.iter().filter(|l| l["to_stage"] == "choose").collect()
            };
            // The predicate on first_name must not create value dependencies
            // on any of the other fields that pass through the Route.
            assert_eq!(entries.len(), if input == "clean" { 4 } else { 5 });
            let (source, target) = if input == "clean" {
                ("inner_field", "outer_field")
            } else {
                ("from_field", "to_field")
            };
            assert!(
                entries
                    .iter()
                    .all(|link| link["kind"] == "copy" && link[source] == link[target])
            );
            for (branch, target) in [("match_name", consumer), ("other", "remaining")] {
                assert!(
                    links.iter().any(|l| l["from_stage"] == "choose"
                        && l["from_port"] == branch
                        && l["to_stage"] == target
                        && l["from_field"] == "first_name"
                        && l["to_field"] == "first_name"),
                    "{call}"
                );
            }
            assert!(links.iter().all(|l| l["from_stage"] != "choose"
                || (l["to_stage"] == consumer && l["from_port"] == "match_name")
                || (l["to_stage"] == "remaining" && l["from_port"] == "other")));
        }
    }

    fn culled(input: &str, consumer: &str) -> Request {
        let mut request = transformed();
        request.root.text = request.root.text.replace(
            &format!("  - type: transform\n    name: {consumer}\n    input: {input}"),
            &format!(
                r#"  - type: cull
    name: prune
    input: {input}
    config:
      partition_by: [last_name]
      removed_to: dropped
      rules:
        - name: skip_joe
          drop_group_when: "sum(if first_name == 'Joe' then 1 else 0) > 0"
  - type: transform
    name: {consumer}
    input: prune"#
            ),
        );
        request.root.text.push_str(
            r#"
  - type: sink
    name: removed
    input: prune.dropped
    config:
      name: removed
      type: csv
      path: ./data/removed.csv
"#,
        );
        request
    }

    #[test]
    fn caller_cull_preserves_kept_and_removed_ports() {
        for (input, consumer) in [("clean", "next"), ("next", "finish")] {
            let request = culled(input, consumer);
            let mut explicit = request.clone();
            explicit.root.text = explicit
                .root
                .text
                .replace("input: prune\n", "input: prune.main\n");
            let qualified = evaluate(explicit, &directory().0).unwrap();
            let result = evaluate(request, &directory().0).unwrap();
            let call = &result["calls"][0];
            assert_eq!(call, &qualified["calls"][0]);
            let links = call["downstream"].as_array().unwrap();
            let entries: Vec<_> = if input == "clean" {
                call["crossings"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .filter(|c| c["outer_stage"] == "prune")
                    .map(|c| (&c["inner_field"], &c["outer_field"], &c["kind"]))
                    .collect()
            } else {
                links
                    .iter()
                    .filter(|l| l["to_stage"] == "prune")
                    .map(|l| (&l["from_field"], &l["to_field"], &l["kind"]))
                    .collect()
            };
            assert!(!entries.is_empty());
            assert!(
                entries
                    .iter()
                    .all(|(from, to, kind)| from == to && *kind == "copy")
            );
            for (branch, target) in [("main", consumer), ("dropped", "removed")] {
                assert!(
                    links.iter().any(|l| l["from_stage"] == "prune"
                        && l["from_port"] == branch
                        && l["to_stage"] == target
                        && l["from_field"] == "first_name"
                        && l["to_field"] == "first_name"),
                    "{call}"
                );
            }
        }
    }

    #[test]
    fn caller_cull_rejects_ambiguous_main_and_mismatched_types() {
        let request = culled("clean", "next");
        let mut ambiguous = request.clone();
        ambiguous.root.text = ambiguous.root.text.replace("dropped", "main");
        let result = evaluate(ambiguous, &directory().0).unwrap();
        assert_eq!(result["calls"][0]["downstream"], json!([]));

        let scratch = directory();
        evaluate(request.clone(), &scratch.0).unwrap();
        let plan = parse_config(&request.root.text)
            .unwrap()
            .compile(&CompileContext::new(&scratch.0))
            .unwrap();
        let mut root = derive_call_site_view(&plan);
        root.stages
            .iter_mut()
            .find(|s| s.id == "prune")
            .unwrap()
            .fields
            .iter_mut()
            .find(|r| r.name == "first_name")
            .unwrap()
            .ty = Some("int".into());
        let routes = crossings::routes(&plan, &root);
        assert!(!routes.forward["clean"].contains_key("first_name"));
        assert!(routes.forward["clean"].contains_key("last_name"));
    }

    #[test]
    fn ambiguous_output_stops_before_transform() {
        let mut request = transformed();
        request.contracts[0].text = request.contracts[0].text.replace(
            "cleaned: normalize_names",
            "cleaned: normalize_names\n    also: normalize_names",
        );
        let result = evaluate(request, &directory().0).unwrap();
        assert_eq!(result["calls"][0]["crossings"].as_array().unwrap().len(), 2);
        assert_eq!(result["calls"][0]["downstream"], json!([]));
    }
}
