// Finds out how the records of a file are laid out, so that a step can read it.
import { FORMS, inVariable, readCsv, unlike } from "./start";
import type { Column, Layout } from "./start";
import { mixedLines, mixedRows } from "./mixed";
import type { Mark, Rows } from "./mixed";
import { count } from "./words";

/** One way to read a file. A list inside a list can be read by its own entries. */
export type Reading = { each: string; records: number; layout: () => Layout };
export type Found = {
  readings: Reading[];
  /** Lines without separators. Only a person knows where their columns start. */
  lines?: Lines;
  /** Rows of different lengths, which seem to be of several kinds. */
  rows?: Rows;
  /** What seems to tell the kinds of its lines or rows apart. */
  mark?: Mark;
};

/** `nested` holds what no field can hold by itself, such as a list of records.
 * `twice` comes from two places that Clinker gives the same name. */
type Leaves = Map<string, { values: unknown[]; list: boolean; nested?: boolean; twice?: boolean }>;

const isObject = (v: unknown): v is { [key: string]: unknown } => typeof v === "object" && v !== null && !Array.isArray(v);
const holdsObjects = (v: unknown): v is unknown[] => Array.isArray(v) && v.some(isObject);
const under = (path: string, name: string) => (path ? `${path}.${name}` : name);

/** Fields that hold the values of all records. */
function columnsOf(records: Leaves[], forms: (value: unknown) => string[], noteOn?: (value: unknown) => string | undefined): Column[] {
  const seen = new Map<string, { filled: number; empty: boolean; bare: boolean; list: boolean; fits?: string[]; note?: string }>();
  const having = (what: "nested" | "twice") => new Set(records.flatMap((r) => [...r].flatMap(([path, leaf]) => (leaf[what] ? [path] : []))));
  const [nested, twice] = [having("nested"), having("twice")];
  const within = (above: string, all: Iterable<string>) => [...all].some((path) => path.startsWith(`${above}.`));
  for (const record of records)
    for (const [path, { values, list, nested: odd }] of record) {
      if (odd && !twice.has(path) && !within(path, nested)) continue;
      const field = seen.get(path) ?? { filled: 0, empty: false, bare: true, list: false };
      seen.set(path, field);
      field.filled++;
      field.list ||= list;
      field.bare &&= values.length > 0 && values.every((v) => v === undefined);
      for (const value of values) {
        if (value === null || value === undefined) field.empty = true;
        else {
          const all = forms(value);
          field.fits = field.fits ? field.fits.filter((f) => all.includes(f)) : all;
          field.note ??= noteOn?.(value);
        }
      }
    }
  for (const [path, { bare }] of seen) if (bare) seen.delete(path);
  // Lists of records alone are read by their entries, and not as a field.
  for (const [path, { fits }] of seen) if (nested.has(path) && !fits && !twice.has(path) && !within(path, nested)) seen.delete(path);
  // Clinker writes the lists that are no field below what they are inside of.
  // Nothing else can be written there, so a value gets a name of its own. An
  // empty one is left out, unless it stands beside such a list in one record.
  const inner = [...nested].filter((path) => !seen.has(path));
  const above = [...seen.keys()].filter((path) => within(path, inner));
  const beside = (path: string) => records.some((r) => r.has(path) && within(path, r.keys()));
  for (const path of above) if (!seen.get(path)!.fits && !nested.has(path) && !beside(path)) seen.delete(path);
  const own = [...seen.keys()];
  // Each is inside of others, and none of them can share a name with a field.
  const outer = inner.flatMap((path) => path.split(".").map((_, i, parts) => parts.slice(0, i + 1).join(".")));
  const names = unlike(own, [...outer, ...records.flatMap((r) => [...r.keys()])], own.map((path) => (above.includes(path) ? `${path}_value` : path)));
  return [...seen].map(([path, field], i): Column => {
    // The same field is a list of records elsewhere, and only a field of any
    // kind takes both.
    if (nested.has(path)) return { name: names[i], source_name: names[i] === path ? undefined : path, type: "any", empty: false, list: twice.has(path) || undefined };
    // Values of several kinds, or none to tell the kind from.
    const type = field.fits?.[0] ?? "any";
    const empty = type !== "any" && (field.empty || field.filled < records.length);
    return { name: names[i], source_name: names[i] === path ? undefined : path, type, empty, list: field.list || undefined, note: field.note };
  });
}

