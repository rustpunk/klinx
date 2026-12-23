//! Writes stage notes edited in the inspector back into the authored YAML.
//!
//! The YAML text is the document; the parsed `PipelineConfig` is only a view of
//! it. The config cannot be written back: the engine leaves `nodes:` out when it
//! serializes, and a parsed stage holds the *value* of every environment
//! variable. Writing a stage from the config would put that value, possibly a
//! secret, over its `${NAME}` reference, and would drop comments and anchors.
//!
//! So [`patch_yaml_preserving_nodes`] finds the changed note entries with a YAML
//! parser, replaces only those bytes, and parses the result to prove that it
//! says exactly what the config says. When it cannot do that, it changes
//! nothing and reports why. It never rebuilds a stage or the document.

use clinker_plan::config::{PipelineConfig, parse_config};
use saphyr_parser_bw::{Event, Parser, ScalarStyle};
use serde_json::{Map, Value};

/// Why an inspector edit was not written. The document is left as it was.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PatchError {
    /// The current text does not parse, so there is nothing to edit safely.
    Unparsable,
    /// The edited note is written with an environment variable reference.
    /// Replacing it would lose the reference or write its value.
    VariableInNote,
    /// The edited note comes from another place in the YAML, through an alias or
    /// a merge key. That text may hold a reference, and writing the note here
    /// would write its value.
    SharedNote,
    /// The edit cannot be placed without changing something else.
    Unplaceable,
}

impl std::fmt::Display for PatchError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Unparsable => "The note was not saved: fix the errors in the YAML first.",
            Self::VariableInNote => {
                "The note was not saved: it uses an environment variable. Edit it in the YAML."
            }
            Self::SharedNote => {
                "The note was not saved: it is shared with another part of the YAML. Edit it in the \
                 YAML."
            }
            Self::Unplaceable => {
                "The note was not saved: it could not be added without changing other parts of the \
                 pipeline. Edit it in the YAML."
            }
        })
    }
}

impl std::error::Error for PatchError {}

/// Write the stage notes in `config` into `current_yaml`, leaving every byte
/// outside the changed note entries as it was.
///
/// `config` must be `current_yaml` parsed, with only stage notes changed since.
pub fn patch_yaml_preserving_nodes(
    current_yaml: &str,
    config: &PipelineConfig,
) -> Result<String, PatchError> {
    // The engine skips a byte order mark; the event parser reads it as text.
    if let Some(rest) = current_yaml.strip_prefix('\u{feff}') {
        return Ok(format!(
            "\u{feff}{}",
            patch_yaml_preserving_nodes(rest, config)?
        ));
    }
    let old = parse_config(current_yaml).map_err(|_| PatchError::Unparsable)?;
    if old.nodes.len() != config.nodes.len() {
        return Err(PatchError::Unplaceable);
    }
    let mut changes = Vec::new();
    for (index, (old, new)) in old.nodes.iter().zip(&config.nodes).enumerate() {
        let old = serde_json::to_value(&old.value).map_err(|_| PatchError::Unplaceable)?;
        let new = serde_json::to_value(&new.value).map_err(|_| PatchError::Unplaceable)?;
        // Sources and sinks keep their notes under `config:`, other stages at the top.
        for path in [&[][..], &["config"]] {
            let notes = |node: &Value| {
                let holder = path.iter().try_fold(node, |node, key| node.get(key));
                holder.and_then(|holder| holder.get(NOTES)).cloned()
            };
            let filled = |notes: Option<Value>| notes.filter(|notes| !notes.is_null());
            let (old, new) = (filled(notes(&old)), filled(notes(&new)));
            if old != new {
                changes.push((index, path, old, new));
            }
        }
    }
    if changes.is_empty() {
        return if same_document(&old, config) {
            Ok(current_yaml.to_string())
        } else {
            Err(PatchError::Unplaceable)
        };
    }

    let root = parse_tree(current_yaml).ok_or(PatchError::Unplaceable)?;
    let stages = match root.get(current_yaml, "nodes").map(|entry| &entry.value) {
        Some(Tree {
            kind: Kind::Sequence(stages),
            ..
        }) if stages.len() == old.nodes.len() => stages,
        _ => return Err(PatchError::Unplaceable),
    };
    // Text that reads well may not survive its surroundings, for example a
    // comment on the same line. Quoted text on one line then still does.
    for style in [Style::Readable, Style::Quoted] {
        let mut editor = Editor::new(current_yaml, style);
        for (index, path, old, new) in &changes {
            let mut holder = &stages[*index];
            for key in *path {
                holder = &holder
                    .get(current_yaml, key)
                    .ok_or(PatchError::Unplaceable)?
                    .value;
            }
            editor.set(holder, NOTES, old.as_ref(), new.as_ref())?;
        }
        let patched = editor.finish();
        if parse_config(&patched).is_ok_and(|patched| same_document(&patched, config)) {
            return Ok(patched);
        }
    }
    Err(PatchError::Unplaceable)
}

const NOTES: &str = "_notes";

/// Whether two configs say the same thing. The engine leaves `nodes` out when
/// it serializes a config, so stages are compared one by one.
fn same_document(a: &PipelineConfig, b: &PipelineConfig) -> bool {
    fn same<T: serde::Serialize>(a: &T, b: &T) -> bool {
        matches!(
            (serde_json::to_value(a), serde_json::to_value(b)),
            (Ok(a), Ok(b)) if a == b
        )
    }
    a.nodes.len() == b.nodes.len()
        && same(a, b)
        && a.nodes
            .iter()
            .zip(&b.nodes)
            .all(|(a, b)| same(&a.value, &b.value))
}

/// A parsed YAML node with its byte range in the document.
struct Tree {
    start: usize,
    end: usize,
    kind: Kind,
}

enum Kind {
    Scalar { text: String, block: bool },
    Alias,
    Sequence(Vec<Tree>),
    Mapping(Vec<Entry>),
}

struct Entry {
    key: Tree,
    value: Tree,
}

impl Tree {
    fn get(&self, yaml: &str, key: &str) -> Option<&Entry> {
        let Kind::Mapping(entries) = &self.kind else {
            return None;
        };
        entries.iter().find(|entry| {
            matches!(&entry.key.kind, Kind::Scalar { text, .. }
                if references(&yaml[entry.key.start..entry.key.end]).is_empty()
                    && text.replace("$$", "$") == key)
        })
    }

    fn is_flow(&self, yaml: &str) -> bool {
        yaml[self.start..].starts_with(['{', '['])
    }

    fn has_alias(&self) -> bool {
        match &self.kind {
            Kind::Scalar { .. } => false,
            Kind::Alias => true,
            Kind::Sequence(items) => items.iter().any(Self::has_alias),
            Kind::Mapping(entries) => entries
                .iter()
                .any(|entry| entry.key.has_alias() || entry.value.has_alias()),
        }
    }

