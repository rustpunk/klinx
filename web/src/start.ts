// Turns a file into the first lines of a pipeline.
import type { Data, Sent } from "./host";
import { count } from "./words";
import { DATE, nameable } from "./pipeline";
import { double, scalar } from "./yaml";

export const MOST_BYTES = 24 * 1024 * 1024;

export type Column = {
  name: string;
  source_name?: string;
  type: string;
  empty: boolean;
  /** Holds any number of values. */
  list?: boolean;
  /** The bytes of a line without separators that it takes up. */
  start?: number;
  width?: number;
  /** What to know about its values. */
  note?: string;
};
/** How a step reads a file. */
export type Layout = {
  format: "csv" | "json" | "xml" | "fixed_width" | "x12" | "edifact" | "hl7" | "swift";
  options: [string, string][];
  /** A list in each record, whose entries become records of their own. */
  split?: string;
  columns: Column[];
  /** Kinds of record with fields of their own, and what tells them apart.
   * `columns` then holds the fields of all. */
  kinds?: { by: { field: string } | { start: number; width: number }; all: LineKind[] };
};
export type LineKind = {
  id: string;
  tag: string;
  columns: Column[];
  /** Read once, for the rules of later steps. */
  header: boolean;
  /** The field with the number of records, in the line that closes the file. */
  count?: string;
};
export type Given = { name: string; data: Data };

/** A file as a test takes it, and its text. In a file that is not UTF-8, each
 * byte is one character of ISO-8859-1. */
export async function contentOf(file: File): Promise<Sent> {
  const bytes = await file.arrayBuffer();
  const sent = { name: file.name, modified: Math.max(0, file.lastModified) };
  try {
    return { ...sent, text: new TextDecoder("utf-8", { fatal: true, ignoreBOM: true }).decode(bytes) };
  } catch {
    // The browser reads "iso-8859-1" as another encoding, which differs from
    // it in these bytes only.
    const text = new TextDecoder("iso-8859-1").decode(bytes);
    const all = new Uint8Array(bytes);
    return { ...sent, text: text.replace(/[^\0-\x7f\xa0-\xff]/g, (_, at: number) => String.fromCharCode(all[at])), latin1: true };
  }
}

/** Every record of a CSV text as cells. Quotes can hold separators and line ends. */
export function* records(text: string, delimiter: string): Generator<string[]> {
  let row: string[] = [];
  let i = text.startsWith("\uFEFF") ? 1 : 0;
  while (i < text.length) {
    let cell = "";
    const quoted = text[i] === '"';
    if (quoted) {
      for (i++; i < text.length; ) {
        const end = text.indexOf('"', i);
        cell += text.slice(i, end < 0 ? undefined : end);
        i = end < 0 ? text.length : end + 1;
        if (text[i] !== '"') break;
        cell += '"';
        i++;
      }
    }
    const from = i;
    while (i < text.length && text[i] !== delimiter && text[i] !== "\n" && text[i] !== "\r") i++;
    row.push(cell + text.slice(from, i));
    if (text[i] === delimiter) {
      i++;
      if (i < text.length) continue;
      row.push("");
    } else i += text.startsWith("\r\n", i) ? 2 : 1;
    // An empty line holds no record. A cell of empty quotes is one.
    if (row.length > 1 || row[0] || quoted) yield row;
    row = [];
  }
}

const SEPARATORS = [",", ";", "\t", "|"];
/** So many records tell which separator a file has. */
const TRIED = 200;

/** The separator that gives most records as many cells as the first row. That
 * row alone can hold others, as in "size (s;m;l)". */
function separator(text: string) {
  const tried = SEPARATORS.map((by) => {
    const all = records(text, by);
    const width: number = all.next().value?.length ?? 0;
    let [fit, rows] = [0, 0];
    for (const row of all) {
      if (row.length === width) fit++;
      if (++rows === TRIED) break;
    }
    return { by, width, fit: rows ? fit / rows : 1 };
  });
  // A file of one column has no separator, so any that it does not use will do.
  const split = tried.filter((t) => t.width > 1 && t.fit >= 0.5);
  const best = (split.length ? split : tried).reduce((a, b) => (b.fit > a.fit || (b.fit === a.fit && b.width > a.width) ? b : a));
  return best.by;
}

/** A file that seems to have one column, because its first row has another
 * number of cells than most of the others. */