/** A JSON value keeps its kind. A text is only read as a date if all are. */
const kindsOf = (v: unknown) =>
  typeof v === "string"
    ? FORMS.filter(([type, is]) => type === "date" && is(v)).map(([type]) => type).concat("string")
    : typeof v === "boolean"
      ? ["bool"]
      : Array.isArray(v)
        ? ["any"]
      : !Number.isInteger(v) || Math.abs(v as number) > 2 ** 64
        ? ["float"]
        // The browser rounds larger ones, so nobody can tell here whether
        // Clinker takes them for whole numbers.
        : Number.isSafeInteger(v)
          ? ["int", "float"]
          : ["any"];
const formsOf = (v: unknown) => FORMS.filter(([, is]) => is(v as string)).map(([type]) => type);
const textKinds = (v: unknown) => formsOf(v).concat("string");
/** Clinker makes a number or a yes or no of any text in XML that looks like one,
 * and a field for text then refuses it. */
const whole = (v: string) => /^[+-]?\d+$/.test(v) && BigInt.asIntN(64, BigInt(v.replace("+", ""))) === BigInt(v.replace("+", ""));
const converted = (v: string) => whole(v) || /^[+-]?(\d+\.\d*|\.\d+|\d+(?=e))(e[+-]?\d+)?$/i.test(v) || v === "true" || v === "false";
const xmlKinds = (v: unknown) => (converted(v as string) ? formsOf(v) : textKinds(v));
const zeros = (v: unknown) => (whole(v as string) && /^[+-]?0\d/.test(v as string) ? `Clinker reads ${v} in XML as ${BigInt((v as string).replace("+", ""))}` : undefined);

function jsonLeaves(record: unknown, split: string | undefined, entry: unknown): Leaves {
  const out: Leaves = new Map();
  const put = (path: string, values: unknown[], list: boolean, nested = false) => {
    const known = out.get(path);
    if (!known) return void out.set(path, { values, list, nested });
    // Clinker keeps a list from either place as one value among the others.
    const odd = nested || list || known.nested || (known.list && !known.twice);
    out.set(path, { values: odd ? [] : known.values.concat(values), list: true, nested: odd, twice: true });
  };
  // A key can be empty, so what is in the entry can have the path of the entry.
  const walk = (value: { [key: string]: unknown }, path: string, within = false) => {
    for (const [key, own] of Object.entries(value)) {
      const at = under(path, key);
      const splits = at === split && !within;
      const v = splits ? entry : own;
      if (isObject(v)) walk(v, at, within || splits);
      // An entry that is a list itself is one value of its record.
      else if (splits && Array.isArray(v)) put(at, [v], false);
      else if (Array.isArray(v)) {
        const nested = v.some((e) => isObject(e) || Array.isArray(e));
        put(at, nested ? [] : v, !nested, nested);
      } else if (v !== undefined) put(at, [v], false);
    }
  };
  if (isObject(record)) walk(record, "");
  return out;
}

/** The lists of records in a JSON value that are not inside another one. */
function lists(value: unknown, path = "", found = new Map<string, unknown[]>()) {
  if (holdsObjects(value)) {
    found.set(path, (found.get(path) ?? []).concat(value));
  } else if (isObject(value)) for (const [key, v] of Object.entries(value)) lists(v, under(path, key), found);
  return found;
}

/** The value at a path. A key can have dots of its own. */
function inside(value: unknown, path: string): unknown {
  if (!isObject(value)) return;
  if (path in value) return value[path];
  for (const key of Object.keys(value)) {
    const found = path.startsWith(`${key}.`) ? inside(value[key], path.slice(key.length + 1)) : undefined;
    if (found !== undefined) return found;
  }
}

