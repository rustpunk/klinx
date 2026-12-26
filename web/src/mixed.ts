// Files that hold several kinds of record, told apart by a mark in each line.
import { cells, fixedLayout, suggestedStarts } from "./formats";
import type { Lines } from "./formats";
import { FORMS, inVariable, records, unlike } from "./start";
import type { Column, Layout } from "./start";
import { nameable } from "./pipeline";
import { count } from "./words";

/** Rows of a file with separators, which can differ in length. */
export type Rows = { delimiter: string; latin1: boolean; rows: string[][] };
/** Where the mark of a line is: a cell of a row, or bytes of a line. */
export type Mark = { start: number; width: number };
/** What a kind of line is for. `names` are those of the columns, on top. */
export type Role = "records" | "header" | "trailer" | "names";
/** What a person said about one kind. The rest is suggested. */
export type Said = { id?: string; role?: Role; names?: { [place: number]: string }; starts?: number[] };

export type Kind = {
  tag: string;
  id: string;
  /** Its lines, by their place among those that hold something. */
  at: number[];
  role: Role;
  /** What it could be for, by where its lines are. */
  roles: Role[];
  columns: Column[];
  /** Where each column starts: a byte of the line, or a cell of the row. */
  starts: number[];
  /** The field of a trailer with the number of records. */
  count?: string;
  problem?: string;
};

/** More are no kinds, but values. */
const MOST = 20;
const TRIED = 500;

const byTag = (tags: string[]) => {
  const all = new Map<string, number[]>();
  tags.forEach((tag, i) => all.get(tag)?.push(i) ?? all.set(tag, [i]));
  return all;
};

/** Whether lines with the same mark are alike, and those with another differ. */
function apart(tags: string[], sizes: number[]) {
  if (!tags.every((t) => /^[\w-]{1,12}$/.test(t))) return false;
  const all = [...byTag(tags).values()];
  return all.length > 1 && all.length <= MOST && all.length < tags.length && all.every((at) => at.every((i) => sizes[i] === sizes[at[0]])) && new Set(sizes).size > 1;
}

/** Rows of several kinds in a file with separators, and the cell that tells
 * them apart. Rows of one length are taken for one kind. */
export function mixedRows(text: string, latin1: boolean): { rows: Rows; mark: Mark } | undefined {
  if (text.includes("\0")) return;
  for (const delimiter of [",", ";", "\t", "|"]) {
    const some: string[][] = [];
    for (const row of records(text, delimiter)) if (row.some((c) => c.trim()) && some.push(row) === TRIED) break;
    const shortest = Math.min(...some.map((r) => r.length), 10);
    for (let start = 0; start < shortest; start++)
      if (apart(some.map((r) => r[start].trim()), some.map((r) => r.length)))
        return { rows: { delimiter, latin1, rows: [...records(text, delimiter)].filter((r) => r.some((c) => c.trim())) }, mark: { start, width: 1 } };
  }
}

/** The first letters of each line, if they seem to tell several kinds apart. */
export function mixedLines({ lines }: Lines): Mark | undefined {
  const some = lines.filter((l) => l.trim()).slice(0, TRIED);
  // The spaces that fill up a value can have been left out at the end of lines.
  const sizes = [some.map((l) => l.length), some.map((l) => l.trimEnd().length)];
  const width = [1, 2, 3].find((w) => some.every((l) => /^[A-Za-z0-9]+$/.test(l.slice(0, w))) && sizes.some((all) => apart(some.map((l) => l.slice(0, w)), all)));
  return width ? { start: 0, width } : undefined;
}

/** The type of each cell in rows of one kind. Such a file has no empty text. */
function columnsOf(rows: string[][], names: string[]): Column[] {
  return names.map((name, c) => {
    const all = rows.map((r) => (r[c] ?? "").trim());
    const filled = all.filter(Boolean);
    return { name, type: (filled.length && FORMS.find(([, is]) => filled.every(is))?.[0]) || "string", empty: filled.length < all.length };
  });
}

/** The names of columns are longer than the marks below them, and are words. */
const isNames = (row: string[], place: number, others: string[], widest: number) =>
  row.length >= widest && row.every((c) => /^[A-Za-z]/.test(c.trim())) && others.every((t) => t.length < row[place].trim().length);

