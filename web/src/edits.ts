// Changes to a pipeline, each returning the whole new text. A change that
// cannot be made without guessing returns undefined.
import { insertItem, insertPair, pair, removeItem, scalar, setKey, setScalar } from "./yaml";
import type { Mapping, Scalar } from "./yaml";
import { read } from "./pipeline";
import type { Input, Pipeline, Setting, Stage } from "./pipeline";
import { driver } from "./words";

export type Edit = string | undefined;

/** Set one option of a stage, creating the step's settings if needed. */
export function option(text: string, stage: Stage, key: string, value: string): Edit {
  if (stage.config) return setKey(text, stage.config, key, value);
  // The settings are there, but written in a way this cannot add to.
  if (pair(stage.node, "config")) return;
  return insertPair(text, stage.node, `config:\n  ${key}: ${scalar(value)}`);
}

export function note(text: string, stage: Stage, value: string): Edit {
  return setKey(text, stage.node, "description", value, true);
}

export function setting(text: string, target: Setting, value: string): Edit {
  return setKey(text, target.node, "default", value, target.type === "string");
}

/** Say what happens to a record that fails, or which file lists it. */
export function onError(text: string, root: Mapping, key: "strategy" | "path", value: string): Edit {
  const settings = pair(root, "error_handling");
  if (!settings) return insertPair(text, root, `\nerror_handling:\n  strategy: continue${key === "path" ? `\n  dlq:\n    path: ${scalar(value)}` : ""}`);
  const map = settings.value;
  if (map?.kind !== "map") return;
  if (key === "strategy") return setKey(text, map, key, value);
  const dlq = pair(map, "dlq");
  if (!dlq) return insertPair(text, map, map.flow ? `dlq: { path: ${scalar(value)} }` : `dlq:\n  path: ${scalar(value)}`);
  return dlq.value?.kind === "map" ? setKey(text, dlq.value, "path", value) : undefined;
}

/** Apply several replacements of references at once. */
function relink(text: string, changes: { at: Scalar; to: string }[]) {
  return changes
    .sort((a, b) => b.at.from - a.at.from)
    .reduce((t, c) => setScalar(t, c.at, c.to), text);
}

const spell = (i: Input) => (i.port ? `${i.stage}.${i.port}` : i.stage);

export type NewStep = {
  name: string;
  kind: string;
  body: string;
  /** A second input to look records up in. */
  lookup?: string;
};

function entry(step: NewStep, from: string) {
  const input = step.lookup
    ? `input:\n    records: ${from}\n    found: ${step.lookup}`
    : `input: ${from}`;
  const body = step.body
    .split("\n")
    .map((l) => "    " + l)
    .join("\n");
  return `- type: ${step.kind}\n  name: ${step.name}\n  ${input}\n  config:\n${body}`;
}

/** Add a step that takes over the records leaving `after`, or one of its
 * named outputs. An output reads a copy, so nothing else is rewired. */
export function insert(
  text: string,
  pipeline: Pipeline,
  after: Stage,
  port: string | undefined,
  step: NewStep,
): Edit {
  if (pipeline.stages.some((s) => s.hidden)) return;
  const from = port ? `${after.name}.${port}` : after.name;
  const linked =
    step.kind === "sink"
      ? text
      : relink(
          text,
          pipeline.stages.flatMap((s) =>
            s.inputs
              .filter((i) => i.stage === after.name && i.port === port)
              .map((i) => ({ at: i.at, to: step.name })),
          ),
        );
  // The references moved the offsets, so find the list again.
  const now = read(linked);
  if (!now) return;
  const gap = /\n[ \t]*\r?\n[ \t]*(#.*\n[ \t]*)*- /.test(text.slice(now.list.from)) ? "\n" : "";
  return grown(pipeline, step, insertItem(linked, now.list, after.index, gap + entry(step, from)));
}

/** The text, if it has the new step and all the others. */
function grown(pipeline: Pipeline, step: NewStep, text: Edit): Edit {
  const now = text === undefined ? undefined : read(text);
  const all = [...pipeline.stages.map((s) => s.name), step.name].sort();
  const has = now?.stages.map((s) => s.name).sort();
  return has && all.length === has.length && all.every((name, i) => name === has[i]) ? text : undefined;
}

/** Put a step in front of one that writes its records. */
export function insertBefore(text: string, pipeline: Pipeline, stage: Stage, step: NewStep): Edit {
  const input = stage.inputs[0];
  const source = pipeline.stages.find((s) => s.name === input?.stage);
  if (!input || !source || stage.hidden) return;
  const linked = relink(text, [{ at: input.at, to: step.name }]);
  const now = read(linked);
  if (!now) return;
  return grown(pipeline, step, insertItem(linked, now.list, stage.index - 1, "\n" + entry(step, spell(input))));
}

/** The input whose records go on when the step is gone. */
const main = (stage: Stage) =>
  stage.inputs.length === 1 ? stage.inputs[0] : stage.kind === "combine" ? driver(stage) : undefined;

export function removable(pipeline: Pipeline, stage: Stage) {
  // A step that reads something unnamed may read this one.
  if (pipeline.stages.some((s) => s.hidden)) return false;
  const read = pipeline.stages.some((s) => s.inputs.some((i) => i.stage === stage.name));
  if (!read) return true;
  return !!main(stage) && !stage.ports.length;
}

/** Remove a step and join its readers to what it read. */
export function remove(text: string, pipeline: Pipeline, stage: Stage): Edit {
  if (!removable(pipeline, stage)) return;
  // Other parts of the file can repeat a value this step defines.
  const rest = text.slice(0, stage.from) + text.slice(stage.to);
  if ([...text.slice(stage.from, stage.to).matchAll(/&([\w-]+)/g)].some(([, name]) => rest.includes(`*${name}`))) return;
  const kept = main(stage);
  const linked = kept
    ? relink(
        text,
        pipeline.stages.flatMap((s) =>
          s.inputs
            .filter((i) => i.stage === stage.name)
            .map((i) => ({ at: i.at, to: spell(kept) })),
        ),
      )
    : text;
  const now = read(linked);
  return now && removeItem(linked, now.list, stage.index);
}

export function freeName(pipeline: Pipeline, base: string) {
  let name = base;
  for (let i = 2; pipeline.stages.some((s) => s.name === name); i++) name = `${base}_${i}`;
  return name;
}