/** Two values can only have one path if a key is empty or has a dot. */
const dotted = (value: unknown): boolean =>
  Array.isArray(value) ? value.some(dotted) : isObject(value) && Object.entries(value).some(([key, v]) => !key || key.includes(".") || dotted(v));

/** How many values of a record have a path, or two if an empty key leads there.
 * A key can have dots of its own. */
const places = (value: unknown, path: string, at = "", each = 1): number =>
  !isObject(value)
    ? 0
    : Object.entries(value).reduce((n, [key, v]) => {
        const by = key ? each : 2;
        return n + (under(at, key) === path ? by : 0) + places(v, path, under(at, key), by);
      }, 0);

/** A key that Clinker would take for a value of the machine it runs on. */
function variable(value: unknown): string | undefined {
  if (Array.isArray(value)) for (const v of value) {
    const found = variable(v);
    if (found !== undefined) return found;
  }
  if (isObject(value)) for (const [key, v] of Object.entries(value)) {
    const found = key.includes("${") ? key : variable(v);
    if (found !== undefined) return found;
  }
}

function readJson(file: string, text: string): Found {
  const body = text.replace(/^\uFEFF/, "");
  let whole: unknown;
  let lined = false;
  try {
    whole = JSON.parse(body);
  } catch (e) {
    const lines = body.split("\n");
    if (lines.filter((l) => l.trim()).length < 2) throw new Error(`${file} is not complete JSON. ${(e as Error).message}`);
    whole = lines.flatMap((line, i) => {
      if (!line.trim()) return [];
      try {
        return [JSON.parse(line)];
      } catch {
        throw new Error(`${file} is not complete JSON. Check line ${count(i + 1)}.`);
      }
    });
    lined = true;
  }
  const named = variable(whole);
  if (named !== undefined) throw new Error(inVariable(named));
  const all = [...lists(whole)];
  // The engine takes every dot in this path for a step into another value.
  const found = all.filter(([path]) => !path || path.split(".").reduce((v, key) => (isObject(v) ? v[key] : undefined), whole) !== undefined);
  if (all.length && !found.length) throw new Error(`${file} keeps its records under ${all[0][0]}. Clinker cannot find them there, because the name has a dot in it. Use another name in the file.`);
  if (!found.length) {
    if (!isObject(whole)) throw new Error(`${file} does not hold a list of records. Each record must be an object with named values, such as {"id": 1}.`);
    // One line is read as a list of one line.
    if (body.trim().includes("\n")) throw new Error(`${file} holds one record and no list of records. Put it in square brackets, or on one line.`);
    found.push(["", [whole]]);
    lined = true;
  }
  const readings = found.flatMap(([path, records]): Reading[] => {
    const options: Layout["options"] = path ? [["format", "object"], ["record_path", path]] : [["format", lined ? "ndjson" : "array"]];
    const reading = (each: string, leaves: () => Leaves[], total: number, split?: string): Reading => ({
      each,
      records: total,
      layout: () => ({ format: "json", options, split, columns: columnsOf(leaves(), kindsOf) }),
    });
    const inner = new Set(records.flatMap((r) => (isObject(r) ? Object.entries(r).flatMap(([k, v]) => [...lists(v, k).keys()]) : [])));
    const entries = (r: unknown, split: string): unknown[] => {
      const value = inside(r, split);
      // A record without entries is still a record.
      return Array.isArray(value) && value.length ? value : [Array.isArray(value) ? undefined : value];
    };
    const by = (split: string) => records.flatMap((r) => entries(r, split).map((e) => jsonLeaves(r, split, e)));
    // Clinker splits one list of a record, and writes only one of two values
    // that have the same path in an entry.
    const splits = records.some(dotted)
      ? [...inner].filter(
          (split) =>
            split.split(".").every(Boolean) &&
            records.every((r) => places(r, split) < 2) &&
            !by(split).some((leaves) => [...leaves].some(([path, { twice }]) => twice && path.startsWith(`${split}.`))),
        )
      : [...inner];
    return [
      reading(path ? `entry of ${path}` : "entry of the list", () => records.map((r) => jsonLeaves(r, undefined, undefined)), records.length),
      ...splits.map((split) => reading(`entry of ${under(path, split)}`, () => by(split), records.reduce<number>((n, r) => n + entries(r, split).length, 0), split)),
    ];
  });
  return { readings };
}