    /// Whether the last thing written in this node is a `|` or `>` scalar, whose
    /// text runs to the end of its last line.
    fn ends_in_block_scalar(&self) -> bool {
        match &self.kind {
            Kind::Scalar { block, .. } => *block,
            Kind::Alias => false,
            Kind::Sequence(items) => items.last().is_some_and(Self::ends_in_block_scalar),
            Kind::Mapping(entries) => entries
                .last()
                .is_some_and(|entry| entry.value.ends_in_block_scalar()),
        }
    }
}

/// Byte ranges of the environment variable references the engine would expand.
fn references(yaml: &str) -> Vec<std::ops::Range<usize>> {
    let mut found = Vec::new();
    let mut at = 0;
    while let Some(dollar) = yaml[at..].find('$').map(|offset| at + offset) {
        let rest = &yaml[dollar + 1..];
        at = dollar + 1;
        if rest.starts_with('$') {
            at += 1;
        } else if let Some(body) = rest.strip_prefix('{')
            && let Some(close) = body.find('}')
        {
            let name = body[..close]
                .split_once(":-")
                .map_or(&body[..close], |(name, _)| name);
            if !name.is_empty()
                && !body[..close].contains('\n')
                && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
            {
                at = dollar + close + 3;
                found.push(dollar..at);
            }
        }
    }
    found
}

/// Parse the authored text. The engine expands variables before it parses, so
/// each reference is first covered with letters of the same length: it then
/// reads as plain text and every byte offset still fits the document.
fn parse_tree(yaml: &str) -> Option<Tree> {
    let mut masked = String::with_capacity(yaml.len());
    let mut at = 0;
    for range in references(yaml) {
        masked.push_str(&yaml[at..range.start]);
        masked.extend(std::iter::repeat_n('x', range.len()));
        at = range.end;
    }
    masked.push_str(&yaml[at..]);

    // Each open collection, with a mapping key that still waits for its value.
    let mut open: Vec<(Tree, Option<Tree>)> = Vec::new();
    for event in Parser::new_from_str(&masked) {
        let (event, span) = event.ok()?;
        let tree = |kind| {
            let range = span.byte_range()?;
            Some(Tree {
                start: range.start,
                end: range.end,
                kind,
            })
        };
        let mut done = match event {
            Event::MappingStart(..) => {
                open.push((tree(Kind::Mapping(Vec::new()))?, None));
                continue;
            }
            Event::SequenceStart(..) => {
                open.push((tree(Kind::Sequence(Vec::new()))?, None));
                continue;
            }
            Event::Scalar(text, style, ..) => {
                let mut scalar = tree(Kind::Scalar {
                    text: text.into_owned(),
                    block: matches!(style, ScalarStyle::Literal | ScalarStyle::Folded),
                })?;
                // The parser reports the end of quoted text after the spaces and
                // the comment that follow it.
                if matches!(style, ScalarStyle::SingleQuoted | ScalarStyle::DoubleQuoted) {
                    scalar.end = scalar.start + quoted_len(&masked[scalar.start..])?;
                }
                scalar
            }
            Event::Alias(_) => tree(Kind::Alias)?,
            Event::MappingEnd | Event::SequenceEnd => {
                let (mut closed, _) = open.pop()?;
                // A block collection ends where the next thing starts; its last
                // child gives the end of its own text.
                let last = match &closed.kind {
                    Kind::Mapping(entries) => entries.last().map(|e| e.value.end.max(e.key.end)),
                    Kind::Sequence(items) => items.last().map(|item| item.end),
                    _ => None,
                };
                closed.end = match last {
                    Some(end) if !closed.is_flow(&masked) => end,
                    _ => bracket_end(&masked, last.unwrap_or(closed.start + 1))?,
                };
                closed
            }
            _ => continue,
        };
        match open.last_mut() {
            None => return Some(done),
            Some((parent, key)) => match &mut parent.kind {
                Kind::Sequence(items) => items.push(done),
                Kind::Mapping(entries) => match key.take() {
                    None => *key = Some(done),
                    Some(key) => {
                        // A value left out has no text; place it after the colon.
                        if done.start == done.end {
                            let rest = &masked[key.end..];
                            let colon = rest.trim_start().starts_with(':');
                            let at =
                                key.end + rest.find(':').filter(|_| colon).map_or(0, |i| i + 1);
                            (done.start, done.end) = (at, at);
                        }
                        entries.push(Entry { key, value: done });
                    }
                },
                _ => return None,
            },
        }
    }
    None
}

/// End of a `{}` or `[]` collection whose last entry ends at `at`. The parser
/// may report a trailing comma, or the end of a comment after the bracket.
fn bracket_end(text: &str, mut at: usize) -> Option<usize> {
    loop {
        let rest = &text[at..];
        match rest.chars().next()? {
            '}' | ']' => return Some(at + 1),
            '#' => at += rest.find('\n')?,
            c if c == ',' || c.is_whitespace() => at += c.len_utf8(),
            _ => return None,
        }
    }
}

/// Length of the quoted text at the start of `text`, with both quotes.
fn quoted_len(text: &str) -> Option<usize> {
    let quote = text.chars().next().filter(|c| matches!(c, '\'' | '"'))?;
    let mut chars = text.char_indices().skip(1).peekable();
    while let Some((at, c)) = chars.next() {
        if c == '\\' && quote == '"' {
            chars.next();
        } else if c == quote {
            // Two single quotes in single-quoted text stand for one.
            if quote == '\'' && chars.next_if(|(_, next)| *next == quote).is_some() {
                continue;
            }
            return Some(at + 1);
        }
    }
    None
}

#[derive(Clone, Copy, PartialEq)]
enum Style {
    Readable,
    Quoted,
}

/// One replacement. `lines` marks text that needs lines of its own.
struct Edit {
    start: usize,
    end: usize,
    text: String,
    lines: bool,
}

/// Collects replacements for one document.
struct Editor<'a> {
    yaml: &'a str,
    style: Style,
    newline: &'static str,
    edits: Vec<Edit>,
}

impl<'a> Editor<'a> {
    fn new(yaml: &'a str, style: Style) -> Self {
        Self {
            yaml,
            style,
            newline: if yaml.contains("\r\n") { "\r\n" } else { "\n" },
            edits: Vec::new(),
        }
    }

