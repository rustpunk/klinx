use super::{Files, current_schema_syntax, node_needs, settings_need};
use clinker_plan::{
    config::{CxlFieldScope, PipelineConfig, PipelineNode, composition::CompositionFile},
    resources::collect_direct_imports,
    span::SourceDb,
    yaml::{self, Spanned},
};
use std::collections::{BTreeMap, BTreeSet};

type Call = (Vec<String>, String);

/// Validate a closed set of in-memory composition snapshots without discovery.
/// Pass the unpatched parse of `root_text`, checking for NUL and interpolation
/// before parsing. Keys and returned targets are relative to the root folder.
/// Each result pairs a distinct stage chain with its expected signature path.
/// The caller must compare these against the actual compiled bindings.
pub fn composition_inputs(
    root_text: &str,
    root: &PipelineConfig,
    contracts: &BTreeMap<String, String>,
) -> Option<Vec<Call>> {
    composition_bindings(root_text, root, contracts).map(|b| b.calls)
}

/// Validated invocations and the first declared output of each contract.
/// The bound node index alone loses the branch of a qualified output.
pub struct CompositionBindings {
    /// Caller chains paired with contract paths.
    pub calls: Vec<Call>,
    /// Contract path to (output port, original producer reference).
    pub first_outputs: BTreeMap<String, (String, String)>,
}

/// Validate the same closed snapshots as composition_inputs and retain output selectors.
pub fn composition_bindings(
    root_text: &str,
    root: &PipelineConfig,
    contracts: &BTreeMap<String, String>,
) -> Option<CompositionBindings> {
    let mut first_outputs = BTreeMap::new();
    if !(1..=8).contains(&contracts.len())
        || !literal(root_text)
        || !root.body_source_patches.is_empty()
        || settings_need(root_text, root).is_some()
    {
        return None;
    }
    let mut files = SourceDb::new();
    let mut signatures = BTreeSet::new();
    let mut filenames = BTreeSet::new();
    let mut bodies = BTreeMap::new();
    for (key, text) in contracts {
        // Clinker can fall back to a basename lookup. Never admit competing
        // candidates or use that fallback to satisfy a missing relative key.
        if !valid_path(key)
            || key
                .match_indices('/')
                .any(|(i, _)| contracts.contains_key(&key[..i]))
            || !filenames.insert(key.rsplit('/').next()?)
            || !literal(text)
            || !current_schema_syntax(text)
        {
            return None;
        }
        let id = files.insert_in_memory(key.into(), text.clone());
        let body = CompositionFile::parse(text, id, key.into()).ok()?;
        if !body.signature.resources_schema.is_empty() || !signatures.insert(body.signature.name) {
            return None;
        }
        if let Some((port, alias)) = body.signature.outputs.first() {
            first_outputs.insert(
                key.clone(),
                (port.clone(), alias.internal_ref.value.clone()),
            );
        }
        let folder = key.rfind('/').map_or("", |i| &key[..=i]);
        bodies.insert(key.clone(), direct_calls(text, &body.nodes, folder)?);
    }
    let mut result = Vec::new();
    expand(
        &direct_calls(root_text, &root.nodes, "")?,
        &bodies,
        &mut vec![],
        &mut vec![],
        &mut result,
    )?;
    let used = result.iter().map(|(_, path)| path).collect::<BTreeSet<_>>();
    (used.len() == contracts.len()).then_some(CompositionBindings {
        calls: result,
        first_outputs,
    })
}

/// Read literal child paths relative to this file, without resolving any files.
/// Callers must authorize each path and validate the final set with composition_inputs.
pub fn direct_composition_paths(text: &str, contract: bool) -> Option<Vec<String>> {
    if !literal(text) || !current_schema_syntax(text) {
        return None;
    }
    let calls = if contract {
        let mut files = SourceDb::new();
        let name = "body.comp.yaml";
        let id = files.insert_in_memory(name.into(), text.to_owned());
        let body = CompositionFile::parse(text, id, name.into()).ok()?;
        direct_calls(text, &body.nodes, "")?
    } else {
        let root = clinker_plan::config::parse_config(text).ok()?;
        if !root.body_source_patches.is_empty() || settings_need(text, &root).is_some() {
            return None;
        }
        direct_calls(text, &root.nodes, "")?
    };
    Some(calls.into_iter().map(|(_, path)| path).collect())
}

