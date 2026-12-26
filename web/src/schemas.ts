// Lists of fields and steps that pipelines share. Each is a file of its own,
// which a step names in place of its fields, or runs.
import { useEffect, useMemo, useState } from "react";
import { Failed } from "./api";
import type { Host, Opened } from "./host";
import type { Edit } from "./edits";
import { read } from "./pipeline";
import type { Stage } from "./pipeline";
import { at, contentEnd, insertPair, pair, parse, removePair, repeated, scalar, setKey, setScalar, string } from "./yaml";
import type { Mapping, Scalar, Sequence, Yaml } from "./yaml";

/** The text of each file, by the name that a step uses for its fields, or by the
 * path of shared steps from the folder of the pipeline. */
export type Schemas = { [named: string]: string };
/** What the workspace keeps, and how to add to it. */
export type Shared = {
  files: string[];
  /** Files that a new list may be saved to. */
  places: string[];
  open: (path: string) => void;
  create: (path: string, text: string) => Promise<void>;
};

export const isSchema = (path: string) => /\.schema\.ya?ml$/i.test(path);

/** The file that a step takes its fields from, as the step names it. */
export const schemaFile = (stage?: Stage) => (stage?.kind === "source" || stage?.kind === "sink" ? string(stage.config, "schema") : undefined);

/** The file of shared steps that a step runs, by its path from the folder of the
 * pipeline. `by` is the file that the step itself is in, if it is a shared one. */
export function sharedFile(stage?: Stage, by = "") {
  const use = stage?.kind === "composition" ? string(stage.node, "use") : undefined;
  return use?.startsWith("./") ? located(by.split("/").slice(0, -1).join("/") || undefined, use) : undefined;
}

/** One kind of record in a file that holds several. */
export type RecordKind = { id: string; tag?: Scalar; node: Mapping; columns?: Sequence };

/** The kinds of record that a list of fields tells apart, if it does. */
export const recordKinds = (schema: Yaml | null | undefined): RecordKind[] | undefined => {
  const records = at(schema, "records");
  if (records?.kind !== "seq") return;
  return records.items.flatMap(({ value: node }) => {
    const id = string(node, "id");
    const [tag, columns] = [at(node, "tag"), at(node, "columns")];
    return node?.kind === "map" && id !== undefined ? [{ id, node, tag: tag?.kind === "scalar" ? tag : undefined, columns: columns?.kind === "seq" ? columns : undefined }] : [];
  });
};

/** Each field in a list of them, with a type if it is written plainly. A file
 * with several kinds of record gives all of their fields, after the one that
 * Clinker adds to tell them apart. */
export const fieldList = (schema: Yaml | null | undefined): { name: string; type?: string }[] =>
  schema?.kind !== "seq"
    ? recordKinds(schema)?.reduce<{ name: string; type?: string }[]>((all, { columns }) => [...all, ...fieldList(columns).filter((f) => !all.some((a) => a.name === f.name))], [{ name: "record_type", type: "string" }]) ?? []
    : schema.items.flatMap((i) => {
        const name = string(i.value, "name");
        const type = string(i.value, "type") ?? string(i.value, "type", "nullable");
        return name ? [{ name, type }] : [];
      });

export const fieldsIn = (text?: string) => fieldList(text === undefined ? undefined : parse(text));

/** The path of a file in the workspace, or undefined for one outside it. */
export function located(folder: string | undefined, named: string) {
  if (/^\/|[\\:]/.test(named)) return;
  const parts = named.split("/").filter((p) => p && p !== ".");
  if (!parts.length || parts.includes("..")) return;
  return [...(folder ? [folder] : []), ...parts].join("/");
}

/** How a pipeline names a file of the workspace. */
export const naming = (folder: string | undefined, path: string) =>
  !folder ? path : path.startsWith(`${folder}/`) ? path.slice(folder.length + 1) : undefined;

const lineStart = (text: string, from: number) => text.lastIndexOf("\n", from - 1) + 1;

