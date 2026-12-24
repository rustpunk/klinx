pub use klinx_core::parse_diagnostics::refine;

#[cfg(test)]
mod tests {
    use super::*;

    // ── Malformed inputs reused by the unit tests and the live-engine drift
    // guard. Line numbers in the comments are 1-based. ──────────────────────

    /// Tab as block indentation on line 7 (`\t  type: csv`).
    const TAB_INDENT_YAML: &str = "pipeline:\n  name: t\nnodes:\n  - type: source\n    name: orders\n    config:\n\t  type: csv\n";
    /// Tab that continues a plain scalar; the tab is on line 5 but the scalar
    /// began on line 4, so the engine flags line 4.
    const TAB_SCALAR_YAML: &str =
        "pipeline:\n  name: t\nnodes:\n  - type: source\n\t\tname: orders\n";
    /// `type: csv` under-indented to 5 spaces on line 8 (siblings are at 6).
    const UNDER_INDENT_YAML: &str = "pipeline:\n  name: t\nnodes:\n  - type: source\n    name: orders\n    config:\n      name: orders\n     type: csv\n";
    /// `type: csv` over-indented to 8 spaces on line 8 (siblings are at 6).
    const OVER_INDENT_YAML: &str = "pipeline:\n  name: t\nnodes:\n  - type: source\n    name: orders\n    config:\n      name: orders\n        type: csv\n";
    /// `where: a: b` has an unquoted colon inside the value on line 6.
    const EMBEDDED_COLON_VALUE_YAML: &str =
        "pipeline:\n  name: t\nnodes:\n  - type: combine\n    config:\n      where: a: b\n";

    #[test]
    fn tab_indentation_is_pointed_at_directly() {
        let raw = "YAML syntax error: error: line 7 column 4: tabs disallowed within this context";
        let out = refine(TAB_INDENT_YAML, vec![raw.to_string()]);
        // The tab is the first byte of line 7 → column 1, not the engine's col 4.
        assert!(
            out[0].starts_with("hint: line 7 has a tab character at column 1"),
            "{}",
            out[0]
        );
    }

    #[test]
    fn tab_continuing_a_scalar_is_located_on_its_real_line() {
        // Engine flags line 4 (scalar start); the tab is actually on line 5.
        let raw = "YAML syntax error: error: line 4 column 11: while scanning a plain scalar, found a tab";
        let out = refine(TAB_SCALAR_YAML, vec![raw.to_string()]);
        assert!(
            out[0].starts_with("hint: line 5 has a tab character at column 1"),
            "{}",
            out[0]
        );
    }

    #[test]
    fn under_indentation_is_translated() {
        let raw = "YAML syntax error: error: line 8 column 6: while parsing a block mapping, did not find expected key";
        let out = refine(UNDER_INDENT_YAML, vec![raw.to_string()]);
        assert!(
            out[0].starts_with("hint: line 8 is indented 5 spaces, which doesn't line up"),
            "{}",
            out[0]
        );
        assert!(out[0].contains("keys sit at 6"), "{}", out[0]);
    }

    #[test]
    fn over_indentation_is_translated() {
        let raw = "YAML syntax error: error: line 8 column 13: mapping values are not allowed in this context";
        let out = refine(OVER_INDENT_YAML, vec![raw.to_string()]);
        assert!(
            out[0]
                .starts_with("hint: line 8 is indented 8 spaces, deeper than the key above it (6)"),
            "{}",
            out[0]
        );
    }

    #[test]
    fn embedded_colon_under_a_block_opener_suggests_quoting_value() {
        // `where: a: b` is correctly nested under `config:` (which opens a
        // block); the "mapping values" error is the unquoted colon in the value,
        // NOT over-indentation. The over-indent detector must defer to the
        // later unquoted-value detector rather than mislabel it.
        let raw = "YAML syntax error: error: line 6 column 15: mapping values are not allowed in this context";
        let out = refine(EMBEDDED_COLON_VALUE_YAML, vec![raw.to_string()]);
        assert!(
            out[0].starts_with("hint: line 6: `where` has an unquoted colon in its value (`a: b`)"),
            "{}",
            out[0]
        );
        assert!(
            out[0].contains("for example `where: \"a: b\"`"),
            "{}",
            out[0]
        );
        assert!(
            !out[0].contains("it looks over-indented"),
            "must not mislabel an embedded-colon value: {}",
            out[0]
        );
    }

    /// A `config:` key whose colon (and tail) was deleted, leaving the bare
    /// scalar `conf` on line 6; its child `name: orders` over-indents on line
    /// 7, which is where saphyr reports `simple key expect ':'`.
    const CONF_YAML: &str = "pipeline:\n  name: t\nnodes:\n  - type: source\n    name: orders\n    conf\n      name: orders\n      type: csv\n";

    /// The engine message for `CONF_YAML`, flagged at line 7 (the over-indented
    /// child), one line past the real fault on line 6.
    const CONF_RAW: &str = "YAML syntax error: error: line 7 column 11: simple key expect ':'\n  --> <input>:7:11\n   |\n5 |     name: orders\n6 |     conf\n7 |       name: orders\n   |           ^ simple key expect ':'\n   |";

