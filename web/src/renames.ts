// A field that gets another name in a list that pipelines share, and the same
// change to the pipelines that use the list. The server compiles the result
// and compares it, so this only has to find the places, and say so if one is
// not certain.
import { located, schemaFile } from "./schemas";
import { TEXT, read } from "./pipeline";
import type { Pipeline, Stage } from "./pipeline";
import { at, insertPair, pair, parse, scalar, setScalar, string } from "./yaml";
import type { Mapping, Scalar, Yaml } from "./yaml";

/** `files` holds what the files call the column before and after, where that is
 * not the name of the field. */
export type Rename = { from: string; to: string; files?: { from: string; to: string } };
/** `stuck` names the steps where it cannot be done without a person. */
export type Renamed = { text: string; stuck?: undefined } | { text?: undefined; stuck: string[] };

const named = (list: Yaml | null | undefined) =>
  list?.kind !== "seq" ? [] : list.items.flatMap((i) => (i.value?.kind === "map" && string(i.value, "name") ? [{ name: string(i.value, "name")!, node: i.value }] : []));

/** Fields that have another name in the draft of a list. A field is the same
 * one if it stands between the same neighbours. */
export function renames(before: string, after: string): Rename[] {
  const [old, next] = [named(parse(before)), named(parse(after))];
  const [was, now] = [old.map((f) => f.name), next.map((f) => f.name)];
  const found: Rename[] = [];
  let i = 0;
  let j = 0;
  while (i < was.length || j < now.length) {
    const gone: string[] = [];
    const came: string[] = [];
    while (i < was.length && !now.includes(was[i])) gone.push(was[i++]);
    while (j < now.length && !was.includes(now[j])) came.push(now[j++]);
    if (gone.length <= came.length) found.push(...gone.map((from, n) => ({ from, to: came[n] })));
    if (!gone.length && !came.length) {
      // The two have other fields here, or the order is another one.
      i++;
      j++;
    }
  }
  const column = (all: typeof old, name: string) => string(all.find((f) => f.name === name)?.node, "source_name");
  return found.map((r) => {
    const [from, to] = [column(old, r.from), column(next, r.to)];
    return from === undefined && to === undefined ? r : { ...r, files: { from: from ?? r.from, to: to ?? r.to } };
  });
}

/** What a list says its column is called in the files, if not by its name. */
export const columnOf = (text: string, name: string) => string(named(parse(text)).find((f) => f.name === name)?.node, "source_name");

/** Say what the column of a field is called in the files, if nothing does yet. */
export function setColumn(text: string, name: string, column: string): string | undefined {
  const node = named(parse(text)).find((f) => f.name === name)?.node;
  return node && !pair(node, "source_name") ? insertPair(text, node, `source_name: ${scalar(column, true)}`) : undefined;
}

/** Keep the old name in the list, and note the new one as that of the column. */
export function onlyColumn(text: string, { from, to }: Rename): string | undefined {
  const name = at(named(parse(text)).find((f) => f.name === to)?.node, "name");
  if (name?.kind !== "scalar") return;
  return setColumn(setScalar(text, name, from, true), from, to);
}

// Settings that hold an expression, or a group of them by name.
export const CXL = new Set(["cxl", "where", "when", "condition", "drop_group_when", "on"]);
export const GROUPS = new Set(["conditions", "header", "footer"]);
/** Groups of them by the field that each one sets. */
export const BY_FIELD = new Set(["set", "overrides"]);
/** Settings that hold the names of fields. */
export const FIELDS = new Set(["group_by", "partition_by", "order_by", "group_key", "sort_by", "sort_order", "correlation_key", "field", "fields", "column"]);
/** Settings of an input that take a value apart. They name columns as the files
 * do, not as the list does. */