/** The names after `&` or `*` in a text, and where each stands. */
const marks = (text: string, sign: "&" | "*") =>
  [...text.matchAll(/(?<=^|[\s,[{:])([&*])([^\s,[\]{}]+)/g)].flatMap((m) => (m[1] === sign ? [{ name: m[2], at: m.index }] : []));

/** Whether a part of a file repeats a value that is defined outside it. */
function borrows(part: string) {
  const own = marks(part, "&");
  return marks(part, "*").some(({ name, at }) => !own.some((o) => o.name === name && o.at < at));
}

/** Where a list starts, with the lines of comments right above it. */
function above(text: string, list: Sequence) {
  let start = lineStart(text, list.from);
  if (text.slice(start, list.from).trim()) return list.from;
  while (start) {
    const line = lineStart(text, start - 1);
    if (!text.slice(line, start).trimStart().startsWith("#")) break;
    start = line;
  }
  return start;
}

/** The fields of a step as the text of a file. Comments among them stay. */
export function takeOut(text: string, schema: Sequence) {
  const end = contentEnd(text, schema);
  const start = above(text, schema);
  if (borrows(text.slice(start, end))) return;
  // A list that starts after its key on one line has no lines of its own.
  if (start === schema.from && start !== lineStart(text, start)) return schema.flow ? `${text.slice(start, end)}\n` : undefined;
  const depth = schema.from - lineStart(text, schema.from);
  const lines = text.slice(start, end).split("\n");
  return `${lines.map((l) => (l.slice(0, depth).trim() ? l.trimStart() : l.slice(depth))).join("\n")}\n`;
}

/** What stands between `schema:` and its value: nothing or comments. Undefined
 * for anything else, such as a name that the value can be repeated by. */
function notes(text: string, colon: number, to: number) {
  const all = text.slice(colon + 1, to).trim();
  return all.split("\n").every((l) => !l.trim() || l.trim().startsWith("#")) ? all && ` ${all}` : undefined;
}

/** Name a file in place of the fields that a step lists itself. Not where
 * another part of the pipeline repeats something from them. */
export function nameFile(text: string, config: Mapping, named: string): Edit {
  const schema = pair(config, "schema");
  if (schema?.value?.kind !== "seq" || repeated(text, schema.value)) return;
  const colon = text.indexOf(":", schema.from);
  const kept = notes(text, colon, above(text, schema.value));
  if (kept === undefined) return;
  return `${text.slice(0, colon + 1)} ${scalar(named, true)}${kept}${text.slice(contentEnd(text, schema.value))}`;
}

/** List the fields of a file in the step itself, so that it can differ. Not
 * where the pipeline would then repeat a value of theirs instead of its own. */
export function putIn(text: string, config: Mapping, fields: string): Edit {
  const schema = pair(config, "schema");
  if (schema?.value?.kind !== "scalar" || schema.value.style === "literal" || config.flow || parse(fields)?.kind !== "seq") return;
  const used = new Set(marks(text, "*").map((m) => m.name));
  if (marks(fields, "&").some((m) => used.has(m.name))) return;
  const eol = text.includes("\r\n") ? "\r\n" : "\n";
  const pad = " ".repeat(schema.from - lineStart(text, schema.from) + 2);
  const lines = fields.trimEnd().split(/\r?\n/).filter((l) => l !== "---");
  const colon = text.indexOf(":", schema.from);
  const before = notes(text, colon, schema.value.from);
  const end = contentEnd(text, schema.value);
  const after = notes(text, schema.value.to - 1, end);
  if (before === undefined || after === undefined) return;
  // Two comments cannot share a line.
  const kept = before && after ? `${before}${eol}${pad}${after.trim()}` : before + after;
  return text.slice(0, colon + 1) + kept + eol + lines.map((l) => (l ? pad + l : l)).join(eol) + text.slice(end);
}

/** More files than this are not tested together. */
const MOST_SHARED = 8;

/** The files that a pipeline names, and those that its shared steps run in turn,
 * as far as those are known. */
function namedIn(text: string, known: { [named: string]: string | null }) {
  const stages = read(text)?.stages ?? [];
  const runs = new Set(stages.flatMap((s) => sharedFile(s) ?? []));
  for (const file of runs) {
    if (runs.size > MOST_SHARED) break;
    for (const s of read(known[file] ?? "")?.stages ?? []) {
      const next = sharedFile(s, file);
      if (next) runs.add(next);
    }
  }
  return [...stages.flatMap((s) => schemaFile(s) ?? []), ...runs];
}

/** Read the files that these versions of a pipeline name. Undefined until all
 * have been asked for. One that cannot be read is left out. */
export function useSchemas(host: Host, opened: Opened, versions: string[]) {
  const [known, setKnown] = useState<{ [named: string]: string | null }>({});
  const key = useMemo(() => [...new Set(versions.flatMap((v) => namedIn(v, known)))].sort().join("\n"), [versions, known]);
  const names = useMemo(() => (key ? key.split("\n") : []), [key]);
  useEffect(() => {
    if (!names.length) return;
    let over = false;
    let wait = 0;
    const load = async (which: string[]) => {
      let busy = false;
      const found = await Promise.all(
        which.map(async (named) => {
          const path = located(opened.workspace_folder, named);
          try {
            const open = path && (isSchema(path) ? host.schema : path.endsWith(".comp.yaml") ? host.steps : undefined);
            return [named, open ? await open(opened, path!) : null] as const;
          } catch (e) {
            busy ||= e instanceof Failed && e.status === 503;
            return [named, null] as const;
          }
        }),
      );
      if (over) return;
      // Every slot of the server can be in use. Wait for one.
      if (busy) wait = window.setTimeout(() => void load(which), 1000);
      else setKnown((old) => (found.every(([n, t]) => old[n] === t) ? old : { ...old, ...Object.fromEntries(found) }));
    };
    const missing = names.filter((n) => known[n] === undefined);
    if (missing.length) wait = window.setTimeout(() => void load(missing), 200);
    // The file can have changed while this page was not looked at.
    const back = () => void load(names);
    window.addEventListener("focus", back);
    return () => {
      over = true;
      clearTimeout(wait);
      window.removeEventListener("focus", back);
    };
  }, [host, opened, names, known]);
  return useMemo(() => {
    if (names.some((n) => known[n] === undefined)) return;
    return Object.fromEntries(names.flatMap((n) => (known[n] === null ? [] : [[n, known[n]!]]))) as Schemas;
  }, [names, known]);
}

/** Say whether a field can be empty, keeping how its type is written. */
export function setEmpty(text: string, item: Yaml | null | undefined, allowed: boolean): Edit {
  const whole = at(item, "type");
  const inner = at(whole, "nullable");
  if (allowed && whole?.kind === "scalar") return `${text.slice(0, whole.from)}{ nullable: ${text.slice(whole.from, whole.to)} }${text.slice(whole.to)}`;
  if (!allowed && whole?.kind === "map" && whole.pairs.length === 1 && inner?.kind === "scalar")
    return `${text.slice(0, text.indexOf(":", pair(item, "type")!.from) + 1)} ${text.slice(inner.from, inner.to)}${text.slice(whole.flow ? whole.to : inner.to)}`;
}

/** How the fields of a list are found in a record: by a name, by their place in
 * a line, or by their order. `any` is a list that does not say. */
export type Finds = "name" | "place" | "order" | "any";

/** How a file is read decides how its fields are found. */
export function findsBy(config: Mapping | undefined, format: string | undefined, schema: Yaml | null | undefined): Finds {
  if (format === "fixed_width") return "place";
  if (format === "json" || format === "xml") return "name";
  if (format !== "csv") return "any";
  return recordKinds(schema) || string(config, "options", "has_header") === "false" ? "order" : "name";
}

const whole = (node: Yaml | null | undefined, key: string) => {
  const value = string(node, key);
  return value !== undefined && /^\d+$/.test(value) ? Number(value) : undefined;
};

/** The first byte of each field in a line and how many it takes up. One that
 * names no start follows the field before it. */
export function placesOf(list: Sequence) {
  let next: number | undefined = 0;
  return list.items.map(({ value }) => {
    const start = pair(value, "start") ? whole(value, "start") : next;
    const end = whole(value, "end");
    const width = whole(value, "width") ?? (start !== undefined && end !== undefined && end > start ? end - start : undefined);
    next = start !== undefined && width !== undefined ? start + width : undefined;
    return { start, width };
  });
}

/** Move a field to another place in the line, or make it longer or shorter. */
export function setPlace(text: string, item: Mapping, place: { start: number; width: number }): Edit {
  const wanted: [string, number][] = [["start", place.start], pair(item, "end") ? ["end", place.start + place.width] : ["width", place.width]];
  // From the end, so that the places of the others stay right.
  const changes = wanted.filter(([key, to]) => whole(item, key) !== to).sort(([a], [b]) => (pair(item, b)?.from ?? Infinity) - (pair(item, a)?.from ?? Infinity));
  return changes.reduce<Edit>((now, [key, to]) => (now === undefined ? undefined : setKey(now, item, key, String(to))), text);
}

/** Give a field another name or read it from another one in the file. Klinx
 * writes the name in the file only where it differs. */
export function setNames(text: string, item: Mapping, name: string, inFile: string): Edit {
  const now = at(item, "name");
  const file = pair(item, "source_name");
  if (now?.kind !== "scalar") return;
  const named = (t: string) => (name === now.value ? t : setScalar(t, now, name, true));
  const filed = (t: string): Edit => {
    const said = file?.value;
    if (file && said?.kind !== "scalar") return;
    if (inFile === name) return file ? removePair(t, item, "source_name") : t;
    return said?.kind === "scalar" ? setScalar(t, said, inFile, true) : insertPair(t, item, `source_name: ${scalar(inFile, true)}`);
  };
  if (file && file.from < now.from) return filed(named(text));
  const first = filed(text);
  return first === undefined ? undefined : named(first);
}

/** Set one of the settings of a file, or leave it to Clinker again. */
export function setOption(text: string, config: Mapping, key: string, value: string | undefined): Edit {
  const options = pair(config, "options");
  const map = options?.value;
  if (value === undefined) {
    if (map?.kind !== "map" || !pair(map, key)) return text;
    return map.pairs.length > 1 ? removePair(text, map, key) : removePair(text, config, "options");
  }
  const asText = !/^(has_header|pretty|max_elements|max_fields)$/.test(key);
  if (map?.kind === "map") return setKey(text, map, key, value, asText);
  if (options) return;
  const entry = `${key}: ${scalar(value, asText)}`;
  return insertPair(text, config, config.flow ? `options: { ${entry} }` : `options:\n  ${entry}`);
}
