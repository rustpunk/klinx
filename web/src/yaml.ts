// Reads the structure of a YAML file with exact source offsets, and changes
// one part of it at a time. The file is never written out again from parsed
// data, so comments, spacing and untouched lines keep their exact bytes.
import { yaml } from "@codemirror/lang-yaml";

const parser = yaml().language.parser;
type Syntax = ReturnType<typeof parser.parse>["topNode"];

type Span = { from: number; to: number };
/** Where a block of text says how it ends, as in "|+", whether it keeps the
 * blank lines after it as a part of it, and how far it is indented. */
type Block = { mark: Span; keeps: boolean; depth: number };
export type Scalar = Span & {
  kind: "scalar";
  value: string;
  style: "plain" | "quoted" | "literal";
  block?: Block;
};
export type Pair = Span & { key: string; value: Yaml | null };
export type Mapping = Span & { kind: "map"; flow: boolean; pairs: Pair[] };
export type Sequence = Span & { kind: "seq"; flow: boolean; items: Item[] };
type Item = Span & { value: Yaml | null };
/** Valid YAML this module does not interpret, such as an alias or a tag. */
type Other = Span & { kind: "other"; end: number; block?: Block };
export type Yaml = Scalar | Mapping | Sequence | Other;

export type Path = readonly (string | number)[];

function unquote(raw: string): string | undefined {
  // Line breaks inside quotes are folded by rules of their own.
  if (/[\r\n]/.test(raw)) return;
  if (raw.startsWith("'")) return raw.slice(1, -1).replaceAll("''", "'");
  try {
    return JSON.parse(raw);
  } catch {
    return;
  }
}

/** The indentation that a number in a block's mark, as in "|2", counts from:
 * the column of the key, or of the dash, that the block belongs to. */
function base(text: string, mark: number) {
  const [, dashes, rest] = /^( *(?:- +)*)(.*)$/.exec(text.slice(lineStart(text, mark), mark))!;
  if (/:\s/.test(rest)) return dashes.length;
  return dashes.includes("-") ? dashes.lastIndexOf("-") : undefined;
}

/** Whether a block text has a blank line above its first line with text that is
 * longer than the indentation of that line. YAML refuses this, but the parser
 * here does not. */
function overhangs(block: string) {
  const [mark, ...lines] = block.split(/\r?\n/);
  const first = lines.findIndex(filled);
  if (first < 0 || /^[|>][+-]?\d/.test(mark)) return false;
  const depth = lines[first].search(/[^ ]/);
  return lines.slice(0, first).some((l) => l.length > depth);
}