    /// Change `key` in `holder` from `old` to `new`, going into nested mappings
    /// so that entries that stay the same are not touched.
    fn set(
        &mut self,
        holder: &Tree,
        key: &str,
        old: Option<&Value>,
        new: Option<&Value>,
    ) -> Result<(), PatchError> {
        let Kind::Mapping(entries) = &holder.kind else {
            return Err(PatchError::Unplaceable);
        };
        match (holder.get(self.yaml, key), new) {
            (Some(entry), Some(new)) => {
                if let (Some(Value::Object(old)), Value::Object(new), Kind::Mapping(written)) =
                    (old, new, &entry.value.kind)
                    && (written.is_empty() || old.keys().any(|key| new.contains_key(key)))
                {
                    for key in old
                        .keys()
                        .chain(new.keys().filter(|k| !old.contains_key(*k)))
                    {
                        if old.get(key) != new.get(key) {
                            self.set(&entry.value, key, old.get(key), new.get(key))?;
                        }
                    }
                    return Ok(());
                }
                self.replace(holder, entry, new)
            }
            (Some(entry), None) => self.remove(holder, entries, entry),
            // The parsed note has text that is not written here.
            (None, _) if old.is_some() => Err(PatchError::SharedNote),
            (None, Some(new)) => self.insert(holder, entries, key, new),
            (None, None) => Err(PatchError::Unplaceable),
        }
    }

    fn replace(&mut self, holder: &Tree, entry: &Entry, new: &Value) -> Result<(), PatchError> {
        let start = entry.key.end;
        if !references(&self.yaml[start..entry.value.end]).is_empty() {
            return Err(PatchError::VariableInNote);
        }
        if entry.value.has_alias() {
            return Err(PatchError::SharedNote);
        }
        let flow = holder.is_flow(self.yaml);
        let indent = self.column(entry.key.start);
        // Keep the authored key: take the text from the rendered key's colon on.
        let mut text = self.render("key", new, flow, indent)?;
        text.drain(..text.find(':').ok_or(PatchError::Unplaceable)?);
        let owns_lines = !flow && entry.value.ends_in_block_scalar();
        let end = if owns_lines {
            self.entry_end(entry)
        } else {
            text.truncate(text.trim_end_matches(self.newline).len());
            entry.value.end
        };
        self.edits.push(Edit {
            start,
            end,
            text,
            lines: false,
        });
        Ok(())
    }

    fn remove(
        &mut self,
        holder: &Tree,
        entries: &[Entry],
        entry: &Entry,
    ) -> Result<(), PatchError> {
        let index = entries
            .iter()
            .position(|other| std::ptr::eq(other, entry))
            .ok_or(PatchError::Unplaceable)?;
        let flow = holder.is_flow(self.yaml);
        let line = self.line_start(entry.key.start);
        let alone = self.yaml[line..entry.key.start].trim().is_empty();
        let (start, end) = if !flow && alone {
            (line, self.entry_end(entry))
        } else if let Some(next) = entries.get(index + 1) {
            // Close the gap, unless a comment is written in it.
            let gap = &self.yaml[entry.value.end..next.key.start];
            let end = match gap.find('#') {
                None => next.key.start,
                Some(_) if !flow => entry.value.end,
                Some(comment) => {
                    let comma = gap[..comment].find(',').ok_or(PatchError::Unplaceable)?;
                    entry.value.end + comma + 1
                }
            };
            (entry.key.start, end)
        } else {
            let start = match index.checked_sub(1).map(|index| entries[index].value.end) {
                // A comma may stay behind the entry before.
                Some(end) if !self.yaml[end..entry.key.start].contains('#') => end,
                _ => entry.key.start,
            };
            // Then a comma of its own must go with the entry.
            let rest = &self.yaml[entry.value.end..];
            let comma = rest.len() - rest.trim_start().len();
            let end = if start == entry.key.start && rest[comma..].starts_with(',') {
                entry.value.end + comma + 1
            } else {
                entry.value.end
            };
            (start, end)
        };
        self.edits.push(Edit {
            start,
            end,
            text: String::new(),
            lines: false,
        });
        Ok(())
    }

    fn insert(
        &mut self,
        holder: &Tree,
        entries: &[Entry],
        key: &str,
        new: &Value,
    ) -> Result<(), PatchError> {
        let flow = holder.is_flow(self.yaml);
        let edit = match entries.last() {
            Some(last) if !flow => {
                let indent = self.column(last.key.start);
                let at = self.entry_end(last);
                Edit {
                    start: at,
                    end: at,
                    text: self.render(key, new, false, indent)?,
                    lines: true,
                }
            }
            last => {
                let rendered = self.render(key, new, true, 0)?;
                let (at, text) = match last {
                    Some(last) => (last.value.end, format!(", {rendered}")),
                    None => (holder.start + 1, rendered),
                };
                Edit {
                    start: at,
                    end: at,
                    text,
                    lines: false,
                }
            }
        };
        self.edits.push(edit);
        Ok(())
    }

    /// Write `key: value`, ending in a line break unless it goes inside `{}`.
    fn render(
        &self,
        key: &str,
        value: &Value,
        flow: bool,
        indent: usize,
    ) -> Result<String, PatchError> {
        let failed = |_| PatchError::Unplaceable;
        let pad = " ".repeat(indent);
        let mut text = String::new();
        if flow || self.style == Style::Quoted {
            let key = serde_json::to_string(key).map_err(failed)?;
            let value = serde_json::to_string(value).map_err(failed)?;
            text = format!("{key}: {value}");
            if !flow {
                text = format!("{pad}{text}{}", self.newline);
            }
        } else {
            let map = Map::from_iter([(key.to_string(), value.clone())]);
            let yaml = clinker_plan::yaml::to_string(&map).map_err(|_| PatchError::Unplaceable)?;
            for line in yaml.lines() {
                if !line.is_empty() {
                    text.push_str(&pad);
                    text.push_str(line);
                }
                text.push_str(self.newline);
            }
        }
        // The engine reads `$$` as one `$`, so typed text never becomes a reference.
        Ok(text.replace('$', "$$"))
    }

    fn line_start(&self, at: usize) -> usize {
        self.yaml[..at].rfind('\n').map_or(0, |at| at + 1)
    }

    fn line_end(&self, at: usize) -> usize {
        self.yaml[at..]
            .find('\n')
            .map_or(self.yaml.len(), |offset| at + offset + 1)
    }

    fn column(&self, at: usize) -> usize {
        self.yaml[self.line_start(at)..at].chars().count()
    }

    /// End of the last line that belongs to an entry of a block mapping. Blank
    /// lines and comments below it stay with whatever comes next.
    fn entry_end(&self, entry: &Entry) -> usize {
        if entry.value.ends_in_block_scalar() {
            // The parser may report the end at the start of the line below.
            let line = self.line_start(entry.value.end);
            let end = if self.yaml[line..entry.value.end].trim().is_empty() {
                line
            } else {
                self.line_end(entry.value.end)
            };
            node_trailing_gutter(self.yaml, self.line_start(entry.key.start), end)
        } else {
            self.line_end(entry.value.end)
        }
    }

