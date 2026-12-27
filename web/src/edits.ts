// Changes to a pipeline, each returning the whole new text. A change that
// cannot be made without guessing returns undefined.
import { addValue, at, dropValue, insertItem, insertPair, pair, removeItem, removePair, scalar, setKey, setScalar, setTyped, string } from "./yaml";
import type { Mapping, Scalar } from "./yaml";
import { driver, read } from "./pipeline";
import type { Input, Pipeline, Setting, Stage } from "./pipeline";

export type Edit = string | undefined;

/** Set one option of a stage, creating the step's settings if needed. */
export function option(text: string, stage: Stage, key: string, value: string): Edit {
  // A file can be called `true` or `2024`.
  const isText = /^(path|glob|regex)$/.test(key);
  if (stage.config) return setKey(text, stage.config, key, value, isText);
  // The settings are there, but written in a way this cannot add to.
  if (pair(stage.node, "config")) return;
  return insertPair(text, stage.node, `config:\n  ${key}: ${scalar(value, isText)}`);
}

export function note(text: string, stage: Stage, value: string): Edit {
  return setKey(text, stage.node, "description", value, true);
}

export function setting(text: string, target: Setting, value: string): Edit {
  return setTyped(text, target.node, "default", target.type === "string" ? value : value.trim(), target.type);
}

/** Say what happens to a record that fails, or which file lists it. */
export function onError(text: string, root: Mapping, key: "strategy" | "path", value: string): Edit {
  const settings = pair(root, "error_handling");
  if (!settings) return insertPair(text, root, `\nerror_handling:\n  strategy: continue${key === "path" ? `\n  dlq:\n    path: ${scalar(value, true)}` : ""}`);
  const map = settings.value;
  if (map?.kind !== "map") return;
  if (key === "strategy") return setKey(text, map, key, value);
  const dlq = pair(map, "dlq");
  if (!dlq) return insertPair(text, map, map.flow ? `dlq: { path: ${scalar(value, true)} }` : `dlq:\n  path: ${scalar(value, true)}`);
  return dlq.value?.kind === "map" ? setKey(text, dlq.value, "path", value, true) : undefined;
}

/** Apply several replacements of references at once. */
function relink(text: string, changes: { at: Scalar; to: string }[]) {
  return changes
    .sort((a, b) => b.at.from - a.at.from)
    .reduce((t, c) => setScalar(t, c.at, c.to), text);
}

const spell = (i: Input) => (i.port ? `${i.stage}.${i.port}` : i.at.value);

/** Whether each step of the changed text reads what it should. A bare name can
 * mean another output for a step of another name. */
function reads(text: string, expected: { [name: string]: string[] }) {
  const now = read(text)?.stages;
  return now?.length === Object.keys(expected).length && now.every((s) => s.inputs.map(source).join("\n\n") === expected[s.name]?.join("\n\n"));
}

const source = (i: { stage: string; port?: string }) => `${i.stage}\n${i.port ?? ""}`;

/** What every step reads when some of their inputs are joined to another. */
const joined = (pipeline: Pipeline, moved: Input[], to: { stage: string; port?: string }) =>
  Object.fromEntries(pipeline.stages.map((s) => [s.name, s.inputs.map((i) => source(moved.some((m) => m.at.from === i.at.from) ? to : i))]));

export type NewStep = {
  name: string;
  kind: string;
  body: string;
  /** A second input to look records up in. */
  lookup?: string;
};

