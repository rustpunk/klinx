// The whole way of one field through a pipeline: what it was made from, what
// is made from it, and which steps it only decides something at.
import type { Compiled, FieldEdge } from "./api";
import { statements } from "./pipeline";
import type { Pipeline, Stage } from "./pipeline";
import { list } from "./words";
import { at, string, strings } from "./yaml";

/** What a step does with a field that it only hands on. */
export const AS_IS = "goes on as it is";

export type Pin = { stage: string; field: string };
export type View = NonNullable<Compiled["outcome"]["view"]>;
/** `from.field` at one stage is used at another. */
export type Link = { from: string; field: string; to: string; into: string; kind: string; /** Only for some of the records. */ partly?: boolean };
export type Path = {
  /** The value is copied or worked out along these. */
  values: Link[];
  /** The field decides something at a stage, without being part of a value. */
  decisions: Omit<Link, "into">[];
  /** Fields on the way of the value, by stage. */
  fields: Map<string, string[]>;
  /** Fields that only decide something for it later, by stage. */
  deciders: Map<string, string[]>;
  /** Fields that reach an output which does not write them, by its name. */
  unwritten: Map<string, string[]>;
  /** Some links of the pipeline are not known, so the way can be longer. */
  unsure: boolean;
};

const DECIDES = new Set(["filter", "join_key", "conditional", "group_by", "time_window"]);

/** Whether a step hands a field on under its own name. It can use it as well. */
const carries = (e: FieldEdge) => e.kind === "passthrough" || (e.kind === "access" && e.to_field === e.from_field);

/** Whether a step names a field that it passes on, such as to sort by it. The
 * lineage does not tell every such use. */
export type Named = (step: string, from: string, field: string) => boolean;

/** The later steps that use a field of a stage for more than passing it on.
 * `next` leaves out the steps that read another branch of the stage. None while
 * the stage is not known. */
export function usedLater(view: View | undefined, stage: string, field: string, next?: string[], named?: Named): string[] | undefined {
  const start = view?.stages.findIndex((s) => s.id === stage) ?? -1;
  if (!view || start < 0) return;
  const users = new Set<string>();
  const met = new Set([`${start} ${field}`]);
  for (const at of met)
    for (const e of view.field_edges) {
      if (`${e.from_node} ${e.from_field}` !== at) continue;
      if (next && e.from_node === start && !next.includes(view.stages[e.to_node].id)) continue;
      const to = view.stages[e.to_node].id;
      if (e.kind !== "passthrough" || named?.(to, view.stages[e.from_node].id, e.from_field)) users.add(to);
      if (carries(e)) met.add(`${e.to_node} ${e.to_field}`);
    }
  return view.stages.flatMap((s) => (users.has(s.id) ? [s.id] : []));
}

