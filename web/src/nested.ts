// What is inside a value that holds lists and groups. A group only adds names, so
// `customs: { code }` is a field `customs.code`, as Clinker calls it. Only a list
// of things opens a level, whose things can each have a row.
import type { Cell, Row } from "./api";

/** A value inside a record, a list of them, or a group of them by name. */
export type Thing = Cell | Thing[] | Map<string, Thing>;
/** Where a list is, by its dotted names from the record down. */
export type Way = string[];
export type Level = { way: Way; count: number };
/** One thing in a list: which it is, and of how many. */
export type Place = { at: number; of: number; thing: Thing };
/** One thing of a level with those it is in. A trail that ends early has nothing further down. */
export type Leaf = { row: Row; trail: Place[] };

type Marked = string | boolean | null | Marked[] | { [name: string]: Marked };

/** A number would lose digits in the browser, so it is read as a text that says that it is one. */
function read(json: string): Thing {
  const marked = json.replace(/"[^"\\]*(?:\\.[^"\\]*)*"|-?\d[\d.eE+-]*/g, (m) => (m[0] === '"' ? `"s${m.slice(1)}` : `"n${m}"`));
  const plain = (v: Marked): Thing => {
    if (typeof v === "string") return v[0] === "n" ? { n: v.slice(1) } : v.slice(1);
    if (typeof v === "boolean") return { b: v };
    if (Array.isArray(v)) return v.map(plain);
    return v && new Map(Object.entries(v).map(([name, inside]) => [name.slice(1), plain(inside)]));
  };
  return plain(JSON.parse(marked) as Marked);
}

const isPlain = (t: Thing): t is Cell => !Array.isArray(t) && !(t instanceof Map);

function write(t: Thing): string {
  if (Array.isArray(t)) return `[${t.map(write).join(",")}]`;
  if (t instanceof Map) return `{${[...t].map(([name, v]) => `${JSON.stringify(name)}:${write(v)}`).join(",")}}`;
  if (t === null || typeof t === "string") return JSON.stringify(t);
  return "n" in t ? t.n : "b" in t ? String(t.b) : "j" in t ? t.j : "null";
}

type Opened = { fields: Map<string, Cell>; lists: Map<string, Thing[]> };
const seen = new WeakMap<object, Opened>();

/** The own values of a thing and the lists inside it. A plain thing is its own value, without a name. */
export function open(thing: Thing): Opened {
  const known = isPlain(thing) ? undefined : seen.get(thing);
  if (known) return known;
  const fields = new Map<string, Cell>();
  const lists = new Map<string, Thing[]>();
  const walk = (t: Thing, name: string) => {
    if (isPlain(t)) fields.set(name, t);
    else if (t instanceof Map && t.size) for (const [k, v] of t) walk(v, name ? `${name}.${k}` : k);
    // A list without a name of its own is told as one value, and so is one of plain values.
    else if (Array.isArray(t) && name && t.some((v) => !isPlain(v))) lists.set(name, t);
    else fields.set(name, { j: write(t) });
  };
  walk(thing, "");
  const opened = { fields, lists };
  if (!isPlain(thing)) seen.set(thing, opened);
  return opened;
}

/** A record with what is inside its fields. */
export const inside = (row: Row, fields: string[]): Thing =>
  new Map(fields.map((name, i) => {
    const cell = row.cells[i];
    return [name, cell && typeof cell === "object" && "j" in cell ? read(cell.j) : cell];
  }));

export const sameWay = (a: Way, b: Way) => a.length === b.length && a.every((name, i) => name === b[i]);

/** Every level in these records, each right after the one it is in. */
export function levels(records: Thing[]): Level[] {
  type Node = { count: number; below: Map<string, Node> };
  const root: Node = { count: 0, below: new Map() };
  const go = (thing: Thing, node: Node) => {
    for (const [name, list] of open(thing).lists) {
      const next = node.below.get(name) ?? { count: 0, below: new Map() };
      node.below.set(name, next);
      next.count += list.length;
      for (const t of list) go(t, next);
    }
  };
  for (const r of records) go(r, root);
  const all = (node: Node, way: Way): Level[] => [...node.below].flatMap(([name, n]) => [{ way: [...way, name], count: n.count }, ...all(n, [...way, name])]);
  return all(root, []);
}

/** One row for each thing at a level. What has nothing there keeps one row. */
export function unfold(rows: Row[], records: Thing[], way: Way): Leaf[] {
  const leaves: Leaf[] = [];
  rows.forEach((row, i) => {
    const go = (thing: Thing, trail: Place[]) => {
      const list = trail.length < way.length ? (open(thing).lists.get(way[trail.length]) ?? []) : [];
      if (!list.length) leaves.push({ row, trail });
      list.forEach((t, at) => go(t, [...trail, { at, of: list.length, thing: t }]));
    };
    go(records[i], []);
  });
  return leaves;
}

/** The names of the values and of the lists that things have, in the order they are met. */
export function namesIn(things: Thing[]) {
  const lists = new Set(things.flatMap((t) => [...open(t).lists.keys()]));
  // A list with nothing in it looks like a value.
  return { fields: [...new Set(things.flatMap((t) => [...open(t).fields.keys()]))].filter((name) => !lists.has(name)), lists: [...lists] };
}

const text = (c: Cell | undefined) => (typeof c === "string" && c.trim() ? c : undefined);

/** The value that tells the things of a level apart, such as a name or a code. */
export function telling(records: Thing[], way: Way): string | undefined {
  const lists = way.reduce((above, name) => above.flat().flatMap((t) => [open(t).lists.get(name) ?? []]), [records]);
  const things = lists.flat();
  const names = namesIn(things).fields;
  const texts = names.filter((name) => things.some((t) => text(open(t).fields.get(name))));
  // Two things can well have the same name, so most lists are enough. Their place tells those apart.
  const several = lists.filter((l) => l.length > 1);
  const apart = (name: string) => {
    const good = several.filter((list) => {
      const values = list.map((t) => text(open(t).fields.get(name)));
      return !values.includes(undefined) && new Set(values).size === values.length;
    });
    return good.length * 2 >= several.length;
  };
  return texts.find(apart) ?? texts[0] ?? names[0];
}

/** How many of the things around them two rows share, the record first. */
export function together(a: Leaf, b: Leaf) {
  if (a.row !== b.row) return 0;
  let n = 0;
  while (n < a.trail.length && n < b.trail.length && a.trail[n].at === b.trail[n].at) n++;
  return n + 1;
}