    fn finish(mut self) -> String {
        self.edits.sort_by_key(|edit| edit.start);
        let mut out = String::with_capacity(self.yaml.len() + 256);
        let mut at = 0;
        for edit in &self.edits {
            // Overlapping edits produce text the caller's check then refuses.
            out.push_str(self.yaml.get(at..edit.start).unwrap_or_default());
            if edit.lines && !out.is_empty() && !out.ends_with('\n') {
                out.push_str(self.newline);
            }
            out.push_str(&edit.text);
            at = at.max(edit.end);
        }
        out.push_str(&self.yaml[at..]);
        out
    }
}

/// Indentation (column of the first non-space byte) of the line beginning at
/// `line_start_off`. This is the column of the node's `- ` marker.
fn node_base_indent(text: &str, line_start_off: usize) -> usize {
    let line_end = text[line_start_off..]
        .find('\n')
        .map(|p| line_start_off + p)
        .unwrap_or(text.len());
    let line = &text[line_start_off..line_end];
    line.len() - line.trim_start().len()
}

/// A trailing comment belongs to the gutter only outside a block scalar.
/// Inside one, even a line beginning with `#` is authored string content.
struct BlockScalar {
    parent: usize,
    content: Option<usize>,
    keep: bool,
}

impl BlockScalar {
    fn header(line: &str) -> Option<Self> {
        let body = line.trim_start_matches(' ');
        if body.starts_with('#') {
            return None;
        }
        let body = body
            .strip_prefix("- ")
            .unwrap_or(body)
            .trim_start_matches(' ');
        let parent = line.len() - body.len();
        let value = body.split_once(':').map_or(body, |(_, value)| value);
        let marker = value
            .split_ascii_whitespace()
            .find(|token| !token.starts_with(['&', '!']))?;
        let flags = marker.strip_prefix(['|', '>'])?;
        if !flags
            .bytes()
            .all(|b| matches!(b, b'+' | b'-' | b'1'..=b'9'))
        {
            return None;
        }
        let content = flags
            .bytes()
            .find(u8::is_ascii_digit)
            .map(|digit| parent + usize::from(digit - b'0'));
        Some(Self {
            parent,
            content,
            keep: flags.contains('+'),
        })
    }

    fn contains(&mut self, indent: usize) -> bool {
        indent > self.parent && indent >= *self.content.get_or_insert(indent)
    }
}

/// Split off blank lines and standalone comments before the next stage.
/// A literal or folded scalar with keep chomping owns its trailing blank lines.
pub(crate) fn node_trailing_gutter(text: &str, rs: usize, re: usize) -> usize {
    let mut gutter = rs;
    let mut at = rs;
    let mut scalar: Option<BlockScalar> = None;
    for line in text[rs..re].split_inclusive('\n') {
        at += line.len();
        let line = line.trim_end_matches(['\r', '\n']);
        let trimmed = line.trim_start_matches(' ');
        if trimmed.is_empty() {
            // Tabs, non-breaking spaces and spaces beyond the scalar's
            // indentation are string data, even without keep chomping.
            if scalar.as_ref().is_some_and(|block| {
                block.keep || block.content.is_some_and(|indent| line.len() > indent)
            }) {
                gutter = at;
            }
            continue;
        }
        if scalar
            .as_mut()
            .is_some_and(|block| block.contains(line.len() - trimmed.len()))
        {
            gutter = at;
            continue;
        }
        scalar = BlockScalar::header(line);
        if !trimmed.starts_with('#') {
            gutter = at;
        }
    }
    gutter
}

