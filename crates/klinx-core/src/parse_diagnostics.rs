//! Post-processing for engine parse-error strings.
//!
//! The root manifest pins the engine crates. Klinx cannot change
//! how `clinker_plan` / `serde-saphyr` word a parse error. What klinx *can* do
//! is augment the raw string before it reaches the editor's error bar.
//!
//! The motivating case: a mapping key that lost its colon —
//!
//! ```yaml
//!   - type: source
//!     name: orders
//!     conf            # <- `config:` with the colon (and tail) deleted
//!       name: orders
//! ```
//!
//! saphyr reads `conf` as a plain scalar and only fails one line *later*, when
//! the over-indented `name: orders` proves `conf` can't be continued. The
//! engine therefore reports `simple key expect ':'` at the *next* line — a
//! downstream symptom, not the fault. [`refine`] detects this shape and
//! prepends a hint naming the real culprit line, so the bar points the author
//! straight at the missing colon instead of at the line that merely exposed it.
//!
//! Refinement is purely additive: errors that don't match a known shape pass
//! through verbatim, so an unrecognized message is never made worse.

/// Augment each raw engine parse-error string with a klinx hint when its shape
/// is recognized. `yaml` is the source the errors were produced from (1-based
/// line numbers in the engine message index into it). Unrecognized errors are
/// returned unchanged.
pub fn refine(yaml: &str, errors: Vec<String>) -> Vec<String> {
    errors
        .into_iter()
        .map(|raw| refine_one(yaml, raw))
        .collect()
}

/// A detector inspects `(yaml, raw_error)` and returns a hint when it recognizes
/// the error's shape, or `None` to defer to the next one.
type Detector = fn(&str, &str) -> Option<String>;

/// The recognized shapes, each translating one opaque engine message into a
/// hint that names the true fault. Some parser messages can describe more than
/// one shape, so keep more specific structural detectors before fallbacks.
const DETECTORS: &[Detector] = &[
    missing_colon_hint,
    tab_hint,
    indentation_hint,
    unquoted_colon_value_hint,
];

/// Refine a single error string, or return it unchanged.
fn refine_one(yaml: &str, raw: String) -> String {
    for detector in DETECTORS {
        if let Some(hint) = detector(yaml, &raw) {
            // Blank line between the hint and the engine snippet so the two read
            // as distinct blocks once the bar renders them with preserved
            // whitespace.
            return format!("{hint}\n\n{raw}");
        }
    }
    raw
}

/// Detect the "mapping key missing its colon" shape and, if it fits, build a
/// hint naming the true culprit line.
///
/// saphyr's `simple key expect ':'` fires at the first line that can't continue
/// the preceding bare scalar — i.e. one line *past* the actual mistake. We
/// recover the culprit as the nearest preceding non-blank line that is indented
/// *less* than the flagged line and that carries no colon of its own (a bare
/// scalar where a `key:` was meant). When that line isn't found or already has a
/// colon, the shape doesn't fit and we add nothing.
fn missing_colon_hint(yaml: &str, raw: &str) -> Option<String> {
    if !raw.contains("simple key expect ':'") {
        return None;
    }

    let flagged_line = engine_line_number(raw)?;
    let lines: Vec<&str> = yaml.lines().collect();
    // Engine line numbers are 1-based; guard the index.
    let flagged_idx = flagged_line.checked_sub(1)?;
    let flagged = lines.get(flagged_idx)?;
    let flagged_indent = indent_width(flagged);

    // The culprit is the immediately preceding line with real content. Skipping
    // blanks/comments keeps the heuristic robust to stray spacing without
    // letting it wander far enough to mis-attribute the fault.
    let (culprit_idx, culprit) = lines[..flagged_idx]
        .iter()
        .enumerate()
        .rev()
        .find(|(_, l)| !is_blank_or_comment(l))?;

    // The fault shape requires the culprit to *open* the over-indented block:
    // it must sit at a shallower indent than the flagged line.
    if indent_width(culprit) >= flagged_indent {
        return None;
    }

    let token = bare_scalar_token(culprit)?;

    Some(format!(
        "hint: line {culprit_line}: `{token}` has no colon — a YAML mapping key \
         must be written `{token}:`. (The engine flags line {flagged_line} \
         because the missing colon only becomes detectable there.)",
        culprit_line = culprit_idx + 1,
    ))
}