fn literal(text: &str) -> bool {
    !text.contains('\0') && !text.contains("${")
}

fn valid_path(key: &str) -> bool {
    key.ends_with(".comp.yaml")
        && key.split('/').all(|part| {
            !part.is_empty()
                && !part.starts_with('.')
                && part
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || b"._-".contains(&c))
        })
}

type Direct = Vec<(String, String)>;

fn direct_calls(text: &str, nodes: &[Spanned<PipelineNode>], folder: &str) -> Option<Direct> {
    // PathBuf preserves the spelling but loses the location of a YAML alias.
    #[derive(serde::Deserialize)]
    struct Document {
        nodes: Vec<Node>,
    }
    #[derive(serde::Deserialize)]
    struct Node {
        name: Spanned<String>,
        r#use: Option<Spanned<String>>,
    }
    let authored = yaml::from_str::<Document>(text).ok()?;
    if authored.nodes.len() != nodes.len() {
        return None;
    }
    let mut calls = Vec::new();
    let mut names = BTreeSet::new();
    let mut fields = Vec::new();
    for (node, raw) in nodes.iter().zip(authored.nodes) {
        let name = node.value.name();
        if name.trim().is_empty()
            || !names.insert(name)
            || node.referenced != node.defined
            || raw.name.referenced != raw.name.defined
            || raw.name.value != name
        {
            return None;
        }
        node.value.visit_cxl_fields(
            CxlFieldScope::TopLevel,
            node.referenced.span(),
            &mut |field| fields.push(field),
        );
        if let PipelineNode::Composition {
            r#use, resources, ..
        } = &node.value
        {
            let path = raw.r#use?;
            let child = path.value.strip_prefix("./")?;
            if !resources.is_empty()
                || calls.len() >= 32
                || path.referenced != path.defined
                || r#use.to_str()? != path.value
                || !valid_path(child)
            {
                return None;
            }
            calls.push((name.to_owned(), format!("{folder}{child}")));
        } else if node_needs(&node.value, Files::Named).is_some() {
            return None;
        }
    }
    collect_direct_imports(&fields)
        .ok()?
        .is_empty()
        .then_some(calls)
}

