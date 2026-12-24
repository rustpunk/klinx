// Turns a CSV file into the first lines of a pipeline.
import type { Data } from "./host";
import { count } from "./words";
import { DATE } from "./pipeline";
import { scalar } from "./yaml";

export const MOST_BYTES = 24 * 1024 * 1024;

export type Column = { name: string; source_name?: string; type: string; empty: boolean };
export type Csv = { delimiter: string; columns: Column[] };
export type Given = { name: string; data: Data };

/** Read the file as text, or say why that is not possible. */
export async function textOf(file: File): Promise<string> {
  try {
    return new TextDecoder("utf-8", { fatal: true, ignoreBOM: true }).decode(await file.arrayBuffer());
  } catch {
    throw new Error(`${file.name} is not UTF-8 text.`);
  }
}

/** Every record of a CSV text as cells. Quotes can hold separators and line ends. */
export function* records(text: string, delimiter: string): Generator<string[]> {
  let row: string[] = [];
  let i = text.startsWith("\uFEFF") ? 1 : 0;
  while (i < text.length) {
    let cell = "";
    if (text[i] === '"') {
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
    // Empty lines hold no record.
    if (row.length > 1 || row[0]) yield row;
    row = [];
  }
}

const separators = { ",": "commas", ";": "semicolons", "\t": "tabs", "|": "bars" };

/** Only what the engine reads as the same value. A code such as 007 is text. */
const FORMS: [string, (cell: string) => boolean][] = [
  ["int", (c) => /^(0|-?[1-9]\d{0,14})$/.test(c)],
  ["float", (c) => /^-?(0|[1-9]\d{0,14})(\.\d{1,15})?$/.test(c)],
  ["bool", (c) => /^(true|false)$/i.test(c)],
  ["date", (c) => DATE.test(c) && new Date(`${c}T00:00:00Z`).toISOString().startsWith(c)],
];

/** A name that expressions can use, close to the one in the file. */
export function plainName(text: string, other: string) {
  const name = text
    .normalize("NFKD")
    .replace(/[\u0300-\u036f]/g, "")
    .replace(/[^A-Za-z0-9_]+/g, "_")
    .replace(/^_+|_+$/g, "")
    .toLowerCase();
  return !name ? other : /^\d/.test(name) ? `_${name}` : name;
}

export function readCsv(file: string, text: string): Csv {
  const first = (d: string) => records(text, d).next().value ?? [];
  const delimiter = Object.keys(separators).reduce((best, d) => (first(d).length > first(best).length ? d : best), ",");
  const all = records(text, delimiter);
  const head: string[] = all.next().value ?? [];
  if (!head.length || text.includes("\0")) throw new Error(`${file} does not hold any rows of text. Choose a CSV file.`);
  const blank = head.findIndex((h) => !h.trim());
  if (blank >= 0) throw new Error(`Column ${count(blank + 1)} of ${file} has no name. The first row must name every column.`);
  const twice = head.find((h, i) => head.indexOf(h) < i);
  if (twice !== undefined) throw new Error(`${file} has two columns named ${twice}. Every column needs a name of its own.`);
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
  const taken = new Set<string>();
  const columns = head.map((h, c): Column => {
    // Expressions can use a name of one word only. The file keeps its own.
    const base = /^[A-Za-z_]\w*$/.test(h) ? h : plainName(h, `column_${c + 1}`);
    let name = base;
    for (let i = 2; taken.has(name) || (name !== h && head.includes(name)); i++) name = `${base}_${i}`;
    taken.add(name);
    const type = (seen[c].filled && FORMS.find((_, f) => fits[c][f])?.[0]) || "string";
    return { name, source_name: name === h ? undefined : h, type, empty: seen[c].empty && type !== "string" };
  });
  return { delimiter, columns };
}

const stem = (file: string) => file.replace(/\.[^.]*$/, "");
export const stepName = (file: string) => plainName(stem(file), "input");

/** A step that reads the file. Lines after the first are not indented. */
export function source(name: string, file: string, csv: Csv) {
  return [
    "- type: source",
    `  name: ${scalar(name, true)}`,
    "  config:",
    `    name: ${scalar(name, true)}`,
    "    type: csv",
    `    path: ${scalar(`./${file}`, true)}`,
    "    options:",
    "      has_header: true",
    ...(csv.delimiter === "," ? [] : [`      delimiter: ${JSON.stringify(csv.delimiter)}`]),
    "    schema:",
    ...csv.columns.map(
      (c) =>
        `      - { name: ${scalar(c.name, true)}${c.source_name === undefined ? "" : `, source_name: ${JSON.stringify(c.source_name)}`}, type: ${c.empty ? `{ nullable: ${c.type} }` : c.type} }`,
    ),
  ].join("\n");
}

/** A whole pipeline that reads the file and writes every record of it. */
export function starter(file: string, csv: Csv) {
  const name = stepName(file);
  const result = name === "result" ? "result_out" : "result";
  const steps = `${source(name, file, csv)}

- type: sink
  name: ${result}
  input: ${scalar(name, true)}
  config:
    name: ${result}
    type: csv
    path: ./${result}.csv
`;
  return `pipeline:
  name: ${scalar(name, true)}

error_handling:
  strategy: continue
  dlq:
    path: ./errors.csv

nodes:
${steps.replace(/^(?=.)/gm, "  ")}`;
}
