// Correlation groups: the records of one source that are written together or
// not at all. A group is told by its source, the fields of its key and their
// values, so equal values in two sources are two groups.
import type { Correlation, Counted, Fault, Group, Journeys, Keyed, Listed, Loss } from "./api";
import type { Filter } from "./Details";
import { count, isQuiet, list, place, rejection, show, unit } from "./words";

/** With no more records than this, every group is shown with each of its records. */
export const FEW = 60;

/** As the server compares them, where nothing and an empty text are the same. */
export const values = (g: Pick<Group, "values">) => g.values.map((v) => (isQuiet(v) ? "" : show(v)));

/** The same for each group and no other. */
export const idOf = (g: Pick<Listed, "source" | "values" | "alone"> & { first?: number }) => JSON.stringify([g.source, values(g), g.alone ? (g.first ?? null) : null]);

export const sayValues = (g: Pick<Group, "values">) => values(g).map((v) => v || "empty").join(", ");

/** The choice of all records of one group. One without a value for its key has a single record. */
export function following(g: Pick<Listed, "source" | "values" | "alone"> & { first?: number }, fields: string[], several: boolean): Filter | undefined {
  const label = `${list(fields)} ${sayValues(g)}${several ? ` from ${g.source}` : ""}`;
  if (!g.alone) return { id: `group ${idOf(g)}`, label, clause: { stage: g.source, group: values(g) } };
  return g.first === undefined ? undefined : { id: `${g.source} #${g.first}`, label, clause: { stage: g.source, record: g.first } };
}

/** The choice of what was lost for one reason. */
export const losing = (k: Loss): Filter => ({ id: `lost ${k.source} ${k.id}`, label: `lost at ${at(k)}, because ${sayFault(k)}`, clause: { stage: k.source, lost: k.id } });

export const keyOf = (all: Correlation | null | undefined, source: string) => all?.sources.find((s) => s.source === source);

/** The group that is followed, if a single one is. */
export function groupOf(all: Correlation | null | undefined, filters: Filter[]) {
  const clause = filters.length === 1 ? filters[0].clause : undefined;
  if (!clause || !("group" in clause)) return;
  const source = keyOf(all, clause.stage);
  return source && { source, values: clause.group };
}
export type TheGroup = NonNullable<ReturnType<typeof groupOf>>;

/** Only what is chosen, as if there were no other records. */
export function alone(stages: Counted[], journeys?: Journeys): { stages: Counted[]; journeys?: Journeys } {
  const sum = (c: Counted, on: boolean) => c.outcomes.reduce((n, o) => n + (on && o.ends ? 0 : o.shown), 0);
  const some = journeys && !journeys.list.some((j) => j.shown === null) ? journeys.list.flatMap((j) => (j.shown ? [{ ...j, count: j.shown }] : [])) : undefined;
  return {
    stages: stages.map((c) => (c.followed === false ? c : { ...c, received: Math.min(c.received, sum(c, false)), out: sum(c, true), outcomes: c.outcomes.flatMap((o) => (o.shown ? [{ ...o, total: o.shown }] : [])) })),
    // A list that left some out still does.
    journeys: journeys && some && { ...journeys, list: some, all: some.length + journeys.all - journeys.list.length },
  };
}

/** The steps that some record failed at, and those after them. Records go on from
 * here that will be held back, which nothing before them could tell yet. */
export function doomed(stages: Counted[]) {
  const found = new Set<string>();
  for (let size = -1; size !== found.size; ) {
    size = found.size;
    for (const s of stages) if (s.outcomes.some((o) => o.kind === "stopped" && o.total) || s.inputs.some((i) => !i.lookup && found.has(i.stage))) found.add(s.name);
  }
  return found;
}

/** Of the records that go on from a step, those that will be held back. */
export const waiting = (c: Counted) => c.outcomes.reduce((n, o) => n + (o.ends ? 0 : (o.held ?? 0)), 0);

/** What failures cost, said at the step where they happen and at a total that still counts
 * records that are held back elsewhere. `groups` is given where all records are shown. */
export function costs(c: Counted, causes: Loss[] = [], all = false): string | undefined {
  if (c.counts_held) return `Counts ${count(c.counts_held)} ${unit("", c.counts_held)} that ${c.counts_held === 1 ? "is" : "are"} held back elsewhere`;
  if (!c.outcomes.some((o) => o.kind === "stopped" && o.shown)) return;
  const own = causes.filter((k) => k.stage === c.name);
  // Records that go another way can be held back too, which only the causes tell.
  const held = all && own.length ? own.reduce((n, k) => n + k.held, 0) : waiting(c);
  if (!held) return;
  const groups = own.reduce((n, k) => n + k.groups, 0);
  return `${count(held)} more ${unit("", held)} will be held back${all && groups ? `, in ${sayGroups(groups)}` : ""}`;
}

export const costOf = (k: Pick<Loss, "failed" | "held">) => k.failed + k.held;

export const sayGroups = (n: number) => `${count(n)} correlation ${n === 1 ? "group" : "groups"}`;
export const records = (n: number) => `${count(n)} ${unit("", n)}`;

/** What a failure was, without its place. */
export const sayFault = (f: Pick<Fault, "reason" | "field">) => rejection(f.reason, f.field);
export const at = (f: Pick<Fault, "stage" | "inside">) => place(f.stage, f.inside);

/** What became of a group, in few words. */
export const fate = (g: Pick<Group, "failed" | "held" | "size">) =>
  !g.failed && !g.held ? "no problem" : g.held ? `${g.failed ? `${count(g.failed)} failed, ` : ""}${count(g.held)} held back` : g.failed === 1 && g.size === 1 ? "failed alone" : g.failed === g.size ? "all failed" : `${count(g.failed)} failed`;

/** The whole of it, for those who do not see the marks. */
export const sayGroup = (g: Pick<Group, "source" | "values" | "failed" | "held" | "size">, fields: string[]) =>
  `${list(fields)} ${sayValues(g)} from ${g.source}: ${records(g.size)}, ${g.failed || g.held ? [g.failed && `${count(g.failed)} failed`, g.held && `${count(g.held)} held back`].filter(Boolean).join(" and ") : "no problem"}`;

/** How a source lost its groups, after their number. */
export function lost(s: Keyed) {
  if (!s.lost) return "None is lost.";
  return `${count(s.lost)} ${s.lost === 1 ? "is" : "are"} lost${s.held ? `, with ${records(s.held)} that had nothing wrong` : ""}.`;
}

/** The sources whose records are at a step themselves, not in totals or looked up. */
export function origins(counted: Map<string, Counted>, name: string, met = new Set<string>()): Set<string> {
  const found = new Set<string>();
  const c = counted.get(name);
  if (!c || met.has(name) || c.kind === "aggregate") return found;
  met.add(name);
  if (c.kind === "source") return found.add(name);
  for (const i of c.inputs) if (!i.lookup) for (const s of origins(counted, i.stage, met)) found.add(s);
  return found;
}

/** Whether groups of more than one source can be at a step, so that a value alone does not tell them apart. */
export function meeting(all: Correlation | null | undefined, stages: Counted[], name: string) {
  if (!all || all.sources.length < 2) return false;
  const from = origins(new Map(stages.map((s) => [s.name, s])), name);
  return !from.size || [...from].filter((s) => keyOf(all, s)).length > 1;
}