export function trace(view: View | undefined, pin: Pin, pipeline?: Pipeline): Path | undefined {
  const start = view?.stages.findIndex((s) => s.id === pin.stage) ?? -1;
  if (!view || !view.stages[start]?.fields?.some((f) => f.name === pin.field)) return;
  const key = (stage: number, field: string) => `${stage} ${field}`;
  const into = new Map<string, FieldEdge[]>();
  const from = new Map<string, FieldEdge[]>();
  const put = (all: Map<string, FieldEdge[]>, k: string, e: FieldEdge) => void (all.get(k)?.push(e) ?? all.set(k, [e]));
  for (const e of view.field_edges) {
    put(into, key(e.to_node, e.to_field), e);
    put(from, key(e.from_node, e.from_field), e);
  }

  // A field that makes the groups is also written with them, under its own name.
  const decides = (e: FieldEdge) => DECIDES.has(e.kind) && !(e.kind === "group_by" && e.from_field === e.to_field && view.stages[e.to_node].kind === "aggregate");

  const taken = new Set<FieldEdge>();
  // Only back from the field and only on from it. A field that is made beside
  // it, or used with it later, is not on its way.
  const walk = (edges: Map<string, FieldEdge[]>, end: (e: FieldEdge) => string) => {
    const met = new Set([key(start, pin.field)]);
    for (const at of met)
      for (const e of edges.get(at) ?? [])
        if (!decides(e)) {
          taken.add(e);
          met.add(end(e));
        }
    return met;
  };
  const before = walk(into, (e) => key(e.from_node, e.from_field));
  const after = walk(from, (e) => key(e.to_node, e.to_field));

  const name = (i: number) => view.stages[i].id;
  const fields = new Map<string, string[]>();
  const deciders = new Map<string, string[]>();
  const add = (all: Map<string, string[]>, stage: string, field: string) => {
    const here = all.get(stage) ?? all.set(stage, []).get(stage)!;
    if (!here.includes(field)) here.push(field);
  };
  add(fields, pin.stage, pin.field);
  for (const e of taken) {
    add(fields, name(e.from_node), e.from_field);
    add(fields, name(e.to_node), e.to_field);
  }
  // A decision is recorded for every field that leaves the stage. Name it once.
  const decisions = new Map<string, Path["decisions"][number]>();
  // A rule can write over the field on its way on.
  const overwrites = (e: FieldEdge) => e.kind === "conditional" && view.stages[e.to_node].kind === "reshape" && after.has(key(e.to_node, e.to_field));
  // The fields that form the groups decide about every total made of them.
  const forms = (e: FieldEdge) => e.kind === "group_by" && !decides(e);
  const totals = new Set([...before].filter((at) => !into.get(at)?.some(forms)).map((at) => Number(at.split(" ")[0])));
  const groups = (e: FieldEdge) => forms(e) && totals.has(e.to_node);
  for (const e of view.field_edges)
    if (groups(e) || (decides(e) && (after.has(key(e.from_node, e.from_field)) || before.has(key(e.to_node, e.to_field)) || overwrites(e)))) {
      const link = { from: name(e.from_node), field: e.from_field, to: name(e.to_node), kind: e.kind };
      decisions.set(JSON.stringify(link), link);
      if (!fields.get(link.from)?.includes(link.field)) add(deciders, link.from, link.field);
    }
  const unwritten = new Map<string, string[]>();
  for (const [to, stage] of view.stages.entries())
    if (stage.kind === "sink" && stage.fields?.length)
      for (const input of pipeline?.stages.find((s) => s.name === stage.id)?.inputs ?? []) {
        const i = view.stages.findIndex((s) => s.id === input.stage);
        for (const { name: field } of view.stages[i]?.fields ?? [])
          if (after.has(key(i, field)) && !from.get(key(i, field))?.some((e) => e.to_node === to)) add(unwritten, stage.id, field);
      }
  return {
    values: [...taken].map((e) => ({ from: name(e.from_node), field: e.from_field, to: name(e.to_node), into: e.to_field, kind: e.kind, partly: e.precision === "approximate" })),
    decisions: [...decisions.values()],
    fields,
    deciders,
    unwritten,
    unsure: view.stages.some((s) => s.fields?.some((f) => f.lineage_precision === "unknown")),
  };
}

/** Each output field of a step and the expression that makes it. A name that
 * was given with `let` stands for its own expression. */
export function expressions(stage: Stage): Map<string, string> {
  const given = new Map<string, string>();
  const made = new Map<string, string>();
  for (const s of statements(string(stage.config, "cxl") ?? "")) {
    if (!s.name) continue;
    const body = s.body.trim();
    (s.word === "let" ? given : made).set(s.name, given.get(body) ?? body);
  }
  return made;
}

/** Whether a step can write another value into a field that comes in under the
 * same name, without an expression of its own that says so. */
export const rewrites = (view: View | undefined, stage: Stage, field: string) =>
  (stage.kind === "reshape" || stage.kind === "composition") &&
  !!view?.field_edges.some((e) => view.stages[e.to_node].id === stage.name && e.to_field === field && (e.kind === "boundary" || (!DECIDES.has(e.kind) && e.precision === "approximate")));

/** Whether a rule of the step that an edge goes to can write over the field. */
const overwritten = (view: View, e: FieldEdge) => view.stages[e.to_node].kind === "reshape" && e.to_field === e.from_field && !DECIDES.has(e.kind) && e.precision === "approximate";

/** How a field on the way came to be at a stage. Empty when it is unchanged. */
export function how(path: Path, stage: Stage, field: string): string {
  const parts = path.values.filter((l) => l.to === stage.name && l.into === field);
  if (stage.kind === "source") return "read from the file";
  if (!parts.length) return expressions(stage).get(field) ?? "set in this step";
  if (parts.some((l) => l.kind === "group_by")) return "one group for each value";
  if (stage.kind === "reshape" && parts.some((l) => l.partly && l.field === field)) return "kept, or changed by a rule";
  if (stage.kind === "sink") return list(parts.filter((l) => l.field !== field).map((l) => `was ${l.field}`));
  const made = parts.filter((l) => l.kind === "derive");
  if (!made.length) return "";
  const expression = expressions(stage).get(field);
  if (expression && !/^([\w-]+\.)?\w+$/.test(expression)) return expression;
  const names = [...new Set(made.map((l) => l.field))];
  return names.length === 1 && expression ? `was ${names[0]}` : `made from ${list(names)}`;
}

/** What the next steps do with a field: the fields they make from its value, or
 * what it decides there. Where they do neither, it only goes on. */