/// From a byte offset inside the `nodes:` block, find where the block ends.
///
/// Scans forward for the first subsequent line that is non-blank, non-comment,
/// and no deeper than the sequence marker — a sibling top-level key (`error_handling:`,
/// top-level `_notes:`, …). Returns that line's start offset, or `text.len()`
/// at EOF. The returned offset is the exclusive end of the last node's region.
pub(crate) fn find_nodes_block_end(text: &str, from: usize) -> usize {
    let marker_indent = node_base_indent(text, from);
    let mut idx = from;
    while idx < text.len() {
        let next = match text[idx..].find('\n') {
            Some(p) => idx + p + 1,
            None => return text.len(),
        };
        if next >= text.len() {
            return text.len();
        }
        let line_end = text[next..]
            .find('\n')
            .map(|p| next + p)
            .unwrap_or(text.len());
        let line = &text[next..line_end];
        let trimmed = line.trim_start();
        let indent = line.len() - trimmed.len();
        if !trimmed.is_empty() && !trimmed.starts_with('#') && indent <= marker_indent {
            return next;
        }
        idx = next;
    }
    text.len()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A three-node pipeline with comments, an inline comment on a node, an
    /// inter-node comment, a leading comment, trailing `error_handling:`, and
    /// a top-level `_notes:` block. Exercises every preservation path.
    const FIXTURE: &str = r#"pipeline:
  name: demo

# a leading comment
nodes:
  - type: source
    name: raw          # inline comment on raw
    config:
      name: raw
      type: csv
      path: data.csv
      schema:
        - { name: id, type: string }
        - { name: amount, type: int }

  # comment between nodes
  - type: transform
    name: clean
    input: raw
    config:
      cxl: "emit id = id"

  - type: sink
    name: out
    input: clean
    config:
      name: out
      type: csv
      path: out.csv

error_handling:
  strategy: continue

_notes:
  author: analyst
"#;

    fn node_names(cfg: &PipelineConfig) -> Vec<String> {
        cfg.nodes
            .iter()
            .map(|n| n.value.name().to_string())
            .collect()
    }

    /// REGRESSION TEST for issue #29 (P1 data-loss).
    ///
    /// Simulates the exact bug trigger: parse a pipeline with nodes, perform an
    /// inspector edit (`set_stage_notes`, the `EditSource::Inspector` path),
    /// run the inspector→YAML sync, and assert the result still parses to the
    /// SAME set of nodes (count + names).
    #[test]
    fn inspector_edit_preserves_all_nodes() {
        let before = parse_config(FIXTURE).expect("fixture parses");
        let before_names = node_names(&before);
        assert_eq!(before_names.len(), 3);

        // Inspector edit: add a stage note to the middle node.
        let mut edited = parse_config(FIXTURE).expect("fixture parses");
        edited.set_stage_notes("clean", Some(serde_json::json!({ "stage": "cleaned up" })));

        let patched = patch_yaml_preserving_nodes(FIXTURE, &edited).unwrap();

        let after = parse_config(&patched).expect("patched YAML re-parses");
        assert_eq!(
            node_names(&after),
            before_names,
            "every node must survive the inspector→YAML sync (issue #29)"
        );
        assert_eq!(
            after.stage_notes("clean"),
            Some(&serde_json::json!({ "stage": "cleaned up" })),
            "the inspector edit must be reflected in the YAML"
        );
    }

    /// Focused span-patch test: editing ONE node must leave every other node's
    /// bytes — and a comment — untouched.
    #[test]
    fn span_patch_leaves_other_nodes_and_comments_verbatim() {
        let mut edited = parse_config(FIXTURE).expect("fixture parses");
        edited.set_stage_notes("clean", Some(serde_json::json!({ "stage": "note" })));

        let patched = patch_yaml_preserving_nodes(FIXTURE, &edited).unwrap();

        // Untouched source node retains its inline comment verbatim.
        assert!(
            patched.contains("    name: raw          # inline comment on raw\n"),
            "the unedited source node must be byte-identical, comment and all:\n{patched}"
        );
        // The whole source-node block survives verbatim (schema list, etc.).
        assert!(patched.contains("        - { name: amount, type: int }\n"));
        // The untouched output node block survives verbatim.
        assert!(patched.contains("  - type: sink\n    name: out\n    input: clean\n"));
        // Leading comment, trailing sections survive.
        assert!(patched.contains("# a leading comment\n"));
        assert!(patched.contains("error_handling:\n  strategy: continue\n"));
        assert!(patched.contains("_notes:\n  author: analyst\n"));
        // The edited node now carries its note.
        assert!(patched.contains("stage: note"));
    }

    fn noted(source: &str, stage: &str, note: Option<&str>) -> String {
        let mut edited = parse_config(source).expect("source parses");
        edited.set_stage_notes(stage, note.map(|note| serde_json::json!({ "stage": note })));
        let patched = patch_yaml_preserving_nodes(source, &edited).unwrap();
        let after = parse_config(&patched).unwrap_or_else(|e| panic!("{e}\n{patched}"));
        for (want, got) in edited.nodes.iter().zip(&after.nodes) {
            assert_eq!(
                serde_json::to_value(&want.value).unwrap(),
                serde_json::to_value(&got.value).unwrap(),
                "{patched}"
            );
        }
        patched
    }

    /// Adding, changing and removing a note touches no other byte, wherever the
    /// node keeps its notes and whichever line ending the file uses.
    #[test]
    fn a_note_edit_changes_only_the_notes_entry() {
        for source in [
            FIXTURE.to_string(),
            FIXTURE.replace('\n', "\r\n"),
            format!("\u{feff}# top\n{FIXTURE}"),
        ] {
            for stage in ["raw", "clean", "out"] {
                let added = noted(&source, stage, Some("first"));
                let lines = added.lines().count() - source.lines().count();
                assert_eq!(lines, 2, "{added}");
                assert_eq!(added.contains("\r\n"), source.contains("\r\n"));
                assert_eq!(
                    noted(&added, stage, Some("later")).replace("later", "first"),
                    added
                );
                assert_eq!(noted(&added, stage, None), source);
            }
        }
    }

    /// The parsed node holds the variable's value. A note edit must leave the
    /// reference in the file, never the value.
    #[test]
    fn a_note_edit_never_writes_an_expanded_variable() {
        let source = FIXTURE.replace("path: data.csv", "path: \"${KLINX_UNSET:-secret-value}\"");
        let parsed = parse_config(&source).expect("default applies");
        assert!(
            serde_json::to_string(&parsed.nodes[0].value)
                .unwrap()
                .contains("secret-value"),
            "the parsed node must hold the expanded value for this test to mean anything"
        );
        let patched = noted(&source, "raw", Some("costs $5, see ${HOME} and $$"));
        assert!(patched.contains("path: \"${KLINX_UNSET:-secret-value}\""));
        assert_eq!(patched.matches("secret-value").count(), 1);
    }

    #[test]
    fn a_note_edit_keeps_an_anchor_that_a_later_stage_uses() {
        let source = FIXTURE
            .replace("path: data.csv", "path: &shared data.csv")
            .replace("path: out.csv", "path: *shared");
        assert!(noted(&source, "raw", Some("note")).contains("path: &shared data.csv"));
    }

    /// A line that looks like a key inside a block scalar is program text.
    #[test]
    fn a_note_edit_ignores_note_keys_inside_program_text() {
        let source = FIXTURE.replace(
            "      cxl: \"emit id = id\"",
            "      cxl: |\n        # _notes: not a note\n        emit id = id",
        );
        let patched = noted(&source, "clean", Some("real"));
        assert!(patched.contains("cxl: |\n        # _notes: not a note\n        emit id = id\n"));
        assert_eq!(noted(&patched, "clean", None), source);
    }

    /// Two stages can share a name while the user is still editing. A note must
    /// not trigger the full rebuild, which discards every comment.
    #[test]
    fn note_edit_with_repeated_names_changes_only_the_edited_node() {
        let source = FIXTURE.replace("    name: out\n    input", "    name: clean\n    input");
        let mut edited = parse_config(&source).expect("repeated names still parse");
        assert_eq!(node_names(&edited), ["raw", "clean", "clean"]);
        edited.set_stage_notes("raw", Some(serde_json::json!({ "stage": "noted" })));

        let patched = patch_yaml_preserving_nodes(&source, &edited).unwrap();

        let rest = "  # comment between nodes\n";
        let tail = |text: &str| text[text.find(rest).expect("comment survives")..].to_string();
        assert_eq!(tail(&patched), tail(&source));
        assert!(patched.starts_with("pipeline:\n  name: demo\n\n# a leading comment\nnodes:\n"));
        assert_eq!(
            node_names(&parse_config(&patched).expect("patched YAML re-parses")),
            ["raw", "clean", "clean"]
        );
        assert!(patched.contains("stage: noted"));
    }

    /// Editing a node that is NOT the first or last still preserves the head
    /// (`pipeline:` + leading comment) and the `nodes:` line verbatim.
    #[test]
    fn head_is_preserved_verbatim() {
        let mut edited = parse_config(FIXTURE).expect("fixture parses");
        edited.set_stage_notes("clean", Some(serde_json::json!({ "stage": "y" })));
        let patched = patch_yaml_preserving_nodes(FIXTURE, &edited).unwrap();
        assert!(patched.starts_with("pipeline:\n  name: demo\n\n# a leading comment\nnodes:\n"));
    }

    #[test]
    fn escaped_dollars_above_nodes_preserve_the_authored_document() {
        let input = FIXTURE.replace("a leading comment", "cost $$$$$$$$$$$$$$$$");
        let mut config = parse_config(&input).unwrap();
        assert_eq!(patch_yaml_preserving_nodes(&input, &config).unwrap(), input);
        config.set_stage_notes("clean", Some(serde_json::json!({"stage":"edited"})));
        let patched = patch_yaml_preserving_nodes(&input, &config).unwrap();
        assert!(patched.starts_with(input.split_once("  - type: transform").unwrap().0));
        assert!(patched.ends_with(input.split_once("emit id = id\"").unwrap().1));
        assert_eq!(
            parse_config(&patched).unwrap().stage_notes("clean"),
            config.stage_notes("clean")
        );
    }

    /// A no-op inspector edit (nothing actually changed) returns the document
    /// byte-for-byte — no node is reformatted.
    #[test]
    fn noop_edit_returns_document_verbatim() {
        let cfg = parse_config(FIXTURE).expect("fixture parses");
        let out = patch_yaml_preserving_nodes(FIXTURE, &cfg).unwrap();
        assert_eq!(out, FIXTURE, "a no-op edit must not perturb the document");
    }

    /// Editing a node must NOT delete an inter-node comment that sits between
    /// the edited node's body and the next node. A node's source region runs up
    /// to the next node's line-start, so such a comment is byte-wise inside the
    /// edited node's region even though it visually belongs "before the next
    /// node"; re-serializing the whole region used to drop it. Edit the FIRST
    /// node (whose region contains the `# comment between nodes` line) and
    /// assert the comment survives.
    #[test]
    fn editing_a_node_preserves_following_inter_node_comment() {
        let mut edited = parse_config(FIXTURE).expect("fixture parses");
        edited.set_stage_notes("raw", Some(serde_json::json!({ "edited": true })));
        let patched = patch_yaml_preserving_nodes(FIXTURE, &edited).unwrap();

        assert!(
            patched.contains("# comment between nodes"),
            "an inter-node comment after the edited node must survive:\n{patched}"
        );
        let after = parse_config(&patched).expect("patched re-parses");
        assert_eq!(node_names(&after), node_names(&edited));
        assert_eq!(
            after.stage_notes("raw"),
            Some(&serde_json::json!({ "edited": true }))
        );
    }

    /// Editing the LAST node must preserve a trailing comment that follows it
    /// with no top-level sibling key after (the region extends to EOF). The
    /// trailing-gutter split keeps that comment verbatim.
    #[test]
    fn editing_last_node_preserves_trailing_comment() {
        let src = "pipeline:\n  name: demo\nnodes:\n  - type: source\n    name: a\n    \
config:\n      name: a\n      type: csv\n      path: a.csv\n      schema:\n        \
- { name: id, type: string }\n# trailing comment after last node\n";
        let mut edited = parse_config(src).expect("fixture parses");
        edited.set_stage_notes("a", Some(serde_json::json!({ "n": 1 })));
        let patched = patch_yaml_preserving_nodes(src, &edited).unwrap();

        assert!(
            patched.contains("# trailing comment after last node"),
            "a trailing comment after the last (edited) node must survive:\n{patched}"
        );
        assert_eq!(parse_config(&patched).expect("re-parses").nodes.len(), 1);
    }

    #[test]
    fn last_node_edits_preserve_indented_root_sibling() {
        let raw = "  pipeline:\n    name: demo\n  nodes:\n  - type: sink\n    name: out\n    input: src\n    config:\n      name: out\n      type: csv\n      path: ./out.csv\n  _notes: tail";
        for eol in ["\n", "\r\n"] {
            let source = raw.replace('\n', eol);
            let mut draft = crate::sync::ScopedDraft::open(&source, "out").unwrap();
            assert!(!draft.block().1.contains("_notes"));
            let result = draft.replace(&source, "  - incomplete: [").unwrap();
            assert!(result.ends_with(&format!("{eol}  _notes: tail")));
            let mut config = parse_config(&source).unwrap();
            config.set_stage_notes("out", Some(serde_json::json!({"stage":"changed"})));
            let patched = patch_yaml_preserving_nodes(&source, &config).unwrap();
            assert!(patched.ends_with(&format!("{eol}  _notes: tail")));
            assert!(patched.contains("changed"));
            assert!(!patched.replace(eol, "").contains('\n'));
            parse_config(&patched).unwrap();
        }
    }

    #[test]
    fn note_patch_does_not_duplicate_scalar_comments() {
        let source = "pipeline:\n  name: demo\nnodes:\n  - type: transform\n    name: clean\n    input: src\n    config:\n      cxl: emit x = x\n    description: |+\n      one\n      # two\n\n  # outside\n";
        let mut config = parse_config(source).unwrap();
        config.set_stage_notes("clean", Some(serde_json::json!({"stage":"edited"})));
        let patched = patch_yaml_preserving_nodes(source, &config).unwrap();
        assert_eq!(patched.matches("# two").count(), 1, "{patched}");
        assert!(patched.ends_with("  # outside\n"));
        let round_trip = parse_config(&patched).unwrap();
        assert_eq!(
            clinker_plan::yaml::to_string(&config.nodes[0].value).unwrap(),
            clinker_plan::yaml::to_string(&round_trip.nodes[0].value).unwrap()
        );
    }

    /// The document is never rebuilt from the parsed config, which holds the
    /// values of variables and none of the comments.
    #[test]
    fn an_edit_that_cannot_be_placed_is_refused() {
        let source = FIXTURE.replace("data.csv", "${KLINX_UNSET:-secret-value}");
        let mut config = parse_config(&source).unwrap();
        config.set_stage_notes("raw", Some(serde_json::json!({ "stage": "x" })));
        assert_eq!(
            patch_yaml_preserving_nodes("::: not yaml :::\n\t- broken", &config),
            Err(PatchError::Unparsable)
        );
        assert_eq!(
            patch_yaml_preserving_nodes(FIXTURE, &config),
            Err(PatchError::Unplaceable),
            "the text changed after the config was parsed"
        );
        config.nodes.remove(1);
        assert_eq!(
            patch_yaml_preserving_nodes(&source, &config),
            Err(PatchError::Unplaceable)
        );
    }

    /// Type a note one character at a time, as the notes panel saves it, in
    /// every way a stage may be written. All other text must stay, including the
    /// variable reference and the anchor, and clearing it restores the file.
    #[test]
    fn typing_a_note_never_changes_the_rest_of_the_stage() {
        let stage = "  - type: source\n    name: raw\n    config:\n      name: raw\n      type: csv\n      path: &p \"${KLINX_UNSET:-secret-value}/in.csv\" # where\n      schema: [{ name: id, type: string }]\n";
        let quoted = stage
            .replace("config:", "\"config\":")
            .replace("      type:", "      'type':");
        let anchored = stage.replace("  - type", "  - &stage\n    type");
        let anchored_config = stage.replace("config:", "config: &config # all");
        let spaced = stage.replace(
            "schema: [{ name: id, type: string }]",
            "schema: [\n        { name: id, type: string }\n      ]",
        );
        let flow = "  - {type: source, name: raw, config: {name: raw, type: csv, path: &p \"${KLINX_UNSET:-secret-value}/in.csv\", schema: [{name: id, type: string}]}}\n";
        let bare = "  - {type: source, name: raw, config: {name: raw, type: csv, path: &p ${KLINX_UNSET:-secret-value}/in.csv, schema: [{name: id, type: string}],}} # one line\n";
        for stage in [
            stage,
            &quoted,
            &anchored,
            &anchored_config,
            &spaced,
            flow,
            bare,
        ] {
            for newline in ["\n", "\r\n"] {
                let source = format!(
                    "pipeline:\n  name: demo\nnodes:\n{stage}\n  # next\n  - type: sink\n    name: out\n    input: raw\n    config: {{ name: out, type: csv, path: *p }}\n"
                )
                .replace('\n', newline);
                let mut text = source.clone();
                let note = "R&D: \"5\" #1\n\n- {it's} $5 ${HOME} | *p\n\n";
                for (end, c) in note.char_indices() {
                    text = noted(&text, "raw", Some(&note[..end + c.len_utf8()]));
                    assert_eq!(text.matches("secret-value").count(), 1, "{text}");
                    assert_eq!(text.matches("&p ").count(), 1, "{text}");
                }
                assert_eq!(noted(&text, "raw", None), source);
            }
        }
    }

    /// However the notes are already written, a change to one entry keeps the
    /// others as they are.
    #[test]
    fn changing_one_note_keeps_the_others_as_written() {
        let fields = "id: \"R&D\"  # why\n        amount: \"see ${KLINX_UNSET:-secret-value}\"\n";
        for (notes, stage_text) in [
            (format!("_notes:\n      fields:\n        {fields}      stage: old # why\n"), "stage: new # why"),
            (format!("_notes:\n      stage: |+\n        old\n        # more\n\n      fields:\n        {fields}"), "stage: new\n"),
            (format!("\"_notes\": # top\n      \"stage\": 'old'\n      fields:\n        {fields}"), "\"stage\": new\n"),
            ("_notes: { stage: old, fields: {\n      id: \"R&D\", amount: \"see ${KLINX_UNSET:-secret-value}\"\n    } }\n".to_string(), "stage: \"new\","),
            ("_notes: {fields: {id: \"R&D\", amount: \"see ${KLINX_UNSET:-secret-value}\"},\n      stage: old}\n".to_string(), "stage: \"new\"}"),
        ] {
            let source = FIXTURE.replace("    input: raw\n", &format!("    input: raw\n    {notes}"));
            let mut config = parse_config(&source).unwrap();
            let mut edited = config.stage_notes("clean").expect("notes parse").clone();
            edited["stage"] = "new".into();
            config.set_stage_notes("clean", Some(edited.clone()));
            let patched = patch_yaml_preserving_nodes(&source, &config).unwrap();
            assert!(patched.contains(stage_text), "{patched}");
            assert!(patched.contains("amount: \"see ${KLINX_UNSET:-secret-value}\""), "{patched}");
            assert!(patched.contains("id: \"R&D\""), "{patched}");

            // Removing and adding entries keep them too.
            edited.as_object_mut().unwrap().remove("stage");
            config.set_stage_notes("clean", Some(edited.clone()));
            let patched = patch_yaml_preserving_nodes(&patched, &config).unwrap();
            assert!(!patched.contains("stage"), "{patched}");
            edited["fields"]["extra"] = "a: b".into();
            config.set_stage_notes("clean", Some(edited.clone()));
            let patched = patch_yaml_preserving_nodes(&patched, &config).unwrap();
            assert!(patched.contains("${KLINX_UNSET:-secret-value}"), "{patched}");

            // The note that uses the variable cannot be changed here.
            edited["fields"]["amount"] = "see secret-value now".into();
            config.set_stage_notes("clean", Some(edited));
            assert_eq!(
                patch_yaml_preserving_nodes(&patched, &config),
                Err(PatchError::VariableInNote)
            );
            config.set_stage_notes("clean", None);
            let cleared = patch_yaml_preserving_nodes(&patched, &config).unwrap();
            assert_eq!(cleared, FIXTURE);
        }
    }

    /// An empty `_notes:` is an entry to fill, not a place to add a second one.
    #[test]
    fn an_empty_notes_entry_is_filled() {
        for empty in ["_notes:", "_notes: ~", "_notes: {}", "_notes: # later"] {
            let source = FIXTURE.replace(
                "    input: raw\n",
                &format!("    input: raw\n    {empty}\n"),
            );
            let patched = noted(&source, "clean", Some("text"));
            assert_eq!(patched.matches("_notes").count(), 2, "{patched}");
        }
    }

    /// Dropping an anchor that a later stage uses would break the document.
    #[test]
    fn a_note_with_a_used_anchor_is_refused() {
        let source = FIXTURE
            .replace(
                "    input: raw\n",
                "    input: raw\n    _notes: { stage: &text old }\n",
            )
            .replace(
                "    input: clean\n",
                "    input: clean\n    description: *text\n",
            );
        let mut config = parse_config(&source).unwrap();
        config.set_stage_notes("clean", Some(serde_json::json!({ "stage": "new" })));
        assert_eq!(
            patch_yaml_preserving_nodes(&source, &config),
            Err(PatchError::Unplaceable)
        );
    }

    /// A note can reach a stage through an alias or a merge key, with the
    /// variable reference written somewhere else. Changing any part that is not
    /// written on the stage itself is refused; adding to it is not.
    #[test]
    fn a_shared_note_never_writes_a_variable() {
        let shared = "_notes: &n { stage: &s \"${KLINX_UNSET:-secret-value}\", fields: &f { id: \"${KLINX_UNSET:-secret-value}\" } }";
        let base = FIXTURE.replace(
            "    config:\n      name: raw\n",
            &format!("    config:\n      {shared}\n      name: raw\n"),
        );
        for notes in [
            "_notes: *n",
            "_notes: { fields: *f, stage: *s }",
            "_notes: { <<: *n }",
            "_notes:\n      <<: *n",
            "_notes:\n      stage: *s\n      fields:\n        <<: *f",
        ] {
            let source = base.replace(
                "    input: raw\n",
                &format!("    input: raw\n    {notes}\n"),
            );
            let parsed = parse_config(&source).unwrap();
            let secret = serde_json::json!("secret-value");
            let old = parsed.stage_notes("clean").unwrap();
            assert_eq!((&old["stage"], &old["fields"]["id"]), (&secret, &secret));
            for new in [
                serde_json::json!({ "stage": "secret-value", "fields": { "id": "secret-value!" } }),
                serde_json::json!({ "stage": "secret-value!", "fields": { "id": "secret-value" } }),
                serde_json::json!({ "stage": "secret-value!" }),
                serde_json::json!({ "fields": { "id": "secret-value!" } }),
            ] {
                let mut config = parse_config(&source).unwrap();
                config.set_stage_notes("clean", Some(new));
                assert_eq!(
                    patch_yaml_preserving_nodes(&source, &config),
                    Err(PatchError::SharedNote),
                    "{source}"
                );
            }
            // Adding a field copies nothing that is already there.
            let mut config = parse_config(&source).unwrap();
            let mut new = old.clone();
            new["fields"]["amount"] = "typed".into();
            config.set_stage_notes("clean", Some(new));
            match patch_yaml_preserving_nodes(&source, &config) {
                Ok(patched) => assert_eq!(patched.matches("secret-value").count(), 2, "{patched}"),
                Err(error) => assert_eq!(error, PatchError::SharedNote),
            }
            assert_eq!(noted(&source, "clean", None), base);
        }
    }

    /// Put a comment in every place around the notes that YAML allows. An edit
    /// keeps all of them, except one on the line of an entry that it removes.
    #[test]
    fn a_note_edit_keeps_every_comment() {
        const OLD: [&str; 6] = [
            "old",
            "\"old 'x' \\\" # \\\\\"",
            "'old ''x'' \" #'",
            "\"old\n          more\"",
            "'old\n          more'",
            "{ was: map }",
        ];
        const LAYOUTS: [&str; 8] = [
            "- type: transform\n    name: clean\n    # c1\n    _notes: # c2\n      # c3\n      stage: OLD # c4\n      # c5\n      fields: # c6\n        # c7\n        id: ID # c8\n        # c9\n    # d1\n    input: raw # d2\n",
            "- type: transform\n    name: clean\n    _notes: # c1\n      fields:\n        id: ID # c2\n        # c3\n        z: 1 # c4\n      # c5\n      stage: OLD # c6\n      # c7\n    # c8\n    input: raw\n",
            "- _notes: # c1\n      stage: OLD # c2\n      # c3\n      fields:\n        id: ID # c4\n    # c5\n    type: transform # c6\n    name: clean\n    input: raw\n",
            "- type: transform\n    name: clean\n    input: raw\n    _notes: { # c1\n      # c2\n      stage: OLD, # c3\n      # c4\n      fields: { # c5\n        id: ID # c6\n        # c7\n      } # c8\n      # c9\n    } # d1\n    # d2\n",
            "- type: transform\n    name: clean\n    input: raw\n    _notes: {\n      fields: { id: ID, z: 1 }, # c1\n      # c2\n      stage: OLD # c3\n      # c4\n    } # c5\n",
            "- type: transform\n    name: clean\n    input: raw\n    _notes: { fields: { id: ID }, stage: OLD } # c1\n",
            "- type: transform\n    name: clean\n    input: raw\n    _notes: { fields: { id: ID, }, # c1\n      stage: OLD, # c2\n      # c3\n    } # c4\n",
            "- { _notes: { stage: OLD, # c1\n      fields: { id: ID } }, # c2\n      # c3\n      type: transform, name: clean, input: raw, # c4\n      config: { cxl: \"emit id = id\" } } # c5\n",
        ];
        let comments = |text: &str| {
            let word = |line: &str| {
                line.rsplit_once("# ")
                    .map(|(_, word)| word.trim().to_string())
            };
            text.lines()
                .filter_map(word)
                .filter(|word| word.len() == 2)
                .collect::<Vec<_>>()
        };
        let mut written = 0;
        for layout in LAYOUTS {
            for (old, newline) in OLD.iter().flat_map(|old| [(old, "\n"), (old, "\r\n")]) {
                let id = if old.starts_with('{') { "text" } else { old };
                let config = if layout.contains("config:") {
                    ""
                } else {
                    "    config:\n      cxl: \"emit id = id\"\n"
                };
                let stage = layout.replace("OLD", old).replace("ID", id);
                let source = format!(
                    "pipeline:\n  name: demo\nnodes:\n  - type: source\n    name: raw\n    config: {{ name: raw, type: csv, path: a.csv, schema: [{{ name: id, type: string }}] }}\n  {stage}{config}  # e1\n"
                )
                .replace('\n', newline);
                let parsed = parse_config(&source).unwrap_or_else(|e| panic!("{e}\n{source}"));
                let notes = parsed.stage_notes("clean").unwrap().clone();
                let all = comments(&source);
                for new in ["new", "it's \"R&D\": #1", "two\nlines"] {
                    for path in ["/stage", "/fields/id"] {
                        let mut config = parse_config(&source).unwrap();
                        let mut edited = notes.clone();
                        *edited.pointer_mut(path).unwrap() = new.into();
                        config.set_stage_notes("clean", Some(edited));
                        let patched = patch_yaml_preserving_nodes(&source, &config)
                            .unwrap_or_else(|e| panic!("{path} {e}\n{source}"));
                        assert_eq!(comments(&patched), all, "{path}\n{source}\n{patched}");
                        written += 1;
                    }
                }
                let mut edited = notes.clone();
                edited.as_object_mut().unwrap().remove("stage");
                let mut config = parse_config(&source).unwrap();
                config.set_stage_notes("clean", Some(edited));
                let patched = patch_yaml_preserving_nodes(&source, &config)
                    .unwrap_or_else(|e| panic!("clear {e}\n{source}"));
                let own = source
                    .split_inclusive('\n')
                    .skip_while(|line| !line.trim_start().starts_with("stage:"))
                    .find_map(|line| comments(line).pop());
                let mut kept = all.clone();
                kept.retain(|comment| {
                    patched.contains(comment.as_str()) || Some(comment) != own.as_ref()
                });
                assert_eq!(comments(&patched), kept, "{source}\n{patched}");

                let mut config = parse_config(&source).unwrap();
                config.set_stage_notes("clean", None);
                let patched = patch_yaml_preserving_nodes(&source, &config)
                    .unwrap_or_else(|e| panic!("clear all {e}\n{source}"));
                assert!(patched.contains("# e1"), "{patched}");
                if source.contains("- _notes") {
                    assert!(patched.contains("# c5"), "{patched}");
                }
            }
        }
        assert_eq!(written, LAYOUTS.len() * OLD.len() * 2 * 6);
    }
}
