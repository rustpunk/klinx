//! Structural search over the declared nodes of a parsed pipeline or standalone composition.
use crate::pipeline_view::{node_cxl, stage_kind_for_node};
use clinker_plan::config::{PipelineConfig, PipelineNode, composition::CompositionFile};

/// One stage in document order. Detail contains only the bounded pipeline or composition name.
#[derive(Debug, PartialEq, Eq)]
pub struct StageMatch {
    pub stage: String,
    pub stage_type: String,
    pub detail: String,
}

enum Filter<'a> {
    Name(&'a str),
    Kind(&'a str),
    Pipeline(&'a str),
    NamedKind(&'static str, &'a str),
    Expression(&'a str),
    Field(&'a str),
}

fn parse(query: &str) -> Option<Vec<Filter<'_>>> {
    let query = query.trim();
    if !query.contains(':') {
        return (!query.is_empty()).then(|| vec![Filter::Name(query)]);
    }
    query
        .split_whitespace()
        .map(|term| {
            let (key, value) = term.split_once(':')?;
            if value.is_empty() {
                return None;
            }
            Some(match key {
                "stage" => Filter::Name(value),
                "type" => Filter::Kind(value),
                "pipeline" => Filter::Pipeline(value),
                "input" => Filter::NamedKind("source", value),
                "transform" => Filter::NamedKind("transform", value),
                "output" => Filter::NamedKind("output", value),
                "expr" => Filter::Expression(value),
                "field" => Filter::Field(value),
                _ => return None,
            })
        })
        .collect()
}

/// Accept a bare stage name or whitespace-separated key/value filters.
pub fn valid_query(query: &str) -> bool {
    parse(&query.to_lowercase()).is_some()
}

/// Match all filters on the same node using case-insensitive literal substrings.
/// The 101st result lets callers indicate truncation after 100 hits.
pub fn matches(config: &PipelineConfig, query: &str) -> Vec<StageMatch> {
    match_nodes(
        &config.pipeline.name,
        config.nodes.iter().map(|node| &node.value),
        query,
    )
}

/// Search only declared body stages. The pipeline filter names the enclosing
/// composition. Nested calls and ambiguous stage identities require omission.
pub fn composition_matches(file: &CompositionFile, query: &str) -> Option<Vec<StageMatch>> {
    let mut names = std::collections::HashSet::new();
    if file.nodes.iter().any(|node| {
        matches!(node.value, PipelineNode::Composition { .. }) || !names.insert(node.value.name())
    }) {
        return None;
    }
    Some(match_nodes(
        &file.signature.name,
        file.nodes.iter().map(|node| &node.value),
        query,
    ))
}

fn match_nodes<'a>(
    document: &str,
    nodes: impl Iterator<Item = &'a PipelineNode>,
    query: &str,
) -> Vec<StageMatch> {
    let query = query.to_lowercase();
    let Some(filters) = parse(&query) else {
        return Vec::new();
    };
    let pipeline = document.to_lowercase();
    let detail = &document[..document.floor_char_boundary(120)];
    nodes
        .filter_map(|node| {
            let name = node.name().to_lowercase();
            let kind = stage_kind_for_node(node).kind_attr();
            let mut expression = None;
            filters
                .iter()
                .all(|filter| match *filter {
                    Filter::Name(value) => name.contains(value),
                    Filter::Kind(value) => kind.contains(value),
                    Filter::Pipeline(value) => pipeline.contains(value),
                    Filter::NamedKind(expected, value) => kind == expected && name.contains(value),
                    Filter::Expression(value) => node_cxl(node).is_some_and(|cxl| {
                        expression
                            .get_or_insert_with(|| cxl.to_lowercase())
                            .contains(value)
                    }),
                    Filter::Field(value) => match node {
                        PipelineNode::Source { config, .. } => config
                            .schema
                            .bound_columns()
                            .unwrap_or_default()
                            .iter()
                            .any(|column| column.name.to_lowercase().contains(value)),
                        _ => false,
                    },
                })
                .then(|| StageMatch {
                    stage: node.name().to_owned(),
                    stage_type: kind.to_owned(),
                    detail: detail.to_owned(),
                })
        })
        .take(101)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sync::parse_yaml;

    fn fixture() -> PipelineConfig {
        let yaml =
            crate::templates::strip_template_block(include_str!("templates/csv_transform.yaml"));
        parse_yaml(&yaml).unwrap()
    }

    #[test]
    fn matches_node_identity_and_declared_fields_only() {
        let config = fixture();
        assert_eq!(
            matches(
                &config,
                "PIPELINE:csv INPUT:our TYPE:Sour field:FIRST field:last"
            ),
            [StageMatch {
                stage: "source".into(),
                stage_type: "source".into(),
                detail: "csv-transform".into()
            }]
        );
        for query in [
            "field:string",
            "field:input.csv",
            "field:full_name",
            "field:status output:result",
            "expr:input.csv",
            "stage:.*",
            "pipeline:other stage:source",
        ] {
            assert!(matches(&config, query).is_empty(), "{query}");
        }
    }

    #[test]
    fn composition_filters_match_one_body_node_and_exclude_contract_ports() {
        let comp = CompositionFile::parse(
            include_str!("../../../examples/pipelines/compositions/fiscal_date.comp.yaml"),
            clinker_core_types::span::FileId::new(std::num::NonZeroU32::MIN),
            std::path::PathBuf::new(),
        )
        .unwrap();
        let hits =
            composition_matches(&comp, "pipeline:FISCAL transform:compute expr:month()").unwrap();
        assert_eq!(
            hits.iter()
                .map(|hit| hit.stage.as_str())
                .collect::<Vec<_>>(),
            ["compute_fiscal_year", "compute_fiscal_quarter"]
        );
        assert!(
            hits.iter()
                .all(|hit| hit.detail == "fiscal_date" && hit.stage_type == "transform")
        );
        for query in [
            "stage:dates",
            "stage:derived",
            "field:invoice_date",
            "pipeline:other",
            "stage:period expr:month()",
        ] {
            assert!(
                composition_matches(&comp, query).unwrap().is_empty(),
                "{query}"
            );
        }
    }

    #[test]
    fn combines_filters_in_document_order() {
        let config = fixture();
        assert_eq!(
            matches(&config, "  AcTiVe  "),
            matches(&config, "transform:filter expr:STATUS expr:active")
        );
        assert_eq!(matches(&config, "  AcTiVe  ")[0].stage, "filter_active");
        assert_eq!(matches(&config, "output:ULT")[0].stage, "result");
        assert_eq!(
            matches(&config, "pipeline:TRANS")
                .into_iter()
                .map(|hit| hit.stage)
                .collect::<Vec<_>>(),
            ["source", "filter_active", "compute_fields", "result"]
        );
    }

    #[test]
    fn expression_blocks_are_independent_of_transform_name_filter() {
        let config = parse_yaml(include_str!(
            "../../../examples/pipelines/invoice_daily_rollup.yaml"
        ))
        .unwrap();
        let hits = matches(&config, "type:aggregate stage:daily expr:SUM(amount)");
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].stage, "daily_totals");
        assert_eq!(hits[0].stage_type, "aggregate");
        assert!(matches(&config, "transform:daily").is_empty());
    }

    #[test]
    fn rejects_malformed_or_unknown_filters_as_a_whole() {
        let config = fixture();
        assert!(valid_query("Stage:result type:output"));
        for query in [
            " ",
            "stage:",
            ":source",
            "source stage:source",
            "input:source invalid:x",
        ] {
            assert!(!valid_query(query));
            assert!(matches(&config, query).is_empty());
        }
    }

    #[test]
    fn limits_results_and_preserves_utf8() {
        let mut config = fixture();
        config.pipeline.name = format!("{}é", "a".repeat(119));
        config.nodes.resize(120, config.nodes[0].clone());
        let hits = matches(&config, "type:source");
        assert_eq!(hits.len(), 101);
        assert_eq!(hits[0].detail, "a".repeat(119));
    }
}