export function uses(view: View, at: number, field: string, pipeline: Pipeline, named: Named): { to: string; says: string }[] {
  const all = new Map<number, FieldEdge[]>();
  for (const e of view.field_edges) if (e.from_node === at && e.from_field === field) all.set(e.to_node, [...(all.get(e.to_node) ?? []), e]);
  return [...all].map(([to, edges]) => {
    const { id } = view.stages[to];
    const stage = pipeline.stages.find((s) => s.name === id);
    const made = [...new Set(edges.filter((e) => !carries(e) && !DECIDES.has(e.kind) && !e.to_field.startsWith("$")).map((e) => e.to_field))];
    const kinds = [...new Set(edges.filter((e) => DECIDES.has(e.kind)).map((e) => e.kind))];
    const none: Path = { values: [], decisions: kinds.map((kind) => ({ from: view.stages[at].id, field, to: id, kind })), fields: new Map(), deciders: new Map(), unwritten: new Map(), unsure: false };
    const decides = stage ? decided(none, stage) : [];
    const rule = edges.some((e) => overwritten(view, e)) ? ["a rule can change it"] : [];
    const parts = [...rule, made.length ? `${list(made.slice(0, 4))}${made.length > 4 ? ` and ${made.length - 4} more` : ""}` : "", ...decides.map((d) => (d.startsWith(field) ? d : d.replace(/^./, (c) => c.toLowerCase())))].filter(Boolean);
    return { to: id, says: parts.join(". ") || (edges.every((e) => e.kind === "passthrough") && !named(id, view.stages[at].id, field) ? AS_IS : "is read there") };
  });
}

/** The steps after the next ones at which a field is more than handed on under
 * its own name, or can get another value. */
export function usedBeyond(view: View, named: Named): (at: number, field: string) => string[] {
  const from = new Map<string, FieldEdge[]>();
  const key = (node: number, field: string) => `${node} ${field}`;
  for (const e of view.field_edges) {
    const k = key(e.from_node, e.from_field);
    (from.get(k) ?? from.set(k, []).get(k)!).push(e);
  }
  return (at, field) => {
    const steps = new Set<string>();
    const met = new Set([key(at, field)]);
    for (const k of met)
      for (const e of from.get(k) ?? []) {
        const on = carries(e) && e.to_field === field && (e.from_node === at || !overwritten(view, e));
        // The groups are written with the field that makes them.
        if (on || (e.kind === "group_by" && e.to_field === field)) met.add(key(e.to_node, field));
        const passes = on && e.kind === "passthrough" && !named(view.stages[e.to_node].id, view.stages[e.from_node].id, field);
        if (e.from_node !== at && !passes && (DECIDES.has(e.kind) || !e.to_field.startsWith("$"))) steps.add(view.stages[e.to_node].id);
      }
    return [...steps];
  };
}

/** The fields that a step does more with than hand on: it goes by them, or makes others of them. */
export function readAt(view: View | undefined, stage: string): string[] {
  const at = view?.stages.findIndex((s) => s.id === stage) ?? -1;
  return [...new Set(view?.field_edges.filter((e) => e.to_node === at && !carries(e) && !e.from_field.startsWith("$")).map((e) => e.from_field))];
}

/** What the fields of a path decide at a stage, in words. */
export function decided(path: Path, stage: Stage): string[] {
  const by = new Map<string, string[]>();
  for (const d of path.decisions)
    if (d.to === stage.name) {
      const names = by.get(d.kind) ?? by.set(d.kind, []).get(d.kind)!;
      if (!names.includes(d.field)) names.push(d.field);
    }
  const same = path.fields.has(stage.name) && statements(string(stage.config, "cxl") ?? "").some((s) => s.word === "distinct" && !/^by\b/.test(s.body.trim()));
  const repeats = same ? ["Of records that are the same in every field, only the first stays"] : [];
  const unwritten = (path.unwritten.get(stage.name) ?? []).map((f) => `${f} is not written`);
  return [...repeats, ...unwritten, ...[...by].map(([kind, fields]) => {
    const names = list(fields);
    const one = fields.length === 1;
    if (kind === "join_key") return `Records are matched by ${names}`;
    if (kind === "filter") return `${names} ${one ? "decides" : "decide"} which records stay`;
    if (kind === "time_window") return `Records are put in time windows by ${names}`;
    if (kind === "group_by" && stage.kind === "transform") return `${names} ${one ? "decides" : "decide"} which other records are looked at`;
    if (kind === "group_by") {
      const groups = [...strings(at(stage.config, "partition_by")), ...strings(at(stage.config, "group_by"))];
      const order = groups.length ? fields.filter((f) => !groups.includes(f)) : [];
      const by = fields.filter((f) => !order.includes(f));
      return [by.length && `Records are grouped by ${list(by)}`, order.length && `The records of a group are put in order by ${list(order)}`].filter(Boolean).join(". ");
    }
    return stage.kind === "route" ? `${names} ${one ? "decides" : "decide"} the branch` : `${names} ${one ? "decides" : "decide"} what a rule does`;
  })];
}