function misfit(text: string) {
  for (const by of SEPARATORS) {
    const all = records(text, by);
    const names: number = all.next().value?.length ?? 0;
    const widths = new Map<number, number>();
    let rows = 0;
    for (const row of all) {
      widths.set(row.length, (widths.get(row.length) ?? 0) + 1);
      if (++rows === TRIED) break;
    }
    const [cells, most] = [...widths].reduce((a, b) => (b[1] > a[1] ? b : a), [0, 0]);
    if (names > 1 && cells > 1 && most * 2 > rows) return { names, cells };
  }
}

function isDay(text: string) {
  const at = DATE.test(text) ? new Date(`${text}T00:00:00Z`) : undefined;
  // Browsers move 30 February into March or give no date at all.
  return !!at && !Number.isNaN(at.getTime()) && at.toISOString().startsWith(text);
}

export const inVariable = (name: string) => `${name} has \${ in it, which Clinker takes for a value of the machine it runs on. Use another name.`;

/** Only what the engine reads as the same value. A code such as 007 is text. */
export const FORMS: [string, (cell: string) => boolean][] = [
  ["int", (c) => /^(0|-?[1-9]\d{0,14})$/.test(c)],
  // A float keeps 15 digits in all.
  ["float", (c) => /^-?(0|[1-9]\d*)(\.\d+)?$/.test(c) && c.replace(/\D/g, "").replace(/^0+/, "").length <= 15],
  ["bool", (c) => /^(true|false)$/i.test(c)],
  ["date", isDay],
];

/** A name that expressions can use, close to the one in the file. */
export function plainName(text: string, other: string) {
  const name = text
    .normalize("NFKD")
    .replace(/[\u0300-\u036f]/g, "")
    .replace(/[^A-Za-z0-9_]+/g, "_")
    .replace(/^_+|_+$/g, "")
    .toLowerCase();
  return !name ? other : /^\d/.test(name) ? `_${name}` : nameable(name) ? name : `${name}_`;
}

/** A name for each field that is not taken twice. Expressions can use a name of
 * one word only. The file keeps its own. `others` are in the file as well, and
 * `wished` has another name for some. */
export function unlike(own: string[], others: Iterable<string> = [], wished = own) {
  const taken = new Set<string>();
  const known = new Set([...own, ...others]);
  return wished.map((h, c) => {
    const base = nameable(h) ? h : plainName(h, `column_${c + 1}`);
    let name = base;
    for (let i = 2; taken.has(name) || (name !== own[c] && known.has(name)); i++) name = `${base}_${i}`;
    taken.add(name);
    return name;
  });
}

export function readCsv(file: string, text: string): Layout {
  const delimiter = separator(text);
  const all = records(text, delimiter);
  const head: string[] = all.next().value ?? [];
  if (!head.length || text.includes("\0")) throw new Error(`${file} does not hold any rows of text. Choose a CSV file.`);
  const cut = head.length === 1 && misfit(text);
  if (cut) throw new Error(`The first row of ${file} names ${count(cut.names)} columns, but most rows below it have ${count(cut.cells)} cells. ${cut.cells > cut.names ? "Name every column, or remove the extra separators at the end of the rows." : "Remove the names of columns that the rows do not have, or add the empty cells."}`);
  const blank = head.findIndex((h) => !h.trim());
  if (blank >= 0) throw new Error(`Column ${count(blank + 1)} of ${file} has no name. The first row must name every column.`);
  const twice = head.find((h, i) => head.indexOf(h) < i);
  if (twice !== undefined) throw new Error(`${file} has two columns named ${twice}. Every column needs a name of its own.`);
  // Clinker puts a value of the machine in place of such a name.
  const named = [file, ...head].find((name) => name.includes("${"));
  if (named !== undefined) throw new Error(inVariable(named));
  const fits = head.map(() => FORMS.map(() => true));
  const seen = head.map(() => ({ empty: false, filled: false }));
  for (const row of all)
    for (let c = 0; c < head.length; c++) {
      const cell = row[c] ?? "";
      if (!cell) {
        seen[c].empty = true;
        continue;
      }
      seen[c].filled = true;
      FORMS.forEach(([, is], f) => (fits[c][f] &&= is(cell)));
    }
  const names = unlike(head);
  const columns = head.map((h, c): Column => {
    const name = names[c];
    const type = (seen[c].filled && FORMS.find((_, f) => fits[c][f])?.[0]) || "string";
    return { name, source_name: name === h ? undefined : h, type, empty: seen[c].empty && type !== "string" };
  });
  return { format: "csv", options: [["has_header", "true"], ...(delimiter === "," ? [] : [["delimiter", delimiter] as [string, string]])], columns };
}

