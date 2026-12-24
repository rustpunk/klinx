//! Portable YAML parsing, editor state and source locations.
use crate::yaml_patch::find_nodes_block_end;
use clinker_plan::config::{PipelineConfig, parse_config};
use std::collections::{HashMap, HashSet};
/// Tracks which view most recently edited the pipeline model.
#[derive(Clone, Copy, PartialEq, Debug, Default)]
pub enum EditSource {
    Yaml,
    Inspector,
    #[default]
    None,
}

/// Parse a YAML string into a `PipelineConfig`.
///
/// On failure the raw engine error is passed through [`crate::parse_diagnostics`]
/// so a recognizable mistake (e.g. a mapping key that lost its colon) gains a
/// hint pointing at the true culprit line before it reaches the editor.
pub fn parse_yaml(yaml: &str) -> Result<PipelineConfig, Vec<String>> {
    parse_config(yaml).map_err(|e| crate::parse_diagnostics::refine(yaml, vec![e.to_string()]))
}

/// Compatibility shim — same as `parse_yaml`.
pub fn parse_yaml_raw_path(yaml: &str) -> Result<PipelineConfig, Vec<String>> {
    parse_yaml(yaml)
}

/// True when the document is a composition (`*.comp.yaml`) rather than a
/// pipeline: it has a top-level `_compose:` key. Pipelines use `pipeline:`; the
/// two are mutually exclusive at the document root. Detected by content (not
/// filename) so the live editor classifies correctly regardless of the tab path.
/// `_compose:` only appears unindented as the root key — any occurrence inside a
/// nested value (e.g. a `cxl` block) is indented and so won't match.
pub fn is_composition_yaml(yaml: &str) -> bool {
    yaml.lines().any(|line| line.starts_with("_compose:"))
}

/// Source range for one node block in the authoritative YAML document.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct YamlNodeRange {
    /// Inclusive 1-based line where the node block starts.
    pub start_line: usize,
    /// Inclusive 1-based line where the node block ends.
    pub end_line: usize,
    /// Byte offset where the node block starts.
    pub start_byte: usize,
    /// Byte offset one past the node block.
    pub end_byte: usize,
}

/// Locate block-sequence markers in the authored YAML. The supplied config must
/// have been parsed from this revision. Refuse partial or ambiguous mappings,
/// including repeated names, because callers look stages up by name.
pub fn yaml_node_starts(yaml: &str, config: &PipelineConfig) -> Option<Vec<usize>> {
    let mut names = HashSet::new();
    if !config.nodes.iter().all(|n| names.insert(n.value.name())) {
        return None;
    }
    yaml_node_positions(yaml, config)
}

/// Locate block-sequence markers in document order. Repeated names are allowed,
/// so callers must match nodes by index.
pub(crate) fn yaml_node_positions(yaml: &str, config: &PipelineConfig) -> Option<Vec<usize>> {
    // Clinker expands environment references and collapses escaped dollars
    // before recording byte offsets, even inside comments. Recover positions
    // from the original bytes only when expansion could change the offsets.
    let raw;
    let nodes = if yaml.contains("$$") || yaml.contains("${") {
        raw = clinker_plan::yaml::from_str::<PipelineConfig>(yaml).ok()?;
        if !raw
            .nodes
            .iter()
            .map(|n| n.value.name())
            .eq(config.nodes.iter().map(|n| n.value.name()))
        {
            return None;
        }
        &raw.nodes
    } else {
        &config.nodes
    };
    let mut starts = Vec::with_capacity(nodes.len());
    for node in nodes {
        let offset = node.referenced.span().byte_offset()? as usize;
        let start = marker_start(yaml, line_start(yaml, offset)?)?;
        if starts.last().is_some_and(|last| *last >= start) {
            return None;
        }
        starts.push(start);
    }
    Some(starts)
}