const WORD = /^[A-Za-z_]\w*$/;
const base = (type: string) => (type === "int" ? "float" : type);

export type Sorted = { kinds: Kind[]; /** Lines without a mark. */ unmarked: number; /** Why the file cannot be read like this. */ problem?: string; layout: Layout };

/** Sorts the lines of a file by their mark and reads each kind for itself. */
export function sort(file: { lines: Lines } | { rows: Rows }, mark: Mark, said: { [tag: string]: Said }): Sorted {
  const rows = "rows" in file ? file.rows : undefined;
  const lines = "lines" in file ? file.lines : undefined;
  const what = rows ? "row" : "line";
  const layout: Layout = rows ? { format: "csv", options: [], columns: [] } : { format: "fixed_width", options: lines!.crlf ? [["line_separator", "cr_lf"]] : [], columns: [] };
  const numbered = lines?.lines.flatMap((line, i) => (line.trim() ? [{ line, number: i + 1 }] : [])) ?? [];
  const end = mark.start + mark.width;
  let cut: number | undefined;
  const tags = rows
    ? rows.rows.map((r) => (r[mark.start] ?? "").trim())
    : numbered.map(({ line, number }) => {
        const all = cells(line);
        const inside = all.filter((c) => c.at >= mark.start && c.at < end);
        const last = all.at(-1);
        if (!last || last.at + last.size < end || all.some((c) => c.at < end && c.at + c.size > end)) cut ??= number;
        return inside.map((c) => c.c).join("").trim();
      });
  const total = tags.length;
  const groups = byTag(tags);
  const unmarked = groups.get("")?.length ?? 0;
  groups.delete("");
  const none = (problem: string): Sorted => ({ kinds: [], unmarked, problem, layout });
  if (cut !== undefined) return none(`Line ${count(cut)} ends inside this place. Clinker needs the mark in every line.`);
  if (!groups.size) return none(`No ${what} has anything there. Choose another place.`);
  if (groups.size > MOST) return none(`There are ${count(groups.size)} different values there, which are too many for kinds of ${what}. Choose another place.`);
  const odd = [...groups.keys()].find((t) => t.includes("${"));
  if (odd !== undefined) return none(inVariable(odd));

  // A kind that is there once can stand at the top or close the file.
  const once = (tag?: string) => !!tag && groups.get(tag)!.length === 1;
  let top = 0;
  while (top < total && once(tags[top])) top++;
  const known = [...groups.keys()];
  const usual = unlike(known.map((t) => (nameable(t) ? t : `kind_${t}`)));
  const widest = rows ? Math.max(...rows.rows.map((r) => r.length)) : 0;
  const kinds = [...groups].map(([tag, at], k): Kind => {
    const own = said[tag] ?? {};
    const id = own.id ?? usual[k];
    const roles: Role[] = ["records"];
    if (once(tag) && at[0] < top) roles.push("header");
    if (once(tag) && at[0] === total - 1 && total > 1) roles.push("trailer");
    const names = !!rows && at[0] === 0 && once(tag);
    if (names) roles.push("names");
    const guess: Role = names && isNames(rows!.rows[0], mark.start, known.filter((t) => t !== tag), widest) ? "names" : roles.includes("header") && at[0] < total - 1 ? "header" : "records";
    const role = own.role && roles.includes(own.role) ? own.role : guess;
    const kind: Kind = { tag, id, at, role, roles, columns: [], starts: [] };
    if (role === "names") return kind;
    const named = (start: number, i: number) => own.names?.[start] ?? `${id}_${i + 1}`.toLowerCase();
    if (rows) {
      const mine = at.map((i) => rows.rows[i]);
      kind.starts = Array.from({ length: Math.max(...mine.map((r) => r.length)) }, (_, c) => c);
      let i = 0;
      kind.columns = columnsOf(mine, kind.starts.map((c) => (c === mark.start ? "kind" : named(c, i++))));
      return kind;
    }
    const mine: Lines = { crlf: lines!.crlf, lines: at.map((i) => numbered[i].line), numbers: at.map((i) => numbered[i].number) };
    const long = Math.max(...mine.lines.map((l) => { const last = cells(l).at(-1)!; return last.at + last.size; }));
    // Nothing follows the mark, so the mark itself is its only field.
    const first = long > end ? end : mark.start;
    kind.starts = own.starts ?? [...new Set([first, ...suggestedStarts(mine).filter((s) => s > first)])];
    const read = fixedLayout(mine, kind.starts, kind.starts.map(named));
    if (typeof read === "string") kind.problem = read;
    else kind.columns = read.columns;
    return kind;
  });

  // The number of records is known once each other kind has its role.
  const last = kinds.find((k) => k.roles.includes("trailer"));
  if (last && (last.role === "trailer" || !said[last.tag]?.role)) {
    const body = kinds.filter((k) => k !== last && k.role === "records").reduce((n, k) => n + k.at.length, 0);
    const i = last.at[0];
    const holds = (c: number) => {
      const text = rows ? (rows.rows[i][c] ?? "") : cells(numbered[i].line).filter((x) => x.at >= last.starts[c] && x.at < (last.starts[c + 1] ?? Infinity)).map((x) => x.c).join("");
      return /^\d{1,15}$/.test(text.trim()) && Number(text) === body && !(rows && c === mark.start);
    };
    const c = body ? last.columns.findIndex((_, c) => holds(c)) : -1;
    if (c >= 0) {
      last.role = "trailer";
      last.count = last.columns[c].name;
      last.columns[c] = { ...last.columns[c], type: "int", empty: false };
    } else if (last.role === "trailer" && !last.problem) last.problem = `No value in this ${what} is ${count(body)}, the number of records. Clinker would refuse the file.`;
  }

  const ids = kinds.map((k) => k.id);
  const seen = new Map<string, Column>();
  for (const kind of kinds) {
    if (kind.role === "names" || kind.problem) continue;
    const own = kind.columns.map((c) => c.name);
    if (!WORD.test(kind.id)) kind.problem = "Use letters, numbers and _ in the name of a kind.";
    else if (ids.indexOf(kind.id) !== ids.lastIndexOf(kind.id)) kind.problem = `Two kinds are called ${kind.id}.`;
    else if (own.some((n) => !WORD.test(n))) kind.problem = "Use letters, numbers and _ in the names of fields.";
    else if (own.includes("record_type")) kind.problem = "Clinker keeps the name record_type for the kind of each record. Use another one.";
    else {
      const twice = own.find((n, i) => own.indexOf(n) < i);
      // One field of all records takes the values of both.
      const other = kind.columns.find((c) => seen.has(c.name) && base(seen.get(c.name)!.type) !== base(c.type));
      if (twice !== undefined) kind.problem = `Two fields are called ${twice}.`;
      else if (other) kind.problem = `${other.name} is ${other.type} here and ${seen.get(other.name)!.type} in another kind. Fields with one name need one type, so give one of them another name.`;
    }
    for (const c of kind.columns) if (!seen.has(c.name)) seen.set(c.name, c);
  }
  // Clinker reads headers only before everything else.
  const late = kinds.find((k) => k.role === "header" && tags.slice(0, k.at[0]).some((t) => kinds.some((o) => o.tag === t && o.role !== "header" && o.role !== "names")));
  if (late) late.problem ??= `A header can only follow other headers.`;
  const read = kinds.filter((k) => k.role !== "names");
  if (rows) layout.options.push(["has_header", String(read.length < kinds.length)], ...(rows.delimiter === "," ? [] : [["delimiter", rows.delimiter] as [string, string]]), ...(rows.latin1 ? [["encoding", "iso-8859-1"] as [string, string]] : []));
  layout.columns = [...seen.values()];
  layout.kinds = { by: rows ? { field: "kind" } : mark, all: read.map(({ tag, id, role, columns, count }) => ({ tag, id, columns, header: role === "header", count })) };
  const problem = read.some((k) => k.role === "records") ? undefined : `At least one kind of ${what} has to give records.`;
  return { kinds, unmarked, problem, layout };
}

export const linesSaid = (n: number, rows: boolean) => `${count(n)} ${rows ? (n === 1 ? "row" : "rows") : n === 1 ? "line" : "lines"}`;