/// Extract the 1-based line number from the engine's `line {N} column {M}`
/// prefix (saphyr renders this at the head of every located error).
fn engine_line_number(raw: &str) -> Option<usize> {
    let after = raw.split("line ").nth(1)?;
    let digits: String = after.chars().take_while(|c| c.is_ascii_digit()).collect();
    digits.parse().ok()
}

/// Leading-space count. Clinker YAML is space-indented; a tab would be its own
/// (different) error, so counting spaces is sufficient here.
fn indent_width(line: &str) -> usize {
    line.len() - line.trim_start().len()
}

/// Whether a line carries no key/value content the heuristic should consider.
fn is_blank_or_comment(line: &str) -> bool {
    let t = line.trim_start();
    t.is_empty() || t.starts_with('#')
}

/// If `line` is a bare scalar where a mapping key was meant — content with no
/// colon — return the offending token. A line that already contains a colon is
/// a well-formed `key:` (or `key: value`) and is rejected, so a real key never
/// draws a spurious hint.
fn bare_scalar_token(line: &str) -> Option<String> {
    // A list entry (`- conf`) is still a missing-colon candidate: strip the
    // dash so the token is reported as the author wrote it.
    let body = line.trim().strip_prefix("- ").unwrap_or(line.trim());
    // Drop a trailing inline comment before judging "has a colon".
    let content = body.split('#').next().unwrap_or(body).trim();
    if content.is_empty() || content.contains(':') {
        return None;
    }
    Some(content.to_string())
}

/// A tab character where YAML requires spaces. saphyr renders the tab as spaces
/// in its own snippet, so the offending character is *invisible* there and the
/// message ("tabs disallowed within this context" / "while scanning a plain
/// scalar, found a tab") is baffling. Worse, a tab that merely continues a plain
/// scalar is flagged on the line where the scalar *began*, not the line holding
/// the tab. We locate the first real tab at or after the flagged line and point
/// straight at it.
fn tab_hint(yaml: &str, raw: &str) -> Option<String> {
    if !(raw.contains("tabs disallowed") || raw.contains("found a tab")) {
        return None;
    }
    let flagged_line = engine_line_number(raw)?;
    let lines: Vec<&str> = yaml.lines().collect();
    // Engine line is 1-based; scan from it forward for the line bearing the tab.
    let start = flagged_line.checked_sub(1)?;
    let (idx, col) = lines
        .iter()
        .enumerate()
        .skip(start)
        .find_map(|(i, l)| l.find('\t').map(|byte| (i, byte + 1)))?;
    Some(format!(
        "hint: line {line} has a tab character at column {col} — YAML forbids \
         tabs for indentation (and in plain text here); use spaces instead. The \
         snippet below renders the tab as spaces, which is why it looks like \
         nothing is wrong.",
        line = idx + 1,
    ))
}

/// Indentation that doesn't line up with the enclosing block. saphyr surfaces
/// two notoriously opaque messages for this, neither of which says
/// "indentation":
///   - under-indented line → "while parsing a block mapping, did not find
///     expected key"
///   - over-indented line  → "mapping values are not allowed in this context"
///
/// The flagged line *is* the misindented one in both cases. We compare its
/// indent to the nearest preceding content line (the sibling it should align
/// with) and translate the message, naming the column to aim for.
fn indentation_hint(yaml: &str, raw: &str) -> Option<String> {
    let under = raw.contains("did not find expected key");
    let over = raw.contains("mapping values are not allowed in this context");
    if !under && !over {
        return None;
    }

    let flagged_line = engine_line_number(raw)?;
    let lines: Vec<&str> = yaml.lines().collect();
    let flagged_idx = flagged_line.checked_sub(1)?;
    let flagged_indent = indent_width(lines.get(flagged_idx)?);

    // The reference is the nearest preceding content line — the sibling level
    // the misindented line was probably trying to join.
    let (_, reference) = lines[..flagged_idx]
        .iter()
        .enumerate()
        .rev()
        .find(|(_, l)| !is_blank_or_comment(l))?;
    let reference_indent = indent_width(reference);

    if over {
        // Genuine over-indent only when the flagged line is deeper than the
        // line above *and* that line doesn't open a block (no trailing `:`).
        // A trailing `:` makes deeper indentation legitimate nesting, so the
        // error is something else (e.g. an unquoted colon in a value) and we
        // must not mislabel it as over-indentation.
        if flagged_indent <= reference_indent || opens_block(reference) {
            return None;
        }
        return Some(format!(
            "hint: line {flagged_line} is indented {flagged_indent} spaces, deeper \
             than the key above it ({reference_indent}) — it looks over-indented. \
             Align it to {reference_indent} spaces (or the line above must end \
             with `:` to open a nested block). YAML reports this as \"mapping \
             values are not allowed in this context\"."
        ));
    }

    // under-indent: shallower than the block it sits in, but not back to a
    // valid outer level.
    if flagged_indent >= reference_indent {
        return None;
    }
    Some(format!(
        "hint: line {flagged_line} is indented {flagged_indent} spaces, which \
         doesn't line up with the block above it (its keys sit at \
         {reference_indent}). Re-indent it to a level that matches — usually \
         {reference_indent} spaces to stay a sibling. YAML reports this as \
         \"did not find expected key\"."
    ))
}