/// Compute YAML source ranges for each named node.
///
/// The engine stores every parsed node as a spanned `PipelineNode`. Use those
/// spans rather than scanning only source/transform/output helper lists so all
/// node variants get a range and duplicate-like names cannot collide.
pub fn compute_yaml_node_ranges(
    yaml: &str,
    config: &PipelineConfig,
) -> HashMap<String, YamlNodeRange> {
    let Some(starts) = yaml_node_starts(yaml, config) else {
        return HashMap::new();
    };
    let Some(last_start) = starts.last() else {
        return HashMap::new();
    };
    let nodes_end = find_nodes_block_end(yaml, *last_start);
    let mut ranges = HashMap::with_capacity(starts.len());

    for (index, &start_byte) in starts.iter().enumerate() {
        let limit = starts.get(index + 1).copied().unwrap_or(nodes_end);
        let end_byte = crate::yaml_patch::node_trailing_gutter(yaml, start_byte, limit);
        ranges.insert(
            config.nodes[index].value.name().to_string(),
            YamlNodeRange {
                start_line: line_number_at(yaml, start_byte),
                end_line: line_number_at(yaml, end_byte.saturating_sub(1)),
                start_byte,
                end_byte,
            },
        );
    }

    ranges
}

/// Compute YAML line ranges for each named stage (best-effort).
pub fn compute_yaml_ranges(yaml: &str, config: &PipelineConfig) -> HashMap<String, (usize, usize)> {
    compute_yaml_node_ranges(yaml, config)
        .into_iter()
        .map(|(name, range)| (name, (range.start_line, range.end_line)))
        .collect()
}

/// Replace one node block inside a full YAML document.
///
/// The caller supplies a previously-derived range; this helper never parses or
/// serializes the whole config. It preserves all bytes outside the selected
/// block and normalizes the replacement to end with one newline when the
/// original range ended before more document content.
pub fn splice_yaml_node_block(yaml: &str, range: YamlNodeRange, replacement: &str) -> String {
    if yaml.get(range.start_byte..range.end_byte).is_none() {
        return yaml.to_string();
    }

    let crlf = yaml[range.start_byte..range.end_byte].contains("\r\n")
        || (!yaml[range.start_byte..range.end_byte].contains('\n') && yaml.contains("\r\n"));
    let mut normalized = if crlf {
        replacement.replace("\r\n", "\n").replace('\n', "\r\n")
    } else {
        replacement.to_owned()
    };
    if range.end_byte < yaml.len() && !normalized.ends_with('\n') {
        normalized.push_str(if crlf { "\r\n" } else { "\n" });
    }

    let mut out = String::with_capacity(
        yaml.len().saturating_sub(range.end_byte - range.start_byte) + normalized.len(),
    );
    out.push_str(&yaml[..range.start_byte]);
    out.push_str(&normalized);
    out.push_str(&yaml[range.end_byte..]);
    out
}

fn line_start(text: &str, offset: usize) -> Option<usize> {
    Some(text.get(..offset)?.rfind('\n').map_or(0, |idx| idx + 1))
}

/// Find the line that holds a node's `-` marker. The marker can stand alone
/// above the mapping, separated only by blank lines and comments.
fn marker_start(yaml: &str, node_line: usize) -> Option<usize> {
    let indent = |line: &str| line.len() - line.trim_start_matches(' ').len();
    let node = &yaml[node_line..];
    if node.trim_start_matches(' ').starts_with("- ") {
        return Some(node_line);
    }
    let mut start = node_line;
    for line in yaml[..node_line].split_inclusive('\n').rev() {
        start -= line.len();
        let content = line.trim();
        if content.is_empty() || content.starts_with('#') {
            continue;
        }
        let rest = line.trim_start_matches(' ').strip_prefix('-')?;
        let alone = rest.trim().is_empty()
            || (rest.starts_with([' ', '\t']) && rest.trim_start().starts_with('#'));
        return (alone && indent(line) < indent(node)).then_some(start);
    }
    None
}

fn line_number_at(text: &str, offset: usize) -> usize {
    text.as_bytes()[..offset.min(text.len())]
        .iter()
        .copied()
        .filter(|byte| *byte == b'\n')
        .count()
        + 1
}

/// A node edit bound to the exact source that supplied its offsets.
/// Retaining this snapshot allows temporarily invalid drafts without consulting
/// a stale parsed model after another editor changes the document.
#[derive(Clone)]
pub struct ScopedDraft {
    source: String,
    range: YamlNodeRange,
}

impl ScopedDraft {
    /// Resolve the name and offsets from one document revision.
    pub fn open(source: &str, name: &str) -> Option<Self> {
        let config = parse_yaml(source).ok()?;
        let range = *compute_yaml_node_ranges(source, &config).get(name)?;
        Some(Self {
            source: source.to_owned(),
            range,
        })
    }

    /// Check the entire buffer, including bytes outside the selection.
    pub fn matches(&self, source: &str) -> bool {
        self.source == source
    }

