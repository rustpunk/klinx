//! Native recovery and composition parsing around the portable YAML model.
pub use klinx_core::sync::*;
use std::num::NonZeroU32;
use std::path::Path;

use clinker_core_types::span::FileId;
use clinker_plan::config::PipelineConfig;
use clinker_plan::config::composition::CompositionFile;

use crate::pipeline_view::{PipelineView, derive_composition_view};

/// Parse a composition document, returning its canvas DAG view (best-effort) and
/// any validation errors.
///
/// Used instead of [`parse_yaml`] for `_compose:` documents so they validate as
/// compositions — opening a `.comp.yaml` no longer fails with the spurious
/// "missing required key: pipeline". Two outputs, decoupled to match the two
/// user-facing needs:
/// - **view**: the body DAG to render. On a clean parse it comes from the typed
///   nodes; if the `_compose:` signature fails strict validation (e.g. schema
///   drift) we still recover the body graph via [`body_dag_view`] so the canvas
///   isn't blank.
/// - **errors**: the strict composition validation errors for the editor,
///   refined through [`crate::parse_diagnostics`] just like the pipeline path.
pub fn parse_composition(yaml: &str) -> (Option<PipelineView>, Vec<String>) {
    let file_id = FileId::new(NonZeroU32::new(1).expect("1 is non-zero"));
    match CompositionFile::parse(yaml, file_id, std::path::PathBuf::new()) {
        Ok(comp) => (Some(derive_composition_view(&comp)), Vec::new()),
        Err(e) => (
            body_dag_view(yaml),
            crate::parse_diagnostics::refine(yaml, vec![e.to_string()]),
        ),
    }
}

/// Best-effort body DAG when strict composition parse fails: reframe the
/// top-level `nodes:` block (identical taxonomy to a pipeline's) under a
/// synthetic `pipeline:` header and run the tolerant partial parser, so the
/// graph still renders while the `_compose:` signature errors are surfaced
/// separately. Returns `None` when the document has no `nodes:` block to recover.
fn body_dag_view(yaml: &str) -> Option<PipelineView> {
    let nodes_at = yaml.lines().position(|line| line.starts_with("nodes:"))?;
    let mut doc = String::from("pipeline:\n  name: composition\n");
    for line in yaml.lines().skip(nodes_at) {
        doc.push_str(line);
        doc.push('\n');
    }
    match clinker_exec::partial::parse_partial_config(&doc) {
        Ok(partial) => Some(crate::pipeline_view::derive_partial_pipeline_view(&partial)),
        Err(_) => None,
    }
}

/// Result of parsing a pipeline YAML.
pub struct ResolvedPipeline {
    pub resolved: PipelineConfig,
}

/// Parse YAML to a ResolvedPipeline. `_workspace_root` is accepted for API
/// compatibility but unused.
pub fn parse_and_resolve_yaml(
    yaml: &str,
    _workspace_root: Option<&Path>,
) -> Result<ResolvedPipeline, Vec<String>> {
    let resolved = parse_yaml(yaml)?;
    Ok(ResolvedPipeline { resolved })
}

#[allow(clippy::large_enum_variant)]
pub enum ParseResult {
    Complete(ResolvedPipeline),
    Partial(clinker_exec::partial::PartialPipelineConfig),
    Failed(Vec<String>),
}

