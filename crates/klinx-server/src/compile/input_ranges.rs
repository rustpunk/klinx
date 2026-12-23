//! Map undeclared inputs back to authored YAML without parsing diagnostic prose.
use super::{PipelineConfig, PipelineNode};
use clinker_core_types::DiagnosticPayload;
use clinker_plan::{config::NodeInput, yaml::Spanned};
use std::{collections::HashMap, ops::Range};

type Site = (u32, String, Option<String>, String);

#[derive(Default)]
pub(super) struct InputRanges(HashMap<Site, Option<Range<u32>>>);

impl InputRanges {
    pub(super) fn collect(text: &str, config: &PipelineConfig) -> Self {
        // Interpolation can shift byte offsets even inside earlier comments.
        let mut sites = Self::default();
        let raw;
        let mut authored = Vec::new();
        let interpolate = text.contains("$$") || text.contains("${");
        if interpolate {
            let Ok(parsed) = clinker_plan::yaml::from_str::<PipelineConfig>(text) else {
                return Self::default();
            };
            raw = parsed;
            visit_inputs(&raw, |key, input| authored.push((key, input)));
        }
        // Index by the compiled identity. Expansion may make two inputs
        // identical, or make one look like a different authored reference.
        let mut authored = authored.into_iter();
        visit_inputs(config, |key, compiled| {
            let input = if interpolate {
                authored
                    .next()
                    .filter(|(original, _)| *original == key)
                    .map(|(_, input)| input)
            } else {
                Some(compiled)
            };
            // Two identical merge inputs on one line are indistinguishable.
            sites
                .0
                .entry(key)
                .and_modify(|r| *r = None)
                .or_insert_with_key(|(_, _, _, reference)| {
                    let input = input?;
                    if input.referenced != input.defined {
                        return None;
                    }
                    let span = input.referenced.span();
                    let start = u32::try_from(span.byte_offset()?).ok()?;
                    let end = start.checked_add(u32::try_from(span.byte_len()?).ok()?)?;
                    let token = text.get(start as usize..end as usize)?;
                    // Quoted spans can include a trailing YAML comment.
                    // Require the literal spelling. Escapes and folded
                    // scalars don't have a safe direct selection here.
                    if reference.is_empty() || reference.contains(['\r', '\n']) {
                        return None;
                    }
                    let quote = token.chars().next().filter(|c| matches!(c, '\'' | '"'));
                    let literal = match quote {
                        Some(q) => format!("{q}{reference}{q}"),
                        None => reference.clone(),
                    };
                    let tail = token.strip_prefix(&literal)?;
                    if !tail.trim().is_empty() && !tail.trim_start().starts_with('#') {
                        return None;
                    }
                    Some(start..start + u32::try_from(literal.len()).ok()?)
                });
        });
        sites
    }

    pub(super) fn get(&self, line: u32, payload: Option<&DiagnosticPayload>) -> Option<Range<u32>> {
        let Some(DiagnosticPayload::InputRefUndeclared {
            consumer,
            qualifier,
            reference,
        }) = payload
        else {
            return None;
        };
        self.0
            .get(&(line, consumer.clone(), qualifier.clone(), reference.clone()))
            .cloned()
            .flatten()
    }
}

fn visit_inputs<'a>(
    config: &'a PipelineConfig,
    mut visit: impl FnMut(Site, &'a Spanned<NodeInput>),
) {
    for node in &config.nodes {
        let mut add = |qualifier: Option<&str>, input: &'a Spanned<NodeInput>| {
            let reference = match &input.value {
                NodeInput::Single(name) => name.clone(),
                NodeInput::Port { node, port } => format!("{node}.{port}"),
            };
            let key = (
                input.referenced.line() as u32,
                node.value.name().to_owned(),
                qualifier.map(str::to_owned),
                reference,
            );
            visit(key, input);
        };
        match &node.value {
            PipelineNode::Transform { header, .. }
            | PipelineNode::Aggregate { header, .. }
            | PipelineNode::Route { header, .. }
            | PipelineNode::Reshape { header, .. }
            | PipelineNode::Cull { header, .. }
            | PipelineNode::Sink { header, .. } => add(None, &header.input),
            PipelineNode::Merge { header, .. } => {
                for input in &header.inputs {
                    add(None, input);
                }
            }
            PipelineNode::Combine { header, .. } => {
                for (arm, input) in &header.input {
                    add(Some(arm), input);
                }
            }
            PipelineNode::Envelope { header, .. } => {
                add(None, &header.body);
                for input in [&header.header, &header.trailer].into_iter().flatten() {
                    add(None, input);
                }
            }
            _ => {}
        }
    }
}