    /// Return the first line and editable text.
    pub fn block(&self) -> (usize, &str) {
        (
            self.range.start_line,
            &self.source[self.range.start_byte..self.range.end_byte],
        )
    }

    /// Replace only this block and advance the snapshot for the next keystroke.
    pub fn replace(&mut self, current: &str, draft: &str) -> Option<String> {
        if !self.matches(current) {
            return None;
        }
        let tail = current.len() - self.range.end_byte;
        let next = splice_yaml_node_block(current, self.range, draft);
        self.range.end_byte = next.len() - tail;
        self.range.end_line =
            line_number_at(&next, self.range.end_byte.saturating_sub(1)).max(self.range.start_line);
        self.source.clone_from(&next);
        Some(next)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    const ALL_VARIANTS_PIPELINE: &str = r#"
pipeline:
  name: variant_ranges
nodes:
  - type: source
    name: src
    config:
      name: src
      type: csv
      path: ./in.csv
      schema:
        - { name: x, type: int }
  - type: transform
    name: clean
    input: src
    config:
      cxl: |
        emit x2 = x + 1
  - type: aggregate
    name: rollup
    input: clean
    config:
      group_by: [x2]
      cxl: |
        emit count = 1
  - type: route
    name: split
    input: clean
    config:
      conditions:
        high: "x2 > 10"
      default: low
  - type: merge
    name: joined
    inputs: [split.high, split.low]
  - type: combine
    name: combined
    input:
      left: joined
      right: rollup
    config:
      where: "left.x2 == right.x2"
      match: first
      on_miss: skip
      cxl: |
        emit count = right.count
      propagate_ck: driver
  - type: composition
    name: sub
    input: combined
    use: compositions/clean_names.comp.yaml
  - type: reshape
    name: shaped
    input: sub
    config:
      partition_by: [x2]
      rules:
        - name: fill
          when: "x2 > 0"
          synthesize:
            copy_from: trigger
  - type: cull
    name: pruned
    input: shaped
    config:
      partition_by: [x2]
      removed_to: dropped
      rules:
        - name: drop_small
          drop_group_when: "count(*) < 2"
  - type: envelope
    name: framed
    body: pruned
    config:
      strategy: preserve
  - type: sink
    name: out
    input: framed
    config:
      name: out
      type: csv
      path: ./out.csv
"#;

    #[test]
    fn yaml_ranges_cover_every_pipeline_node_variant() {
        let config = parse_config(ALL_VARIANTS_PIPELINE).expect("fixture parses");
        let ranges = compute_yaml_node_ranges(ALL_VARIANTS_PIPELINE, &config);

        for name in [
            "src", "clean", "rollup", "split", "joined", "combined", "sub", "shaped", "pruned",
            "framed", "out",
        ] {
            let range = ranges
                .get(name)
                .unwrap_or_else(|| panic!("range for {name}"));
            let block = &ALL_VARIANTS_PIPELINE[range.start_byte..range.end_byte];
            assert!(
                block.contains(&format!("name: {name}")),
                "block for {name} should contain its name: {block}"
            );
        }
    }

    #[test]
    fn yaml_ranges_include_a_marker_on_its_own_line() {
        let yaml = "pipeline:\n  name: p\nnodes:\n  -  # first\n    # note\n    type: source\n    name: src\n    config:\n      name: src\n      type: csv\n      path: ./in.csv\n      schema:\n        - { name: id, type: string }\n  - type: sink\n    name: out\n    input: src\n    config:\n      name: out\n      type: csv\n      path: ./out.csv\n";
        let config = parse_config(yaml).expect("fixture parses");
        let ranges = compute_yaml_node_ranges(yaml, &config);
        assert_eq!(ranges.len(), 2);
        assert_eq!((ranges["src"].start_line, ranges["src"].end_line), (4, 13));
        assert_eq!((ranges["out"].start_line, ranges["out"].end_line), (14, 20));
    }

    #[test]
    fn yaml_ranges_do_not_confuse_duplicate_like_names() {
        let yaml = r#"
pipeline:
  name: duplicate_like
nodes:
  - type: source
    name: src
    config:
      name: src
      type: csv
      path: ./src.csv
      schema:
        - { name: id, type: string }
  - type: source
    name: src_extra
    config:
      name: src_extra
      type: csv
      path: ./src_extra.csv
      schema:
        - { name: id, type: string }
"#;
        let config = parse_config(yaml).expect("fixture parses");
        let ranges = compute_yaml_node_ranges(yaml, &config);
        let src = ranges.get("src").expect("src range");
        let src_block = &yaml[src.start_byte..src.end_byte];

        assert!(src_block.contains("name: src"));
        assert!(!src_block.contains("name: src_extra"));
    }

    #[test]
    fn splice_yaml_node_block_preserves_outside_comments_and_grows_or_shrinks() {
        let yaml = r#"
pipeline:
  name: splice
# nodes stay below
nodes:
  - type: source
    name: src
    config:
      name: src
      type: csv
      path: ./in.csv
      schema:
        - { name: id, type: string }
  - type: sink
    name: out
    input: src
    config:
      name: out
      type: csv
      path: ./out.csv
# tail comment
"#;
        let config = parse_config(yaml).expect("fixture parses");
        let ranges = compute_yaml_node_ranges(yaml, &config);
        let range = *ranges.get("src").expect("src range");
        let grown = splice_yaml_node_block(
            yaml,
            range,
            "  - type: source\n    name: src\n    config:\n      name: src\n      type: csv\n      path: ./changed.csv\n      schema:\n        - { name: id, type: string }",
        );

        assert!(grown.contains("# nodes stay below"));
        assert!(grown.contains("path: ./changed.csv"));
        assert!(grown.contains("name: out"));
        assert!(grown.contains("# tail comment"));

        let reparsed = parse_config(&grown).expect("grown YAML still parses");
        let out_range = *compute_yaml_node_ranges(&grown, &reparsed)
            .get("src")
            .expect("src range after grow");
        let shrunk = splice_yaml_node_block(
            &grown,
            out_range,
            "  - type: source\n    name: src\n    config:\n      name: src\n      type: csv\n      path: ./short.csv",
        );
        assert!(shrunk.contains("path: ./short.csv"));
        assert!(!shrunk.contains("schema:"));
        assert!(shrunk.contains("name: out"));
    }

    #[test]
    fn splice_yaml_node_block_allows_temporarily_invalid_draft() {
        let config = parse_config(ALL_VARIANTS_PIPELINE).expect("fixture parses");
        let range = *compute_yaml_node_ranges(ALL_VARIANTS_PIPELINE, &config)
            .get("clean")
            .expect("clean range");
        let edited = splice_yaml_node_block(
            ALL_VARIANTS_PIPELINE,
            range,
            "  - type: transform\n    name: clean\n    input: src\n    config:\n      cxl: |\n        emit x2 =",
        );

        assert!(edited.contains("emit x2 ="));
        assert!(edited.contains("name: rollup"));
    }

    #[test]
    fn missing_or_repeated_middle_span_cannot_expand_the_previous_stage() {
        let yaml = ALL_VARIANTS_PIPELINE;
        let mut config = parse_config(yaml).unwrap();
        let previous = config.nodes[0].referenced;
        for location in [clinker_plan::yaml::Location::UNKNOWN, previous] {
            config.nodes[1].referenced = location;
            assert!(compute_yaml_node_ranges(yaml, &config).is_empty());
        }
    }

    #[test]
    fn scoped_indentless_output_keeps_comments_and_root_siblings_verbatim() {
        let source = include_str!("../../../examples/pipelines/customer_etl.yaml");
        let (head, nodes) = source.split_once("nodes:\n").unwrap();
        let (items, tail) = nodes.split_once("\nerror_handling:").unwrap();
        let items = items
            .lines()
            .map(|line| line.strip_prefix("  ").unwrap_or(line))
            .collect::<Vec<_>>()
            .join("\n");
        for eol in ["\n", "\r\n"] {
            let input = format!("{head}nodes:\n{items}\n\n# keep € 🧪\nerror_handling:{tail}")
                .trim_end()
                .replace('\n', eol);
            let mut binding = ScopedDraft::open(&input, "results").unwrap();
            let block = binding.block().1;
            assert!(block.starts_with("- type: sink"));
            assert!(!block.contains("# keep"));
            let replacement = block.trim_end().replace("customers.csv", "café.csv");
            assert_eq!(
                binding.replace(&input, &replacement).unwrap(),
                input.replace("output/customers.csv", "output/café.csv")
            );
        }
    }

    #[test]
    fn scoped_scalar_content_stays_inside_the_stage() {
        for (style, blanks) in [
            ("|", ""),
            ("|", "      \u{a0}\n"),
            ("|", "      \t\n"),
            ("|", "        \n"),
            (">-", ""),
            ("|+", "\n"),
            (">2+", "\n"),
        ] {
            for eol in ["\n", "\r\n"] {
                let scalar =
                    format!("    description: {style} # details\n      one\n      # two\n{blanks}");
                let source = format!("pipeline:\n  name: demo\nnodes:\n  - type: transform\n    name: clean\n    input: src\n    config:\n      cxl: emit x = x\n{scalar}  # next stage\n  - type: sink\n    name: out\n    input: clean\n    config:\n      name: out\n      type: csv\n      path: ./out.csv\n").replace('\n', eol);
                let mut edit = ScopedDraft::open(&source, "clean").unwrap();
                let block = edit.block().1;
                assert!(
                    block.ends_with(&scalar.replace('\n', eol)),
                    "{style}: {block:?}"
                );
                let replacement = format!("{block}      three{eol}");
                assert_eq!(
                    edit.replace(&source, &replacement).unwrap(),
                    source.replace("  # next stage", &format!("      three{eol}  # next stage"))
                );
            }
        }
    }

    #[test]
    fn escaped_dollars_do_not_shift_the_selected_stage() {
        let source = format!("# {}\n{ALL_VARIANTS_PIPELINE}", "$$".repeat(9));
        let mut binding = ScopedDraft::open(&source, "clean").unwrap();
        let block = binding.block().1;
        assert!(block.starts_with("  - type: transform"));
        let replacement = block.replace("x + 1", "x + 2");
        let next = binding.replace(&source, &replacement).unwrap();
        assert_eq!(next, source.replace("x + 1", "x + 2"));
    }

    #[test]
    fn invalid_utf8_offsets_and_trailing_unicode_are_safe() {
        let input = "é界";
        for (start_byte, end_byte) in [(1, 5), (0, 3), (5, 0), (2, 6)] {
            let r = YamlNodeRange {
                start_byte,
                end_byte,
                start_line: 1,
                end_line: 1,
            };
            assert_eq!(splice_yaml_node_block(input, r, "x"), input);
        }
        assert_eq!(line_start(input, 4), None);
        assert_eq!(line_number_at(input, 4), 1);
        assert_eq!(find_nodes_block_end("- x\r\n  y: 2\r\nnext: z", 0), 13);
    }

    #[test]
    fn scoped_range_after_replacement_tracks_grow_and_shrink() {
        for eol in ["\n", "\r\n"] {
            let input = ALL_VARIANTS_PIPELINE.replace('\n', eol);
            let mut edit = ScopedDraft::open(&input, "clean").unwrap();
            let start = edit.range;
            let tail = &input[start.end_byte..];
            let short = edit.replace(&input, "a").unwrap();
            let grown = edit.replace(&short, "a\nb\nc\nd").unwrap();
            assert_eq!(edit.range.start_line, start.start_line);
            assert_eq!(edit.range.start_byte, start.start_byte);
            assert_eq!(edit.range.end_line, start.start_line + 3);
            assert_eq!(edit.range.end_byte, start.start_byte + 4 + 4 * eol.len());
            assert_eq!(&grown[edit.range.end_byte..], tail);

            let shrunk = edit.replace(&grown, "a").unwrap();
            assert_eq!(shrunk, short);
            assert_eq!(edit.range.start_line, start.start_line);
            assert_eq!(edit.range.start_byte, start.start_byte);
            assert_eq!(edit.range.end_line, start.start_line);
            assert_eq!(edit.range.end_byte, start.start_byte + 1 + eol.len());
            assert_eq!(&shrunk[edit.range.end_byte..], tail);
        }
    }

    #[test]
    fn scoped_edit_rejects_external_change_and_preserves_crlf_through_invalid_yaml() {
        let input = ALL_VARIANTS_PIPELINE.replace('\n', "\r\n");
        let mut edit = ScopedDraft::open(&input, "clean").unwrap();
        let original = edit.block().1.to_owned();
        assert!(edit.replace(&input.replace("src", "xyz"), "oops").is_none());
        let grown = edit
            .replace(
                &input,
                "  - broken: [\n    é\n    more\n    x\n    y\n    z\n    end",
            )
            .unwrap();
        assert!(!grown.replace("\r\n", "").contains('\n'));
        let shrunk = edit.replace(&grown, "🙂").unwrap();
        assert_eq!(edit.block().1, "🙂\r\n");
        assert_eq!(edit.replace(&shrunk, &original).unwrap(), input);
        assert!(edit.replace(&shrunk, "late").is_none());
    }
}