/** The document's root, or undefined while the text is not valid YAML. */
export function parse(text: string): Yaml | undefined {
  const tree = parser.parse(text);
  let broken = false;
  tree.iterate({
    enter(node) {
      if (node.type.isError || (node.name === "BlockLiteral" && overhangs(text.slice(node.from, node.to)))) broken = true;
    },
  });
  const documents = tree.topNode.getChildren("Document");
  if (broken || documents.length !== 1) return;

  const read = (node: Syntax) => text.slice(node.from, node.to);
  const span = ({ from, to }: Syntax): Span => ({ from, to });

  const block = (node: Syntax): Block | undefined => {
    if (node.name !== "BlockLiteral") return;
    const mark = /^[|>][\d+-]*/.exec(text.slice(node.from))![0];
    const stated = /\d/.exec(mark)?.[0];
    const first = /\n([ \t]*)[^\s]/.exec(text.slice(node.from))?.[1].length ?? 0;
    const depth = stated ? (base(text, node.from) ?? 0) + Number(stated) : first;
    return { mark: { from: node.from, to: node.from + mark.length }, keeps: mark.includes("+"), depth };
  };
  const other = (node: Syntax): Other => {
    const last = ending(node);
    return { ...span(node), kind: "other", end: last.to, block: block(last) };
  };
  function convert(node: Syntax): Yaml {
    const at = span(node);
    // The parser names plain values by their type, such as IntLiteral.
    const name =
      node.name.endsWith("Literal") && !/^(Quoted|Block)/.test(node.name)
        ? "Literal"
        : node.name;
    switch (name) {
      case "Literal": {
        const raw = read(node);
        // A plain value can continue on further lines. Leave those alone.
        if (/[\r\n]/.test(raw)) return other(node);
        return { ...at, kind: "scalar", value: raw, style: "plain" };
      }
      case "QuotedLiteral": {
        const value = unquote(read(node));
        if (value === undefined) return other(node);
        return { ...at, kind: "scalar", value, style: "quoted" };
      }
      case "BlockLiteral": {
        const header = node.getChild("BlockLiteralHeader");
        const content = node.getChild("BlockLiteralContent");
        if (!header || !content || !/^\|(\d?[+-]?|[+-]\d)$/.test(read(header).trim()))
          return other(node);
        // Include the indentation of the first line, so each line of the
        // block can be measured the same way.
        const from = text.indexOf("\n", header.to) + 1;
        const body = text.slice(from, content.to);
        const least = Math.min(
          ...body
            .split("\n")
            .filter((l) => l.trim())
            .map((l) => l.length - l.trimStart().length),
        );
        const stated = /\d/.exec(read(header))?.[0];
        const depth = stated ? (base(text, node.from) ?? NaN) + Number(stated) : least;
        if (!(depth <= least)) return other(node);
        const value = body
          .split("\n")
          .map((l) => l.slice(depth).replace(/\r$/, ""))
          .join("\n")
          .replace(/\n+$/, "");
        return { from, to: content.to, kind: "scalar", value, style: "literal", block: block(node) };
      }
      case "BlockMapping":
      case "FlowMapping": {
        const pairs: Pair[] = [];
        for (const pair of node.getChildren("Pair")) {
          const label = pair.getChild("Key")?.firstChild;
          const key = label ? convert(label) : undefined;
          if (key?.kind !== "scalar" || key.value === "<<")
            return other(node);
          if (pairs.some((p) => p.key === key.value))
            return other(node);
          let value = pair.getChild(":")?.nextSibling ?? null;
          while (value?.name === "Comment") value = value.nextSibling;
          pairs.push({
            ...span(pair),
            key: key.value,
            value: value && convert(value),
          });
        }
        return { ...at, kind: "map", flow: node.name === "FlowMapping", pairs };
      }
      case "BlockSequence":
      case "FlowSequence": {
        const items = node.getChildren("Item").map((item): Item => {
          let value = item.firstChild;
          while (value && (value.name === "-" || value.name === "Comment"))
            value = value.nextSibling;
          const { from, to } = span(item);
          // Start at the dash, which the parser can leave outside the item.
          const dash = node.name === "BlockSequence" ? text.lastIndexOf("-", from) : from;
          return { from: dash, to, value: value && convert(value) };
        });
        return { ...at, kind: "seq", flow: node.name === "FlowSequence", items };
      }
    }
    return other(node);
  }

  let root = documents[0].firstChild;
  while (root?.name === "Comment" || root?.name === "DirectiveEnd")
    root = root.nextSibling;
  return root ? convert(root) : undefined;
}

export function pair(node: Yaml | null | undefined, key: string) {
  return node?.kind === "map" ? node.pairs.find((p) => p.key === key) : undefined;
}

export function at(node: Yaml | null | undefined, ...path: Path) {
  let here = node ?? undefined;
  for (const step of path) {
    if (typeof step === "number")
      here = (here?.kind === "seq" && here.items[step]?.value) || undefined;
    else here = pair(here, step)?.value ?? undefined;
  }
  return here;
}

export function string(node: Yaml | null | undefined, ...path: Path) {
  const found = at(node, ...path);
  return found?.kind === "scalar" ? found.value : undefined;
}

/** The plain value of a setting, or `usual` if it is not set. Undefined if it
 * is there in a form this cannot read, such as with an anchor. */
export function stated(node: Yaml | null | undefined, usual: string, ...path: string[]) {
  let here = node ?? undefined;
  for (const key of path) {
    if (here && here.kind !== "map") return;
    here = pair(here, key)?.value ?? undefined;
  }
  return !here ? usual : here.kind === "scalar" ? here.value : undefined;
}

export function strings(node: Yaml | null | undefined, ...path: Path) {
  const found = at(node, ...path);
  if (found?.kind !== "seq") return [];
  return found.items.flatMap((i) =>
    i.value?.kind === "scalar" ? [i.value.value] : [],
  );
}