const stem = (file: string) => file.replace(/\.[^.]*$/, "");
export const stepName = (file: string) => plainName(stem(file), "input");

const fieldLines = (columns: Column[]) =>
  columns.map((c) => {
    const parts = [`name: ${scalar(c.name, true)}`];
    if (c.source_name !== undefined) parts.push(`source_name: ${double(c.source_name)}`);
    parts.push(`type: ${c.empty ? `{ nullable: ${c.type} }` : c.type}`);
    if (c.list) parts.push("multiple: true");
    if (c.width) parts.push(`start: ${c.start}`, `width: ${c.width}`);
    return `- { ${parts.join(", ")} }${c.note ? ` # ${c.note}` : ""}`;
  });

/** A list of the fields of the file, for pipelines to share. */
export const sharedFields = (layout: Layout) => `${fieldLines(layout.columns).join("\n")}\n`;

/** The kinds of record in a file, as its schema and what is read from headers. */
function kindLines({ by, all }: NonNullable<Layout["kinds"]>) {
  const [counts, headers] = [all.filter((k) => k.count !== undefined), all.filter((k) => k.header)];
  return [
    "schema:",
    `  discriminator: { ${"field" in by ? `field: ${scalar(by.field, true)}` : `start: ${by.start}, width: ${by.width}`} }`,
    "  records:",
    ...all.flatMap((k) => [`    - id: ${scalar(k.id, true)}`, `      tag: ${scalar(k.tag, true)}`, "      columns:", ...fieldLines(k.columns).map((l) => `        ${l}`)]),
    ...(counts.length ? ["  structure:", ...counts.map((k) => `    - { record: ${scalar(k.id, true)}, count: ${scalar(k.count!, true)} }`)] : []),
    ...(headers.length
      ? [
          "envelope:",
          "  sections:",
          ...headers.flatMap((k) => [
            `    ${scalar(k.id, true)}:`,
            `      extract: { record_type: ${scalar(k.tag, true)} }`,
            "      fields:",
            ...k.columns.filter((c) => !("field" in by) || c.name !== by.field || k.columns.length === 1).map((c) => `        ${scalar(c.name, true)}: ${c.type}`),
          ]),
        ]
      : []),
  ];
}

const PLAIN = /^(true|false|\d+)$/;

/** A step that reads the file. Lines after the first are not indented. */
export function source(name: string, file: string, layout: Layout) {
  return [
    "- type: source",
    `  name: ${scalar(name, true)}`,
    "  config:",
    `    name: ${scalar(name, true)}`,
    `    type: ${layout.format}`,
    `    path: ${scalar(`./${file}`, true)}`,
    ...(layout.options.length ? ["    options:", ...layout.options.map(([k, v]) => `      ${k}: ${PLAIN.test(v) ? v : k === "delimiter" ? double(v) : scalar(v, true)}`)] : []),
    ...(layout.split === undefined ? [] : ["    split_to_rows:", `      - { field: ${scalar(layout.split, true)}, mode: split }`]),
    ...(layout.kinds ? kindLines(layout.kinds) : ["schema:", ...fieldLines(layout.columns).map((l) => `  ${l}`)]).map((l) => `    ${l}`),
  ].join("\n");
}

/** A whole pipeline that reads the file and writes every record of it. */
export function starter(file: string, layout: Layout) {
  const name = stepName(file);
  const result = name === "result" ? "result_out" : "result";
  // A run replaces its error file, so it must not be the one it reads.
  const errors = file.toLowerCase() === "errors.csv" ? "rejected" : "errors";
  // Lists and nested values only fit a format that has them.
  const type = layout.format === "json" || layout.format === "xml" ? layout.format : "csv";
  const steps = `${source(name, file, layout)}

- type: sink
  name: ${result}
  input: ${scalar(name, true)}
  config:
    name: ${result}
    type: ${type}
    path: ./${result}.${type}
`;
  return `pipeline:
  name: ${scalar(name, true)}

error_handling:
  strategy: continue
  dlq:
    path: ./${errors}.csv

nodes:
${steps.replace(/^(?=.)/gm, "  ")}`;
}