const kids = (e: Element) => [...e.children];
/** Stands for a space that is written as a reference, which Clinker keeps. */
const KEPT_SPACE = "\uE000";
/** Texts of an element. Clinker ends one at everything that is not text, also at
 * a comment, and takes a CDATA section as it is. */
const texts = (e: Element) => {
  const parts: string[] = [];
  let run = "";
  const end = () => {
    parts.push(run.replace(/^[ \t\r\n]+|[ \t\r\n]+$/g, ""));
    run = "";
  };
  for (const node of e.childNodes)
    if (node.nodeType === Node.TEXT_NODE) run += node.nodeValue;
    else {
      end();
      if (node.nodeType === Node.CDATA_SECTION_NODE) parts.push(node.nodeValue!);
    }
  end();
  return parts.filter(Boolean);
};
const attributes = (e: Element) => [...e.attributes].filter((a) => a.name !== "xmlns" && a.prefix !== "xmlns");
const holdsFields = (e: Element) => e.childElementCount > 0 || attributes(e).length > 0;

function xmlLeaves(record: Element, split: string | undefined, entry: Element | undefined): Leaves {
  const out: Leaves = new Map();
  const put = (path: string, value: unknown) => {
    const known = out.get(path);
    if (known) (known.values.push(value), (known.list = true));
    else out.set(path, { values: [value], list: false });
  };
  const walk = (e: Element, path: string) => {
    // Clinker keeps the spaces around these, and the prefix of their names.
    for (const a of attributes(e)) put(under(path, `@${a.name}`), a.value || null);
    for (const child of kids(e)) {
      const at = under(path, child.localName);
      if (at === split && child !== entry) continue;
      const own = texts(child);
      own.forEach((t) => put(at, t));
      // Clinker reads no value here. A field is only made of it, as `undefined`
      // says, if the element has a text elsewhere and not just attributes.
      if (!own.length && !child.childElementCount) put(at, attributes(child).length ? undefined : null);
      walk(child, at);
    }
  };
  walk(record, "");
  return out;
}

/** Elements that repeat inside one other element and are in no other such one,
 * by their path. */
function repeated(from: Element[], join: string) {
  const all = new Map<string, Element[]>();
  const twice = new Set<string>();
  const walk = (e: Element, path: string) => {
    const here = new Map<string, number>();
    for (const child of kids(e)) {
      const at = path ? path + join + child.localName : child.localName;
      const known = all.get(at);
      if (known) known.push(child);
      else all.set(at, [child]);
      here.set(at, (here.get(at) ?? 0) + 1);
      if (here.get(at)! > 1 && holdsFields(child)) twice.add(at);
      walk(child, at);
    }
  };
  from.forEach((e) => walk(e, ""));
  const outer = [...twice].filter((path) => ![...twice].some((other) => path.startsWith(other + join)));
  return outer.map((path) => [path, all.get(path)!] as const);
}