/** In double quotes. YAML breaks a line at two characters that JSON leaves be. */
export const double = (value: string) => JSON.stringify(value).replace(/[\u2028\u2029]/g, (c) => `\\u${c.charCodeAt(0).toString(16)}`);

/** What YAML reads as a number or a yes or no unless it is in quotes. */
const TYPED = /^(-?(\d+(\.\d+)?|\.\d+)|true|false)$/;

/** Write a value so that YAML reads back the same text or number. */
export function scalar(value: string, text = false): string {
  const plain =
    /^[\p{L}_./$][\p{L}\p{N}_./$ -]*$/u.test(value) &&
    !value.endsWith(" ") &&
    // The engine reads "_2024" as the number 2024.
    !/^[._]*\d/.test(value) &&
    // It also reads these as numbers without the dot that YAML asks for.
    !/^\.?(inf|infinity|nan)$/i.test(value) &&
    !/^(true|false|null|yes|no|on|off|y|n|~)$/i.test(value);
  if (plain) return value;
  if (TYPED.test(value) && !text) return value;
  // Expressions are full of double quotes, and Windows paths of backslashes.
  // Single quotes keep them readable.
  if (/["\\]/.test(value) && !/'|[^\x20-\x7e]/.test(value))
    return `'${value}'`;
  return double(value);
}

const replace = (text: string, { from, to }: Span, by: string) =>
  text.slice(0, from) + by + text.slice(to);

function newline(text: string) {
  return text.includes("\r\n") ? "\r\n" : "\n";
}

function lineStart(text: string, at: number) {
  return text.lastIndexOf("\n", at - 1) + 1;
}

function lineEnd(text: string, at: number) {
  const end = text.indexOf("\n", at);
  return end < 0 ? text.length : end + 1;
}

export function indentAt(text: string, at: number) {
  const start = lineStart(text, at);
  // A mapping inside a sequence starts after its dash.
  return " ".repeat(at - start);
}

export function setScalar(text: string, node: Scalar, value: string, asText = false) {
  if (node.style === "literal") return setLiteral(text, node, value);
  const was = text.slice(node.from, node.to);
  const quote = was.startsWith("'") ? "'" : '"';
  let next = scalar(value, asText || node.style === "quoted");
  // Single quotes hold any text on one line that needs no escapes.
  if (node.style === "quoted" && quote === "'" && /^([^\p{C}\p{Z}]| )*$/u.test(value)) next = `'${value.replaceAll("'", "''")}'`;
  else if (node.style === "quoted" && !next.startsWith("'") && !next.startsWith('"')) next = double(value);
  return replace(text, node, next);
}

/** Write a value on the line of its key, in place of a block below it. */
export function onOneLine(text: string, node: Scalar, value: string) {
  const { mark } = node.block!;
  const last = text.slice(node.from, node.to).endsWith("\r") ? "\r" : "";
  return text.slice(0, mark.from) + value + text.slice(mark.to, node.from).trimEnd() + last + text.slice(node.to);
}

/** To YAML only spaces make a line blank, not every character that looks so. */
const filled = (line: string) => /[^ ]/.test(line);

/** Replace only the lines that differ, so the others keep their bytes. */
export function setLiteral(text: string, node: Scalar, value: string) {
  const { mark } = node.block!;
  const stated = /\d/.exec(text.slice(mark.from, mark.to))?.[0];
  const from = base(text, mark.from);
  const eol = newline(text);
  const raw = text.slice(node.from, node.to).split("\n");
  // The last line has no break of its own here, only what precedes one.
  const last = raw.at(-1)!.endsWith("\r") ? "\r" : "";
  const kept = raw.map((line, i) => ({ text: line.replace(/\r$/, ""), end: i === raw.length - 1 ? eol : line.endsWith("\r") ? "\r\n" : "\n" }));
  const depth = stated ? " ".repeat(from! + Number(stated)) : (raw.find((l) => l.trim())?.match(/^ */)?.[0] ?? "        ");
  const old = node.value.split("\n");
  const next = value.split("\n");
  // A comment below a block without any text would become its text.
  if (!next.some(filled)) return onOneLine(text, node, '""');
  let head = 0;
  while (head < old.length && head < next.length && old[head] === next[head]) head++;
  let tail = 0;
  while (
    tail < old.length - head &&
    tail < next.length - head &&
    old[old.length - 1 - tail] === next[next.length - 1 - tail]
  )
    tail++;
  const middle = next
    .slice(head, next.length - tail)
    .map((l) => ({ text: filled(l) ? depth + l : "", end: eol }));
  const lines = [...kept.slice(0, head), ...middle, ...kept.slice(old.length - tail)];
  // Blank lines above the first line with text must not be longer than its indentation.
  const top = lines.findIndex((l) => filled(l.text));
  if (!stated) for (const line of lines.slice(0, top < 0 ? undefined : top)) line.text = line.text.slice(0, depth.length);
  const written = replace(text, node, lines.map((l, i) => l.text + (i === lines.length - 1 ? last : l.end)).join(""));
  // YAML measures the indentation on the first line. When that line starts
  // with a space of its own, the mark has to state it.
  if (stated || !next.find(filled)?.startsWith(" ")) return written;
  const by = from === undefined ? 0 : depth.length - from;
  if (by < 1 || by > 9)
    // It cannot be stated here. Quotes keep the space as well.
    return replace(text, { from: mark.from, to: node.to }, double(text.slice(mark.from, mark.to).includes("-") ? value : `${value}\n`) + last);
  return written.slice(0, mark.from + 1) + by + written.slice(mark.from + 1);
}

/** Change a key's value, or add the key when the file does not state it. */
export function setKey(
  text: string,
  map: Mapping,
  key: string,
  value: string,
  asText = false,
) {
  const found = map.pairs.find((p) => p.key === key);
  if (found?.value?.kind === "scalar") return setScalar(text, found.value, value, asText);
  if (found) return;
  return insertPair(text, map, `${key}: ${scalar(value, asText)}`);
}

/** Change the value of a variable of this type. The engine refuses a number in
 * quotes for one that is not text, so quotes around the old value go. */
export function setTyped(text: string, map: Mapping, key: string, value: string, type: string) {
  const old = at(map, key);
  const bare = !/^(string|date|datetime)$/.test(type) && TYPED.test(value);
  if (bare && old?.kind === "scalar" && old.style === "quoted") return replace(text, old, value);
  return setKey(text, map, key, value, type === "string");
}

/** Add a "key: value" entry, which may span lines, at the end of a mapping. */
export function insertPair(text: string, map: Mapping, entry: string) {
  const last = map.pairs.at(-1);
  if (map.flow) {
    // Directly after the last value, before any comma or comment of its own.
    const end = last?.to ?? map.from + 1;
    return text.slice(0, end) + (last ? ", " : " ") + entry + (last ? "" : " ") + text.slice(end);
  }
  // Beside a key that is written as `? key`, another would need the same.
  if (!last || /(^|[\r\n])[ \t-]*\?[ \t]*$/.test(text.slice(0, last.from)) || /^\?\s/.test(text.slice(last.from))) return;
  const eol = newline(text);
  const pad = indentAt(text, last.from);
  const block = entry
    .split("\n")
    .map((l) => (l ? pad + l : l))
    .join(eol);
  return append(text, last, eol + block);
}

/** Add lines after a node, without a change to a text at the end of it. */
function append(text: string, node: Pair | Item, lines: string) {
  const end = contentEnd(text, node);
  const block = ends(lastValue(node));
  // A blank line in front would become a part of it.
  const added = block?.keeps ? lines.replace(/^(\r?\n)+/, newline(text)) : lines;
  let before = text.slice(0, end);
  // It ends with the file, without a line break, and would gain one.
  if (block && !text.slice(end).includes("\n") && before.trimEnd().length > block.mark.to)
    before = replace(before, block.mark, text.slice(block.mark.from, block.mark.to).replace(/[+-]/, "") + "-");
  return before + added + text.slice(end);
}

/** Whether the rest of the file repeats a value that this part defines. It
 * would then lose that value, or take another one of the same name. */
export function repeated(text: string, { from, to }: Span) {
  const rest = text.slice(0, from) + text.slice(to);
  return [...text.slice(from, to).matchAll(/&([^\s,[\]{}]+)/g)].some(([, name]) => rest.includes(`*${name}`));
}

/** Add a value to the end of a list, or take it out. Other items stay as
 * they are written, with their comments. */
export function addValue(text: string, list: Sequence, value: string) {
  return insertItem(text, list, list.items.length - 1, `${list.flow ? "" : "- "}${scalar(value)}`);
}

export function dropValue(text: string, list: Sequence, value: string) {
  const index = list.items.findIndex((i) => i.value?.kind === "scalar" && i.value.value === value);
  return index < 0 ? undefined : removeItem(text, list, index);
}

export function insertItem(text: string, list: Sequence, after: number, entry: string) {
  if (list.flow) {
    const end = list.items[after]?.to ?? list.from + 1;
    return after < 0
      ? text.slice(0, end) + entry + (list.items.length ? ", " : "") + text.slice(end)
      : text.slice(0, end) + ", " + entry + text.slice(end);
  }
  const eol = newline(text);
  const first = list.items[0];
  if (!first) return;
  const pad = indentAt(text, first.from);
  const block = entry
    .split("\n")
    .map((l) => (l ? pad + l : l))
    .join(eol);
  if (after < 0) {
    const start = lineStart(text, first.from);
    return text.slice(0, start) + block + eol + text.slice(start);
  }
  // Its deeper comments stay with it. After the new item they could become a
  // part of a text at the end of that one.
  const own = ownComments(text, contentEnd(text, list.items[after]), pad.length);
  return own ? text.slice(0, own) + eol + block + text.slice(own) : append(text, list.items[after], eol + block);
}

/** Where the last comment after an item ends that stands deeper than the item,
 * if there is one. */
function ownComments(text: string, from: number, depth: number) {
  let end: number | undefined;
  for (const line of text.slice(from).matchAll(/\r?\n(?:([ \t]*)#[^\r\n]*|[ \t]*(?=\r?\n|$))/gy))
    if (line[1] !== undefined && line[1].length > depth) end = from + line.index + line[0].length;
  return end;
}

export function removeItem(text: string, list: Sequence, index: number) {
  if (list.items.length < 2 || repeated(text, list.items[index])) return;
  return list.flow
    ? removeFlow(text, list.items, index)
    : removeLines(text, list.items[index], lastValue(list.items[index - 1]));
}

/** Take out one of several entries of a mapping. */
export function removePair(text: string, map: Mapping, key: string) {
  const index = map.pairs.findIndex((p) => p.key === key);
  const entry = map.pairs[index];
  if (!entry || map.pairs.length < 2 || repeated(text, entry)) return;
  if (map.flow) return removeFlow(text, map.pairs, index);
  // The first entry can share its line with what the mapping is in.
  if (text.slice(lineStart(text, entry.from), entry.from).trim()) return;
  return removeLines(text, entry, lastValue(map.pairs[index - 1]));
}

function removeFlow(text: string, all: Span[], index: number) {
  const { from, to } = all[index];
  const next = all[index + 1];
  const before = all[index - 1];
  if (next) {
    const gap = text.slice(to, next.from);
    if (!gap.includes("#")) return replace(text, { from, to: next.from }, "");
    // A comment on the same line goes too. Any other is about what follows.
    const own = /^\s*,([ \t]*#[^\r\n]*)?/.exec(gap);
    return own ? replace(text, { from, to: to + own[0].length }, "") : undefined;
  }
  // YAML allows a comma to stay behind, which keeps a comment after it.
  const note = before && text.slice(before.to, from).includes("#");
  const left = replace(text, { from: note || !before ? from : before.to, to }, "");
  if (before && !note) return left;
  // Nothing is left for a comma after the value to follow. Comments may stand
  // between the two, and those stay.
  const rest = /^((?:\s|#[^\r\n]*[\r\n])*),/.exec(text.slice(to));
  if (!rest) return left;
  return replace(text, { from, to: to + rest[0].length }, rest[1].includes("#") ? rest[1] : "");
}

function removeLines(text: string, node: Pair | Item, before?: Yaml) {
  let end = lineEnd(text, contentEnd(text, node));
  const start = lineStart(text, node.from);
  // Take one separating blank line along, but never a comment.
  const blank = text.slice(end).match(/^[ \t]*\r?\n/);
  // A text before it that keeps the blank lines after it would gain these.
  if (ends(before)?.keeps) end += text.slice(end).match(/^([ \t]*\r?\n)*/)![0].length;
  else if (blank && /(^|\n)[ \t]*\r?\n$/.test(text.slice(0, start))) end += blank[0].length;
  // A comment that stays behind would become a part of the text before it.
  const block = ends(before);
  // So would a line of spaces that is longer than its indentation.
  let longer = 0;
  for (const line of block ? text.slice(end).matchAll(/([ \t]*)(?:\r?\n|$)/gy) : [])
    if (line[1].length > block!.depth) longer = line.index + line[0].length;
  end += longer;
  const next = /^(?:[ \t]*\r?\n)*( *)#/.exec(text.slice(end));
  if (block && next && next[1].length >= block.depth && !/^\s*#/m.test(text.slice(before!.to, start))) return;
  return text.slice(0, start) + text.slice(end);
}

/** The last value in a node. The parser counts comments that follow as part
 * of a node, but not as part of a single value. */
function ending(node: Syntax): Syntax {
  if (/^(Flow|.*Literal$)/.test(node.name)) return node;
  let last = node.lastChild;
  while (last?.name === "Comment") last = last.prevSibling;
  return last ? ending(last) : node;
}

/** As `ending`, for a converted node. A line of a text can look like a
 * comment, and must not be taken for one. */
function lastValue(node?: Yaml | Pair | Item | null): Yaml | undefined {
  if (!node) return;
  if (!("kind" in node)) return lastValue(node.value);
  if (node.kind === "other" || node.kind === "scalar" || node.flow) return node;
  return lastValue(node.kind === "map" ? node.pairs.at(-1) : node.items.at(-1));
}

const ends = (value?: Yaml) => (value && "block" in value ? value.block : undefined);

/** Where a node's own text ends, without the blank lines and comments that
 * the parser counts as part of it. A comment on its last line is its own. */
export function contentEnd(text: string, node: Yaml | Pair | Item) {
  const value = lastValue(node);
  const last = !value ? 0 : value.kind === "other" ? value.end : value.to;
  const lines = text.slice(node.from, node.to).split("\n");
  while (
    lines.length > 1 &&
    node.from + lines.join("\n").length > last &&
    /^\s*(#.*)?$/.test(lines.at(-1)!)
  )
    lines.pop();
  const end = node.from + lines.join("\n").trimEnd().length;
  const note = /^[ \t]+#[^\r\n]*/.exec(text.slice(end));
  let longer = 0;
  let stop = end + (note?.[0].trimEnd().length ?? 0);
  // Spaces at the end of the line stay on it. In a text they are part of it.
  stop += /^[ \t]*(?=\r?\n|$)/.exec(text.slice(stop))?.[0].length ?? 0;
  const block = ends(value);
  // A line of spaces belongs to the text if it is longer than its indentation.
  if (block)
    for (const line of text.slice(stop).matchAll(/\r?\n([ \t]*)(?=\r?\n|$)/gy))
      if (line[1].length > block.depth) longer = line.index + line[0].length;
  stop += longer;
  // All but the last of the line breaks that follow, which ends the text.
  const blank = block?.keeps && /^[ \t]*(\r?\n[ \t]*(?=\r?\n))*/.exec(text.slice(stop));
  return stop + (blank ? blank[0].length : 0);
}

export function lineOf(text: string, at: number) {
  let line = 1;
  for (let i = text.indexOf("\n"); i >= 0 && i < at; i = text.indexOf("\n", i + 1))
    line++;
  return line;
}

/**
 * What a text becomes when it is edited in a text box, which shows every line
 * ending as `\n`. Only the part that was edited changes.
 */
export function retyped(before: string, shown: string) {
  // Where each character that is shown begins in the text.
  const at: number[] = [];
  let old = "";
  for (let i = 0; i < before.length; i++) {
    at.push(i);
    if (before[i] === "\r") {
      old += "\n";
      if (before[i + 1] === "\n") i++;
    } else old += before[i];
  }
  at.push(before.length);
  let start = 0;
  while (start < old.length && start < shown.length && old[start] === shown[start]) start++;
  let end = 0;
  while (end < old.length - start && end < shown.length - start && old[old.length - 1 - end] === shown[shown.length - 1 - end]) end++;
  const typed = shown.slice(start, shown.length - end).replace(/\n/g, newline(before));
  return before.slice(0, at[start]) + typed + before.slice(at[old.length - end]);
}
