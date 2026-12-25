// The fields of each step while the engine cannot tell them, because the draft
// has a problem. They are those of the last version that it could read, with
// what the text says has changed since.
import type { Field } from "./Conditions";
import { read } from "./pipeline";
import type { Pipeline, Stage } from "./pipeline";
import { string, strings } from "./yaml";

/** What was known of each step of a version. */
export type Known = { text: string; fields: Map<string, Field[]> };

const names = (fields: Field[]) => new Set(fields.map((f) => f.name));
const emitted = (stage: Stage) => new Set([...(string(stage.config, "cxl") ?? "").matchAll(/(?:^|[\s;{])emit\s+(\w+)\s*=(?!=)/g)].map((m) => m[1]));
/** What a step hands on of what arrives, apart from what it sets. */
const passed = (stage: Stage, arriving: Field[]): Field[] =>
  stage.kind === "combine" ? [] : stage.kind === "aggregate" ? strings(stage.config, "group_by").map((name) => arriving.find((f) => f.name === name) ?? { name }) : arriving;

/** The fields of the steps of a pipeline now, and the text it was read from.
 * `listed` gives those that the pipeline or a file lists for an input. */
export function fieldsSince(known: Known | undefined, text: string, now: Pipeline | undefined, listed: (stage: Stage) => Field[] | undefined): Map<string, Field[]> {
  const then = known && read(known.text);
  const found = new Map<string, Field[]>();
  // A step stands after those that it reads.
  for (const stage of now?.stages ?? []) {
    const had = known?.fields.get(stage.name);
    const before = then?.stages.find((s) => s.name === stage.name && s.kind === stage.kind);
    const unchanged = !!before && known!.text.slice(before.from, before.to) === text.slice(stage.from, stage.to);
    if (stage.kind === "source" || stage.locked || stage.hidden) {
      const list = stage.kind === "source" ? listed(stage) : undefined;
      // The engine tells the types better than the list does.
      const fields = list && !(unchanged && had && String([...names(had)]) === String([...names(list)])) ? list : had;
      if (fields) found.set(stage.name, fields);
      continue;
    }
    const from = (all: Map<string, Field[]>, s: Stage) => s.inputs.flatMap((i) => all.get(i.stage) ?? []);
    const arriving = from(found, stage);
    const [sets, hands] = [emitted(stage), passed(stage, arriving)];
    const old = before && had && { arriving: from(known!.fields, before), sets: emitted(before) };
    if (old && unchanged && JSON.stringify(old.arriving) === JSON.stringify(arriving)) {
      found.set(stage.name, had);
      continue;
    }
    // Nothing tells what a new step of these kinds gives.
    if (!old && ["composition", "envelope", "reshape"].includes(stage.kind)) continue;
    const [on, was] = [names(hands), names(old ? passed(before, old.arriving) : [])];
    const kept = old ? had.filter((f) => sets.has(f.name) || on.has(f.name) || !(old.sets.has(f.name) || was.has(f.name))) : [];
    // A formula can give another type than it did.
    const typed = ({ name }: Field): Field => (!sets.has(name) && hands.find((f) => f.name === name)) || { name };
    const more = [...hands.filter((f) => !was.has(f.name)), ...[...sets].map((name) => ({ name }))];
    // The fields that it had stay in their order.
    const all = [...kept.map(typed), ...more];
    found.set(stage.name, all.filter((f, i) => all.findIndex((g) => g.name === f.name) === i));
  }
  return found;
}