/// A plain scalar value that contains another `:` where YAML expects a mapping
/// boundary. saphyr reports this with the same "mapping values" message used
/// for over-indentation, so this detector intentionally runs after
/// [`indentation_hint`] has had a chance to claim real indentation mistakes.
fn unquoted_colon_value_hint(yaml: &str, raw: &str) -> Option<String> {
    if !raw.contains("mapping values are not allowed in this context") {
        return None;
    }

    let flagged_line = engine_line_number(raw)?;
    let lines: Vec<&str> = yaml.lines().collect();
    let flagged = lines.get(flagged_line.checked_sub(1)?)?;
    let (key, value) = key_and_plain_value_with_unquoted_colon(flagged)?;
    let quoted = value.replace('\\', "\\\\").replace('"', "\\\"");

    Some(format!(
        "hint: line {flagged_line}: `{key}` has an unquoted colon in its value \
         (`{value}`) — quote the whole value, for example `{key}: \"{quoted}\"`. \
         YAML reports this as \"mapping values are not allowed in this context\"."
    ))
}

/// Whether a line opens a nested block — its content ends with `:` (a mapping
/// key with no inline value), so deeper-indented lines below it are valid
/// children. Inline comments are stripped first.
fn opens_block(line: &str) -> bool {
    let content = line.split('#').next().unwrap_or(line).trim_end();
    content.ends_with(':')
}

/// Return `key` and `value` when a line is a mapping entry whose unquoted plain
/// scalar value contains a YAML mapping colon, e.g. `where: a: b`.
fn key_and_plain_value_with_unquoted_colon(line: &str) -> Option<(String, String)> {
    let body = line.trim().strip_prefix("- ").unwrap_or(line.trim()).trim();
    let key_colon = find_unquoted_colon(body)?;
    let key = body[..key_colon].trim();
    if key.is_empty() {
        return None;
    }

    let value = body[key_colon + 1..].trim();
    let value = plain_value_before_comment(value);
    if value.is_empty() || matches!(value.chars().next(), Some('"' | '\'' | '|' | '>')) {
        return None;
    }
    if !plain_value_has_mapping_colon(value) {
        return None;
    }

    Some((key.to_string(), value.to_string()))
}

/// Find the first colon that is outside a quoted key and before any inline
/// comment.
fn find_unquoted_colon(s: &str) -> Option<usize> {
    let mut quote = None;
    for (idx, ch) in s.char_indices() {
        match (quote, ch) {
            (Some(q), c) if c == q => quote = None,
            (Some(_), _) => {}
            (None, '"' | '\'') => quote = Some(ch),
            (None, '#') => break,
            (None, ':') => return Some(idx),
            (None, _) => {}
        }
    }
    None
}

/// Strip a YAML inline comment from a plain scalar value.
fn plain_value_before_comment(value: &str) -> &str {
    for (idx, ch) in value.char_indices() {
        if ch == '#'
            && value[..idx]
                .chars()
                .next_back()
                .is_none_or(char::is_whitespace)
        {
            return value[..idx].trim_end();
        }
    }
    value.trim_end()
}

/// In a plain scalar, a colon followed by whitespace/end is parsed as a mapping
/// separator unless the value is quoted.
fn plain_value_has_mapping_colon(value: &str) -> bool {
    value.char_indices().any(|(idx, ch)| {
        ch == ':'
            && value[idx + ch.len_utf8()..]
                .chars()
                .next()
                .is_none_or(char::is_whitespace)
    })
}