export const APART = new Set(["split_to_rows", "split_values"]);
/** Settings that never do, whatever they say. */
const OTHER = new Set(["name", "type", "path", "paths", "glob", "regex", "url", "schema", "description", "default", "removed_to", "drive", "source", "message", "strategy", "order", "null_order", "encoding", "delimiter", "format", "match", "on_miss", "copy_from"]);

const word = (name: string) => /^[A-Za-z_]\w*$/.test(name);

/** `copy` says that the field is only written on there, under its own name or
 * another one. */
type Place = { from: number; to: number; by: string; copy?: boolean };
type Found = { places: Place[]; unsure: boolean };

/** The places in an expression that name a field. `targets` says whether a
 * field that the expression sets by that name is the same field. */
function inCxl(cxl: string, { from, to }: Rename, roles: { all: string[]; same: string[] }, targets: boolean): Found {
  const found: Found = { places: [], unsure: !word(from) && cxl.includes(from) };
  const parts = new RegExp(String.raw`(${TEXT})|#\d[^#\n]*#|#[^\n]*|[A-Za-z_$][\w$]*`, "g");
  for (const m of cxl.matchAll(parts)) {
    const at = m.index;
    if (m[1]) {
      // Some functions take the name of a field as text.
      if (m[1].slice(1, -1) === from) found.unsure = true;
      continue;
    }
    if (m[0] !== from && m[0] !== to) continue;
    const before = cxl.slice(0, at);
    const after = cxl.slice(at + m[0].length);
    // A function, or a key of a value in braces.
    if (/^\s*(\(|:(?!:))/.test(after)) continue;
    const dotted = /(?<!\.)\.\s*$/.test(before);
    const role = dotted ? /([\w$]+(?:\s*\.\s*[\w$]+)*)?\s*\.\s*$/.exec(before.slice(-300))?.[1] : undefined;
    // A value that the run, the file or a variable holds is another one.
    if (role?.startsWith("$") && !/^\$source\s*\./.test(role)) continue;
    if (dotted && !roles.same.includes(role ?? "")) {
      // The engine drops a word that is no input, and reads the field.
      if (!roles.all.includes(role ?? "")) found.unsure = true;
      continue;
    }
    // An input by that name.
    if (!dotted && roles.all.includes(m[0]) && after.startsWith(".")) continue;
    const target = !dotted && /(^|[\s;{])emit\s+$/.test(before) && /^\s*=(?!=)/.test(after);
    if (target && !targets) continue;
    if (m[0] === to) found.unsure = true;
    else {
      const set = /(?:^|[\s;{])emit\s+([\w$]+)\s*=\s*(?:[\w$]+\s*\.\s*)?$/.exec(before.slice(-300))?.[1];
      const copy = set === from && /^\s*(?:$|[\n;}#]|emit\b)/.test(after);
      found.places.push({ from: at, to: at + from.length, by: to, copy });
    }
  }
  return found;
}

const swap = (text: string, places: Place[]) => [...places].sort((a, b) => b.from - a.from).reduce((t, p) => t.slice(0, p.from) + p.by + t.slice(p.to), text);

/** Whether the records that a step hands on still have the field. */
function carries(stage: Stage, field: string) {
  if (stage.kind === "aggregate") {
    const by = at(stage.config, "group_by");
    return by?.kind === "seq" && by.items.some((i) => i.value?.kind === "scalar" && i.value.value === field);
  }
  return stage.kind !== "combine";
}

type Reach = { stage: Stage; roles: { all: string[]; same: string[] }; carries: boolean };

/** The steps that the field gets to, from the inputs that name the list. */
function reached(pipeline: Pipeline, starts: (stage: Stage) => boolean, field: string): Reach[] {
  const has = new Set<string>();
  return pipeline.stages.flatMap((stage) => {
    const inputs = stage.inputs.filter((i) => has.has(i.stage));
    if (stage.kind === "source" ? !starts(stage) : !inputs.length) return [];
    const on = carries(stage, field);
    if (on) has.add(stage.name);
    const role = (i: (typeof inputs)[number]) => i.role ?? i.stage;
    return [{ stage, carries: on, roles: { all: stage.inputs.map(role), same: inputs.map(role) } }];
  });
}

/** Everything in a step that names the field, and whether some of it could
 * mean something else. */
function places(text: string, { stage, roles, carries }: Reach, rename: Rename): Found {
  const found: Found = { places: [], unsure: stage.locked || stage.hidden || stage.kind === "composition" };
  const add = (one: Found, offset: number) => {
    found.places.push(...one.places.map((p) => ({ ...p, from: p.from + offset, to: p.to + offset })));
    found.unsure ||= one.unsure;
  };
  const expression = (node: Scalar) => {
    if (node.style !== "quoted") return add(inCxl(text.slice(node.from, node.to), rename, roles, carries), node.from);
    const inner = inCxl(node.value, rename, roles, carries);
    found.unsure ||= inner.unsure;
    if (!inner.places.length) return;
    const next = setScalar(text, node, swap(node.value, inner.places));
    found.places.push({ from: node.from, to: node.to, by: next.slice(node.from, next.length - (text.length - node.to)), copy: inner.places.every((p) => p.copy) });
  };
  const field = (node: Scalar, { from, to }: { from: string; to: string } = rename) => {
    if (node.value === to) found.unsure = true;
    if (node.value !== from) return;
    const next = setScalar(text, node, to, true);
    found.places.push({ from: node.from, to: node.to, by: next.slice(node.from, next.length - (text.length - node.to)) });
  };
  const key = (from: number, name: string) => {
    if (name === rename.to) found.unsure = true;
    if (name !== rename.from) return;
    if (text.startsWith(name, from)) found.places.push({ from, to: from + name.length, by: rename.to });
    else found.unsure = true;
  };
  // The columns that an output writes, or leaves out.
  const written = (node: Yaml | null | undefined) => {
    const had = found.places.length;
    walk(node, "field");
    found.places.slice(had).forEach((p) => (p.copy = true));
  };
  type Sort = "cxl" | "field" | "unknown";
  const walk = (node: Yaml | null | undefined, sort: Sort) => {
    if (!node) return;
    if (node.kind === "scalar") {
      if (sort === "cxl") expression(node);
      else if (sort === "field") field(node);
      else if (node.value === rename.from) found.unsure = true;
    } else if (node.kind === "seq") node.items.forEach((i) => walk(i.value, sort));
    else if (node.kind === "map") node.pairs.forEach((p) => settings(p, sort));
    else if (text.slice(node.from, node.to).includes(rename.from)) found.unsure = true;
  };
  const settings = (p: Mapping["pairs"][number], sort: Sort) => {
    if (sort === "cxl") return walk(p.value, "cxl");
    if (stage.kind === "source" && APART.has(p.key)) {
      const names = rename.files ?? rename;
      if (names.from === names.to) return;
      if (p.value?.kind !== "seq") return walk(p.value, "unknown");
      for (const { value } of p.value.items)
        for (const one of value?.kind === "map" ? [at(value, "field"), at(value, "position_column")] : [value]) if (one?.kind === "scalar") field(one, names);
      return;
    }
    if (p.key === "mapping" && stage.kind === "sink") {
      // On the left is the column that is written. It keeps its name.
      if (p.value?.kind !== "seq") return walk(p.value, "unknown");
      for (const { value } of p.value.items) for (const one of value?.kind === "map" ? value.pairs.map((q) => q.value) : [value]) written(one);
      return;
    }
    if (BY_FIELD.has(p.key) && p.value?.kind === "map") {
      for (const q of p.value.pairs) {
        key(q.from, q.key);
        walk(q.value, "cxl");
      }
      return;
    }
    // The order in which files are read.
    if (p.key === "files" && stage.kind === "source") return;
    // When and how to tell something are fixed words.
    if (p.key === "log" && stage.kind === "transform" && p.value?.kind === "seq") {
      for (const { value } of p.value.items)
        if (value?.kind === "map") value.pairs.filter((q) => q.key !== "when" && q.key !== "level").forEach((q) => settings(q, sort));
        else walk(value, "unknown");
      return;
    }
    if (p.key === "exclude") return stage.kind === "sink" ? written(p.value) : walk(p.value, "unknown");
    if (OTHER.has(p.key)) return p.value?.kind === "scalar" || p.key === "schema" || p.key === "paths" ? undefined : walk(p.value, "unknown");
    walk(p.value, CXL.has(p.key) || GROUPS.has(p.key) ? "cxl" : FIELDS.has(p.key) ? "field" : "unknown");
  };
  stage.config?.pairs.forEach((p) => settings(p, "unknown"));
  return found;
}

/** Whether a step names a field that it reads from another: anywhere, or with
 * `use` for more than writing it on. */
export function namesField(text: string, stage: Stage, source: string, field: string, use = false): boolean {
  const role = (i: Stage["inputs"][number]) => i.role ?? i.stage;
  const roles = { all: stage.inputs.map(role), same: stage.inputs.filter((i) => i.stage === source).map(role) };
  return places(text, { stage, roles, carries: false }, { from: field, to: "" }).places.some((p) => !use || !p.copy);
}

const from = (folder: string | undefined, path: string) => (stage: Stage) => {
  const file = stage.kind === "source" ? schemaFile(stage) : undefined;
  return !!file && located(folder, file) === path;
};

/** The steps that name a field of the list in a file, and those where a word
 * may be that field or something else. */
export function usedBy(text: string, folder: string | undefined, path: string, field: string): { sure: string[]; unsure: string[] } {
  const used = { sure: [] as string[], unsure: [] as string[] };
  const pipeline = read(text);
  if (!pipeline) return used;
  // No field can have this name, so nothing is mistaken for the new one.
  const rename = { from: field, to: "" };
  for (const r of reached(pipeline, from(folder, path), field)) {
    const found = places(text, r, rename);
    if (found.places.length) used.sure.push(r.stage.name);
    else if (found.unsure) used.unsure.push(r.stage.name);
  }
  return used;
}

/** Give fields of the list in a file another name wherever a pipeline uses
 * them. Every other byte stays. */
export function follow(text: string, folder: string | undefined, path: string, all: Rename[]): Renamed {
  let now = text;
  for (const rename of all) {
    const pipeline = read(now);
    if (!pipeline || !word(rename.to)) return { stuck: [] };
    const found = reached(pipeline, from(folder, path), rename.from).map((r) => ({ name: r.stage.name, ...places(now, r, rename) }));
    const stuck = found.filter((f) => f.unsure).map((f) => f.name);
    if (stuck.length) return { stuck };
    now = swap(now, found.flatMap((f) => f.places));
  }
  return { text: now };
}

/** Outputs that write a renamed field under its new name. */
export function columns(text: string, folder: string | undefined, path: string, { from: field }: Rename): string[] {
  const pipeline = read(text);
  if (!pipeline) return [];
  return reached(pipeline, from(folder, path), field).flatMap(({ stage }) => {
    if (stage.kind !== "sink") return [];
    const left = at(stage.config, "exclude");
    if (left?.kind === "seq" && left.items.some((i) => i.value?.kind === "scalar" && i.value.value === field)) return [];
    const mapping = at(stage.config, "mapping");
    const items = mapping?.kind === "seq" ? mapping.items.map((i) => i.value) : [];
    if (items.some((i) => i?.kind === "scalar" && i.value === field)) return [stage.name];
    const placed = items.some((i) => i?.kind === "map" && i.pairs.some((p) => p.value?.kind === "scalar" && p.value.value === field));
    return placed || string(stage.config, "include_unmapped") === "false" ? [] : [stage.name];
  });
}