function readXml(file: string, text: string): Found {
  const declared = /^\uFEFF?<\?xml[^>]*encoding\s*=\s*["']([^"']+)/.exec(text)?.[1];
  if (declared && !/^utf-?8$/i.test(declared)) throw new Error(`${file} says it is written in ${declared}. Clinker reads XML in UTF-8 only. Save it as UTF-8 first.`);
  const document = new DOMParser().parseFromString(text.replace(/^\uFEFF/, "").replace(/&#(x0*(20|9|a|d)|0*(32|9|10|13));/gi, KEPT_SPACE), "application/xml");
  if (document.querySelector("parsererror") || !document.documentElement) throw new Error(`${file} is not complete XML.`);
  const root = document.documentElement;
  const outer = repeated([root], "/").map(([path, all]) => [`${root.localName}/${path}`, all] as [string, Element[]]);
  if (!outer.length) {
    // Nothing repeats, so the file may hold one record. It is the first
    // element that is more than a wrapper around another.
    let only: Element = root;
    let path: string = only.localName;
    while (only.childElementCount === 1 && !attributes(only).length && only.children[0].childElementCount) {
      only = only.children[0];
      path += `/${only.localName}`;
    }
    if (!holdsFields(only)) throw new Error(`${file} does not hold records with named values.`);
    outer.push([path, [only]]);
  }
  const last = (path: string, by: string) => path.split(by).pop()!;
  const readings = outer.flatMap(([path, records]): Reading[] => {
    const options: Layout["options"] = [["record_path", path]];
    const reading = (each: string, leaves: () => Leaves[], total: number, split?: string): Reading => ({
      each,
      records: total,
      layout: () => ({ format: "xml", options, split, columns: columnsOf(leaves(), xmlKinds, zeros) }),
    });
    return [
      reading(last(path, "/"), () => records.map((r) => xmlLeaves(r, undefined, undefined)), records.length),
      ...repeated([...records], ".").flatMap(([split, entries]) => {
        // An entry with a text in several parts is a list itself, and Clinker
        // does not split a field that also holds lists.
        if (entries.some((e) => texts(e).length > 1)) return [];
        const of = new Map<Element, Element[]>(records.map((r) => [r, []]));
        for (const e of entries) {
          let record: Element | null = e;
          while (record && !of.has(record)) record = record.parentElement;
          of.get(record!)!.push(e);
        }
        // A record without entries is still a record.
        const all = () => records.flatMap((r) => (of.get(r)!.length ? of.get(r)! : [undefined]).map((e) => xmlLeaves(r, split, e)));
        const total = records.reduce((n, r) => n + (of.get(r)!.length || 1), 0);
        return reading(`${last(split, ".")} of ${/^[aeiou]/i.test(last(path, "/")) ? "an" : "a"} ${last(path, "/")}`, all, total, split);
      }),
    ];
  });
  return { readings };
}

const MOST_ELEMENTS = { x12: 32, edifact: 32, hl7: 64 };

/** Messages made of segments. The engine names their fields by position. */
function readSegments(format: "x12" | "edifact" | "hl7", segments: string[][], service: RegExp): Found {
  const kept = segments.filter((s) => s[0] && !service.test(s[0]));
  const longest = (all: string[][]) => all.reduce((most, s) => Math.max(most, s.length - 1), 1);
  const most = longest(segments);
  const own = { x12: ["seg_id", "group_ref", "set_ref", "set_type"], edifact: ["seg_id", "msg_ref", "msg_type"], hl7: ["seg_id", "set_ref", "set_type"] }[format];
  const letter = format === "hl7" ? "f" : "e";
  const used = longest(kept);
  const columns = [...own, ...Array.from({ length: used }, (_, i) => `${letter}${String(i + 1).padStart(2, "0")}`)].map((name) => ({ name, type: "string", empty: name !== "seg_id" }));
  const options: Layout["options"] = most > MOST_ELEMENTS[format] ? [[format === "hl7" ? "max_fields" : "max_elements", String(most)]] : [];
  return { readings: [{ each: "segment", records: kept.length, layout: () => ({ format, options, columns }) }] };
}

/** Cut a text at a separator, except where another character comes before it. */
function cut(text: string, by: string, release: string) {
  const parts = [""];
  for (let i = 0; i < text.length; i++)
    if (text[i] === release && i + 1 < text.length) parts[parts.length - 1] += text[i] + text[++i];
    else if (text[i] === by) parts.push("");
    else parts[parts.length - 1] += text[i];
  return parts;
}

/** `numbers` are those in the file, if these are only some of its lines. */
export type Lines = { crlf: boolean; lines: string[]; numbers?: number[] };

const bytes = new TextEncoder();
const ASCII = /^[\0-\x7f]*$/;
const size = (text: string) => (ASCII.test(text) ? text.length : bytes.encode(text).length);
const widest = (lines: string[]) => lines.reduce((most, l) => Math.max(most, size(l)), 0);

/** The characters of a line, each with the byte that it starts at. */
export function cells(line: string) {
  let at = 0;
  return [...line].map((c) => {
    const cell = { c, at, size: size(c) };
    at += cell.size;
    return cell;
  });
}

/** Where columns seem to start: after a gap that all lines share, or where all
 * of them change from digits to letters or back. */
export function suggestedStarts({ lines }: Lines) {
  const some = lines.filter((l) => l.trim()).slice(0, 200).map(cells);
  const kind = (c?: string) => (c === undefined || c === " " ? " " : /\d/.test(c) ? "0" : /[A-Za-z]/.test(c) ? "a" : "-");
  const at = some.map((line) => new Map(line.map((cell) => [cell.at, kind(cell.c)])));
  const starts = [0];
  const width = widest(lines);
  for (let i = 1; i < width; i++) {
    const before = at.map((l) => l.get(i - 1) ?? " ");
    const here = at.map((l) => l.get(i) ?? " ");
    const gap = before.every((k) => k === " ") && here.some((k) => k !== " ");
    const turn = at.length > 1 && before.every((k, l) => (k === "0" && here[l] === "a") || (k === "a" && here[l] === "0"));
    if (gap || turn) starts.push(i);
  }
  return starts;
}

/** Fields between the places where columns start, or what is wrong with those. */
export function fixedLayout({ crlf, lines, numbers }: Lines, starts: number[], names: string[]): Layout | string {
  const width = widest(lines);
  if (starts.some((s) => s >= width)) return `The longest line ends at ${count(width)}.`;
  const numberOf = (l: number) => count(numbers?.[l] ?? l + 1);
  const columns: Column[] = [];
  for (const [i, start] of starts.entries()) {
    const end = starts[i + 1] ?? width;
    let fits: string[] | undefined;
    let empty = false;
    for (const [l, line] of lines.entries()) {
      // Most lines take up one byte for each letter.
      const wide = !ASCII.test(line) && cells(line);
      const length = wide ? size(line) : line.length;
      if (wide && wide.some((c) => (c.at < start && c.at + c.size > start) || (c.at < end && c.at + c.size > end)))
        return `Column ${count(i + 1)} starts or ends in the middle of a letter in line ${numberOf(l)}. Letters such as é take up two places.`;
      if (length > start && length < end) return `Line ${numberOf(l)} ends inside column ${count(i + 1)}. Clinker needs every line to fill a column or to stop before it.`;
      const cell = (wide ? wide.filter((c) => c.at >= start && c.at < end).map((c) => c.c).join("") : line.slice(start, end)).trim();
      if (!cell) empty = true;
      else {
        const kinds = textKinds(cell);
        fits = fits ? fits.filter((f) => kinds.includes(f)) : kinds;
      }
    }
    columns.push({ name: names[i], type: fits?.[0] ?? "string", empty, start, width: end - start });
  }
  return { format: "fixed_width", options: crlf ? [["line_separator", "cr_lf"]] : [], columns };
}

function linesOf(file: string, text: string): Lines {
  const lines = text.replace(/^\uFEFF/, "").split(/\r?\n/);
  if (!lines.at(-1)) lines.pop();
  if (!lines.some((l) => l.trim()) || text.includes("\0")) throw new Error(`${file} does not hold any rows of text.`);
  return { crlf: /\r\n/.test(text), lines };
}

const reading = (layout: Layout, each: string, records: number): Found => ({ readings: [{ each, records, layout: () => layout }] });

/** The segments of an HL7 file, which only a carriage return ends. */
function hl7Segments(file: string, text: string) {
  const segments = text.split(/\r[\r\n]*/);
  const joined = (line: string) => /^[A-Z][A-Z0-9]{2}$/.test(line.slice(0, 3)) && line[3] === text[3];
  if (segments.some((s) => s.split("\n").slice(1).some(joined)))
    throw new Error(`${file} starts new lines without a carriage return. Clinker would read all of it as one segment. Save the file with CR or CRLF line endings.`);
  return segments.map((s) => s.split(text[3]));
}

/** Read a file by what is in it. Its name only settles what the content leaves open. */
export function recognise(file: string, text: string, latin1 = false): Found {
  if (file.includes("${")) throw new Error(inVariable(file));
  const start = text.replace(/^\uFEFF/, "").trimStart();
  const named = /\.(csv|tsv)$/i.test(file);
  const utf8 = (found: Found, format: string) => {
    if (latin1) throw new Error(`${file} is not UTF-8 text. Clinker reads ${format} in UTF-8 only. Save it as UTF-8 first.`);
    return found;
  };
  if (/^ISA[^A-Za-z0-9\s]/.test(start) && start.length > 105) {
    if (start !== text) throw new Error(`${file} has something before ISA, such as an empty line or a byte order mark. Clinker needs an X12 file to begin with ISA. Save it without that.`);
    const segments = start.split(start[105]).map((s) => s.trim().split(start[3]));
    const found = readSegments("x12", segments, /^(ISA|IEA|GS|GE|SE)$/);
    const [only] = found.readings;
    return latin1 ? { readings: [{ ...only, layout: () => ({ ...only.layout(), options: [...only.layout().options, ["encoding", "iso-8859-1"]] }) }] } : found;
  }
  if (/^UN[AB]/.test(start)) {
    const service = start.startsWith("UNA") ? start.slice(3, 9) : ":+.? '";
    const segments = cut(start.replace(/^UNA.{6}/s, ""), service[5], service[3]).map((s) => cut(s.trim(), service[1], service[3]));
    const found = readSegments("edifact", segments, /^(UNB|UNZ|UNG|UNE|UNT)$/);
    // Its header names the letters it is written in. This one is UTF-8.
    return /^(UNA.{6}\s*)?UNB.UNOY/s.test(start) ? utf8(found, "EDIFACT files that say UNOY") : found;
  }
  if (/^(MSH|FHS|BHS)[^A-Za-z0-9\s]/.test(start)) return utf8(readSegments("hl7", hl7Segments(file, start), /^(FHS|FTS|BHS|BTS)$/), "HL7 messages");
  // The header blocks can be missing, as in a file that Clinker wrote.
  if (/^\{[1-5]:/.test(start)) {
    if (start.split("{1:").length > 2 || start.split(/\{4:\s*[\r\n]/).length > 2) throw new Error(`${file} holds several messages. Clinker reads one SWIFT message from a file. Save each in a file of its own.`);
    const columns = ["block", "tag", "value"].map((name) => ({ name, type: "string", empty: false }));
    const fields = [...start.matchAll(/\{4:([^]*?)[\r\n]-\}/g)].flatMap((m) => m[1].match(/^:\w+:/gm) ?? []);
    return utf8(reading({ format: "swift", options: [], columns }, "field", fields.length), "SWIFT messages");
  }
  if (!named && /^[[{]/.test(start)) return utf8(readJson(file, text), "JSON");
  if (!named && start.startsWith("<")) return utf8(readXml(file, text), "XML");
  const csv = () => {
    const layout = readCsv(file, text);
    if (latin1) layout.options.push(["encoding", "iso-8859-1"]);
    return reading(layout, "row", 0);
  };
  // Its first row may not name columns, and then it has one way to be read.
  const mixed = mixedRows(text, latin1);
  if (mixed) {
    let readings: Reading[] = [];
    try {
      readings = csv().readings;
    } catch {
      // The rows are of several kinds.
    }
    return { readings, ...mixed };
  }
  if (named) return csv();
  const lines = linesOf(file, text);
  // Separators cut every line into as many cells as the first.
  const some = lines.lines.filter(Boolean).slice(0, 50);
  const separated = [",", ";", "\t", "|"].some((d) => {
    const cellsIn = some.map((l) => l.replace(/"[^"]*"/g, "").split(d).length);
    return cellsIn[0] > 1 && cellsIn.filter((n) => n === cellsIn[0]).length > cellsIn.length * 0.8;
  });
  if (separated) return csv();
  // Something else to choose, for a list of single values under one name.
  let single: Reading[] = [];
  try {
    single = csv().readings;
  } catch {
    // Its first row does not name columns.
  }
  return utf8({ readings: single, lines, mark: mixedLines(lines) }, "columns without separators");
}