fn expand(
    calls: &Direct,
    bodies: &BTreeMap<String, Direct>,
    chain: &mut Vec<String>,
    stack: &mut Vec<String>,
    result: &mut Vec<Call>,
) -> Option<()> {
    for (name, target) in calls {
        if result.len() >= 32 || stack.contains(target) {
            return None;
        }
        chain.push(name.clone());
        stack.push(target.clone());
        result.push((chain.clone(), target.clone()));
        expand(bodies.get(target)?, bodies, chain, stack, result)?;
        stack.pop();
        chain.pop();
    }
    Some(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sync::parse_yaml;

    const LEAF: &str =
        include_str!("../../../../examples/pipelines/compositions/clean_names.comp.yaml");
    const ROOT: &str = "pipeline: {name: demo}\nnodes:\n";
    const CALL: &str =
        "  - {type: composition, name: clean, input: data, use: ./clean.comp.yaml}\n";

    fn check(text: &str, contracts: &[(&str, &str)]) -> Option<Vec<Call>> {
        let root = parse_yaml(text).unwrap();
        let contracts = contracts
            .iter()
            .map(|&(key, text)| (key.to_string(), text.to_string()))
            .collect();
        composition_inputs(text, &root, &contracts)
    }

    #[test]
    fn historical_paths_are_literal_and_relative_to_the_current_document() {
        let root = format!("{ROOT}{CALL}");
        let body = format!("_compose: {{name: outer}}\nnodes:\n{CALL}");
        for (source, contract) in [(&root, false), (&body, true)] {
            assert_eq!(
                direct_composition_paths(source, contract).unwrap(),
                ["clean.comp.yaml"]
            );
            for bad in [
                "../secret",
                "./../secret",
                "/secret",
                "./${name}",
                "./.hidden",
            ] {
                assert!(
                    direct_composition_paths(&source.replace("./clean", bad), contract).is_none()
                );
            }
        }
        assert_eq!(direct_composition_paths(LEAF, true), Some(vec![]));
    }

    #[test]
    fn repeated_calls_keep_distinct_chains_and_resolve_relative_to_each_body() {
        let call = CALL.replace("./clean", "./lib/outer");
        let root = format!("{ROOT}{call}{}", call.replace("name: clean", "name: again"));
        let outer = format!("_compose: {{name: outer}}\nnodes:\n{CALL}");
        let wrapper = "lib/outer.comp.yaml";
        let leaf = "lib/clean.comp.yaml";
        assert_eq!(
            check(&root, &[(wrapper, &outer), (leaf, LEAF)]).unwrap(),
            [
                (vec!["clean".into()], wrapper.into()),
                (vec!["clean".into(), "clean".into()], leaf.into()),
                (vec!["again".into()], wrapper.into()),
                (vec!["again".into(), "clean".into()], leaf.into()),
            ]
        );
        assert!(check(&root, &[(wrapper, &outer), ("clean.comp.yaml", LEAF)]).is_none());
        assert!(!super::super::independent(
            &root,
            &parse_yaml(&root).unwrap()
        ));
    }

    #[test]
    fn rejects_aliases_ambiguous_and_unreachable_inputs() {
        let root = format!("{ROOT}{CALL}");
        let inputs = [("clean.comp.yaml", LEAF)];
        for path in [
            "clean",
            "././clean",
            "./../clean",
            "./lib//clean",
            "/clean",
            "./lib/../clean",
        ] {
            assert!(
                check(&root.replace("./clean", path), &inputs).is_none(),
                "{path}"
            );
        }
        let alias = root
            .replace("pipeline:", "_notes: &target ./clean.comp.yaml\npipeline:")
            .replace("use: ./clean.comp.yaml", "use: *target");
        assert!(check(&alias, &inputs).is_none());
        assert!(check(&format!("{root}{CALL}"), &inputs).is_none());
        assert!(
            check(
                &root,
                &[
                    inputs[0],
                    ("extra.comp.yaml", &LEAF.replace("clean_names", "extra"))
                ]
            )
            .is_none()
        );
        let cycle = format!("_compose: {{name: clean}}\nnodes:\n{CALL}");
        assert!(check(&root, &[("clean.comp.yaml", &cycle)]).is_none());
    }

    #[test]
    fn rejects_external_inputs_and_checks_raw_comments() {
        let root = format!("{ROOT}{CALL}");
        for text in [
            format!("{LEAF}# ${{SECRET}}"),
            format!("{LEAF}# \0"),
            LEAF.replace("emit full_name", "use shared.dates\n        emit full_name"),
        ] {
            assert!(check(&root, &[("clean.comp.yaml", &text)]).is_none());
        }
        let sink = "_compose: {name: out}\nnodes:\n  - type: sink\n    name: target\n    input: data\n    config: {name: target, type: csv, path: ./out.csv}\n";
        assert!(check(&root, &[("clean.comp.yaml", sink)]).is_some());
        assert!(
            check(
                &root,
                &[("clean.comp.yaml", &sink.replace("./out", "/out"))]
            )
            .is_none()
        );
        let unsafe_root = root.replace("name: demo", "name: demo, rules_path: rules");
        assert!(check(&unsafe_root, &[("clean.comp.yaml", LEAF)]).is_none());
    }

    #[test]
    fn contract_limit_and_signature_ambiguity() {
        let mut source = ROOT.to_owned();
        let mut contracts = BTreeMap::new();
        for i in 0..9 {
            source.push_str(&CALL.replace("clean", &format!("clean{i}")));
            contracts.insert(
                format!("clean{i}.comp.yaml"),
                LEAF.replace("clean_names", &format!("names{i}")),
            );
            let root = parse_yaml(&source).unwrap();
            assert_eq!(
                composition_inputs(&source, &root, &contracts).is_some(),
                i < 8
            );
        }
        let two = format!("{ROOT}{CALL}{}", CALL.replace("clean", "second"));
        assert!(
            check(
                &two,
                &[("clean.comp.yaml", LEAF), ("second.comp.yaml", LEAF)]
            )
            .is_none()
        );
    }

    #[test]
    fn bounds_include_every_repeated_instance() {
        let mut root = ROOT.to_string();
        for i in 0..32 {
            root.push_str(&CALL.replace("name: clean", &format!("name: clean{i}")));
        }
        let inputs = [("clean.comp.yaml", LEAF)];
        assert_eq!(check(&root, &inputs).unwrap().len(), 32);
        assert!(check(&format!("{root}{CALL}"), &inputs).is_none());
    }
}