    #[test]
    fn names_the_missing_colon_line_not_the_flagged_line() {
        let out = refine(CONF_YAML, vec![CONF_RAW.to_string()]);
        let refined = &out[0];
        // Hint names line 6 (`conf`), the real fault — not line 7, the symptom.
        assert!(
            refined.starts_with("hint: line 6: `conf` has no colon"),
            "{refined}"
        );
        // The original engine snippet is preserved beneath the hint.
        assert!(refined.contains("--> <input>:7:11"), "{refined}");
        // The hint explains the off-by-one the author would otherwise chase.
        assert!(refined.contains("flags line 7"), "{refined}");
    }

    #[test]
    fn well_formed_key_above_draws_no_hint() {
        // The line above the flagged line is a proper `key:` (has a colon), so
        // the missing-colon shape doesn't fit and the error passes through.
        let raw = "YAML syntax error: error: line 3 column 5: simple key expect ':'\n  --> <input>:3:5\n   |\n2 |   config:\n3 |     name: x\n";
        let yaml = "nodes:\n  config:\n    name: x\n";
        let out = refine(yaml, vec![raw.to_string()]);
        assert_eq!(
            out[0], raw,
            "a key with a colon must not be flagged as bare"
        );
    }

    #[test]
    fn unrelated_errors_pass_through() {
        let raw = "config validation error: input 'orders': duplicate node name".to_string();
        let out = refine("pipeline:\n  name: x\n", vec![raw.clone()]);
        assert_eq!(out[0], raw);
    }

    #[test]
    fn list_item_bare_scalar_is_recognized() {
        // `- conf` (a bare scalar as a list entry) followed by an over-indented
        // mapping reproduces the same engine error; the dash is stripped from
        // the reported token.
        let raw = "error: line 3 column 9: simple key expect ':'\n";
        let yaml = "nodes:\n  - conf\n      name: x\n";
        let out = refine(yaml, vec![raw.to_string()]);
        assert!(
            out[0].starts_with("hint: line 2: `conf` has no colon"),
            "{}",
            out[0]
        );
    }

    /// Drift guard: drive a real `clinker_plan` parse of `CONF_YAML` through the
    /// live editor path and confirm (a) the engine still emits `simple key
    /// expect ':'` flagged at line 7, and (b) the full pipeline — parse →
    /// refine — surfaces a hint pointing at line 6. If the pinned engine
    /// re-words the error or moves the flagged line, this fails loudly rather
    /// than silently dropping the hint in production.
    #[test]
    fn live_engine_parse_yields_a_line_6_hint() {
        let result = crate::sync::try_parse_yaml(CONF_YAML, None);
        let crate::sync::ParseResult::Failed(errors) = result else {
            panic!("expected a hard syntax failure for a colon-less mapping key");
        };
        let joined = errors.join("\n");
        assert!(
            joined.contains("simple key expect ':'"),
            "engine message changed — re-pin the heuristic: {joined}"
        );
        assert!(
            joined.contains("hint: line 6: `conf` has no colon"),
            "refinement did not fire on live engine output: {joined}"
        );
    }

    /// Drift guard for the embedded-colon shape: parse through the real engine
    /// and confirm both the keyed parser message and the quote-the-value hint.
    #[test]
    fn live_engine_embedded_colon_value_suggests_quoting() {
        let result = crate::sync::try_parse_yaml(EMBEDDED_COLON_VALUE_YAML, None);
        let crate::sync::ParseResult::Failed(errors) = result else {
            panic!("expected a hard syntax failure for an unquoted colon in a value");
        };
        let joined = errors.join("\n");
        assert!(
            joined.contains("mapping values are not allowed in this context"),
            "engine message changed — re-pin the heuristic: {joined}"
        );
        assert!(
            joined.contains("hint: line 6: `where` has an unquoted colon in its value (`a: b`)"),
            "refinement did not fire on live engine output: {joined}"
        );
        assert!(
            joined.contains("for example `where: \"a: b\"`"),
            "hint does not point to quoting the value: {joined}"
        );
    }

    /// Drift guard for the indentation/tab shapes: parse each malformed input
    /// through the real engine and assert both the engine substring the detector
    /// keys on AND that the refined output carries the expected hint. Pins all
    /// four translations to the pinned engine's actual wording at once, so an
    /// engine bump that re-words any of them fails here instead of silently
    /// shipping an un-refined error.
    #[test]
    fn live_engine_indentation_and_tab_hints_fire() {
        let cases: &[(&str, &str, &str)] = &[
            (
                TAB_INDENT_YAML,
                "tabs disallowed",
                "hint: line 7 has a tab character",
            ),
            (
                TAB_SCALAR_YAML,
                "found a tab",
                "hint: line 5 has a tab character",
            ),
            (
                UNDER_INDENT_YAML,
                "did not find expected key",
                "hint: line 8 is indented 5 spaces, which doesn't line up",
            ),
            (
                OVER_INDENT_YAML,
                "mapping values are not allowed in this context",
                "hint: line 8 is indented 8 spaces, deeper than the key above it (6)",
            ),
        ];
        for (yaml, engine_substr, hint_prefix) in cases {
            let crate::sync::ParseResult::Failed(errors) = crate::sync::try_parse_yaml(yaml, None)
            else {
                panic!("expected a hard syntax failure for:\n{yaml}");
            };
            let joined = errors.join("\n");
            assert!(
                joined.contains(engine_substr),
                "engine message changed — re-pin the heuristic.\nwanted substring: {engine_substr}\ngot: {joined}"
            );
            assert!(
                joined.contains(hint_prefix),
                "refinement did not fire on live engine output.\nwanted hint: {hint_prefix}\ngot: {joined}"
            );
        }
    }
}