pub fn try_parse_yaml(yaml: &str, workspace_root: Option<&Path>) -> ParseResult {
    if let Ok(resolved) = parse_and_resolve_yaml(yaml, workspace_root) {
        return ParseResult::Complete(resolved);
    }
    match clinker_exec::partial::parse_partial_config(yaml) {
        Ok(mut partial) => {
            partial.errors = crate::parse_diagnostics::refine(yaml, partial.errors);
            ParseResult::Partial(partial)
        }
        Err(e) => ParseResult::Failed(crate::parse_diagnostics::refine(yaml, vec![e])),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A current-schema composition (engine fixture shape): one `combine` body
    /// node behind two input ports.
    const VALID_COMP: &str = r#"_compose:
  name: combine_enrich
  inputs:
    orders:
      schema:
        - { name: order_id, type: string }
        - { name: product_id, type: string }
    products:
      schema:
        - { name: product_id, type: string }
        - { name: name, type: string }
  outputs:
    enriched: enrich_combine
  config_schema: {}

nodes:
  - type: combine
    name: enrich_combine
    input:
      orders: orders
      products: products
    config:
      where: "orders.product_id == products.product_id"
      match: first
      on_miss: null_fields
      cxl: |
        emit order_id = orders.order_id
        emit product_name = products.name
      propagate_ck: driver
"#;

    #[test]
    fn detects_composition_by_root_key() {
        assert!(is_composition_yaml(VALID_COMP));
        assert!(is_composition_yaml("_compose:\n  name: x\nnodes: []\n"));
        assert!(!is_composition_yaml("pipeline:\n  name: x\nnodes: []\n"));
        // An indented `_compose:` (e.g. inside a cxl block) is not the root key.
        assert!(!is_composition_yaml(
            "pipeline:\n  cxl: |\n    _compose: nope\n"
        ));
    }

    #[test]
    fn valid_composition_renders_body_dag_without_errors() {
        let (view, errors) = parse_composition(VALID_COMP);
        assert!(
            errors.is_empty(),
            "valid composition should not error: {errors:?}"
        );
        let view = view.expect("composition should yield a DAG view");
        // 2 input ports (orders, products) + 1 body node (enrich_combine) +
        // 1 output port (enriched) = 4 boundary-and-body stages.
        assert_eq!(
            view.stages.len(),
            4,
            "2 input ports + 1 body node + 1 output port"
        );
    }

    #[test]
    fn composition_is_not_misparsed_as_pipeline() {
        // The spurious "missing required key: pipeline" must not appear for a
        // composition: it is routed to the composition parser instead.
        let (_view, errors) = parse_composition(VALID_COMP);
        assert!(!errors.iter().any(|e| e.contains("pipeline")));
    }

    /// Every bundled example composition must parse cleanly against the pinned
    /// engine schema and render the full contract — guards the example workspace
    /// against silent schema drift (the reason the originals stopped rendering).
    ///
    /// The exact stage count is derived per file from the parsed signature +
    /// body (`inputs + body nodes + outputs`) rather than hardcoded, so adding
    /// an example composition keeps the assertion specific without edits here.
    #[test]
    fn bundled_example_compositions_parse_and_render() {
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../examples/pipelines/compositions");
        let mut checked = 0;
        for entry in std::fs::read_dir(&dir).expect("compositions dir exists") {
            let path = entry.unwrap().path();
            if path.extension().and_then(|e| e.to_str()) != Some("yaml") {
                continue;
            }
            let yaml = std::fs::read_to_string(&path).unwrap();
            assert!(is_composition_yaml(&yaml), "{path:?} not detected as comp");
            let (view, errors) = parse_composition(&yaml);
            assert!(errors.is_empty(), "{path:?} must parse cleanly: {errors:?}");
            let view = view.expect("composition view");

            // Expected = input ports + body nodes + output ports, computed from
            // the same parse the renderer consumes.
            let comp = CompositionFile::parse(
                &yaml,
                FileId::new(NonZeroU32::new(1).expect("nonzero")),
                std::path::PathBuf::new(),
            )
            .expect("composition re-parses for count check");
            let expected =
                comp.signature.inputs.len() + comp.nodes.len() + comp.signature.outputs.len();
            assert_eq!(
                view.stages.len(),
                expected,
                "{path:?} must render every input port, body node, and output port"
            );
            checked += 1;
        }
        assert!(
            checked >= 5,
            "expected the bundled example comps, got {checked}"
        );
    }
}