function entry(step: NewStep, from: string) {
  const input = step.lookup
    ? `input:\n    records: ${scalar(from, true)}\n    found: ${scalar(step.lookup, true)}`
    : `input: ${scalar(from, true)}`;
  const body = step.body
    .split("\n")
    .map((l) => "    " + l)
    .join("\n");
  return `- type: ${step.kind}\n  name: ${scalar(step.name, true)}\n  ${input}\n  config:\n${body}`;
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
  const moved = step.kind === "sink" ? [] : pipeline.stages.flatMap((s) => s.inputs.filter((i) => i.stage === after.name && i.port === port));
  const linked = relink(text, moved.map((i) => ({ at: i.at, to: step.name })));
  // The references moved the offsets, so find the list again.
  const now = read(linked);
  if (!now) return;
  const gap = /\n[ \t]*\r?\n[ \t]*(#.*\n[ \t]*)*- /.test(text.slice(now.list.from)) ? "\n" : "";
  return grown(pipeline, step, insertItem(linked, now.list, after.index, gap + entry(step, from)), moved, { stage: after.name, port });
}

/** The text, if it has the new step and all the others, and each reads what
 * it should. */
function grown(pipeline: Pipeline, step: NewStep, text: Edit, moved: Input[], from: { stage: string; port?: string }): Edit {
  const own = [source(from), ...(step.lookup ? [source({ stage: step.lookup })] : [])];
  const all = joined(pipeline, moved, { stage: step.name });
  return text !== undefined && !(step.name in all) && reads(text, { ...all, [step.name]: own }) ? text : undefined;
}

/** Add a step that reads a file, after the others that do. No step uses it yet. */
export function insertSource(text: string, pipeline: Pipeline, name: string, entry: string): Edit {
  if (pipeline.stages.some((s) => s.hidden || s.name === name)) return;
  const last = pipeline.stages.filter((s) => s.kind === "source").at(-1);
  const next = insertItem(text, pipeline.list, last?.index ?? -1, last ? `\n${entry}` : `${entry}\n`);
  return next !== undefined && reads(next, { ...joined(pipeline, [], { stage: name }), [name]: [] }) ? next : undefined;
}

/** Put a step in front of one that writes its records. */
export function insertBefore(text: string, pipeline: Pipeline, stage: Stage, step: NewStep): Edit {
  const input = stage.inputs[0];
  if (!input || !pipeline.stages.some((s) => s.name === input.stage) || stage.hidden) return;
  const linked = relink(text, [{ at: input.at, to: step.name }]);
  const now = read(linked);
  if (!now) return;
  return grown(pipeline, step, insertItem(linked, now.list, stage.index - 1, "\n" + entry(step, spell(input))), [input], input);
}

/** The input whose records go on when the step is gone. */
const main = (stage: Stage) =>
  stage.inputs.length === 1 || stage.kind === "envelope" ? stage.inputs[0] : stage.kind === "combine" ? driver(stage) : undefined;

/** Whether the pipeline names a source in other places than an input. */
const named = (pipeline: Pipeline, { name, kind }: Stage) =>
  kind === "source" && (!!pair(at(pipeline.root, "error_handling", "dlq", "per_source"), name) || pipeline.stages.some((s) => string(s.config, "analytic_window", "source") === name));

export function removable(pipeline: Pipeline, stage: Stage) {
  // A step that reads something unnamed may read this one.
  if (pipeline.stages.some((s) => s.hidden) || named(pipeline, stage)) return false;
  const read = pipeline.stages.some((s) => s.inputs.some((i) => i.stage === stage.name));
  if (!read) return true;
  return !!main(stage) && !stage.ports.length;
}

/** Remove a step and join its readers to what it read. */
export function remove(text: string, pipeline: Pipeline, stage: Stage): Edit {
  if (!removable(pipeline, stage)) return;
  const kept = main(stage);
  const moved = kept ? pipeline.stages.flatMap((s) => s.inputs.filter((i) => i.stage === stage.name)) : [];
  const linked = relink(text, kept ? moved.map((i) => ({ at: i.at, to: spell(kept) })) : []);
  const now = read(linked);
  if (!now) return;
  const { [stage.name]: _, ...rest } = joined(pipeline, moved, kept ?? stage.inputs[0]);
  const next = removeItem(linked, now.list, stage.index);
  return next !== undefined && reads(next, rest) ? next : undefined;
}

export function freeName(pipeline: Pipeline, base: string) {
  let name = base;
  for (let i = 2; pipeline.stages.some((s) => s.name === name); i++) name = `${base}_${i}`;
  return name;
}

/** Make a field a part of the correlation key of a source, or take it out. */
export function tie(text: string, stage: Stage, field: string, on: boolean): Edit {
  const [map, key] = [stage.config, "correlation_key"];
  if (!map) return;
  const now = at(map, key);
  if (!now) return on && !pair(map, key) ? setKey(text, map, key, field) : undefined;
  if (now.kind === "seq") {
    if (on) return now.items.length ? addValue(text, now, field) : undefined;
    return now.items.length > 1 ? dropValue(text, now, field) : removePair(text, map, key);
  }
  if (now.kind !== "scalar") return;
  if (!on) return removePair(text, map, key);
  if (now.style !== "plain" && now.style !== "quoted") return;
  // The field that is there stays as it is written.
  return `${text.slice(0, now.from)}[${text.slice(now.from, now.to)}, ${scalar(field)}]${text.slice(now.to)}`;
}
