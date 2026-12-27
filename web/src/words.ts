// Every sentence about stages and records. Only the built-in words appear
// here. Any other noun comes from the pipeline itself.
import type { Cell, Counted, Journey, Ends, From, Outcome, Varies } from "./api";
import { apart, condition, driver, matches, statements, unread } from "./pipeline";
import type { Condition, Pipeline, Setting, Stage } from "./pipeline";
import { at, string, strings } from "./yaml";

export const count = (n: number) => n.toLocaleString("en-US");

/** Whether a path ends in the name of a file. */
export function namesFile(path: string) {
  return !/(^|\/)\.{0,2}$/.test(path.trim());
}

export function list(names: string[], word = "and") {
  if (names.length < 2) return names.join("");
  return `${names.slice(0, -1).join(", ")} ${word} ${names.at(-1)}`;
}

/** What a channel changes, and the value if there is one to show. Places are
 * written as the server lists them, such as `sources.orders.options.delimiter`. */
export function setting(place: string, value?: string): [string, string?] {
  const [block, name, ...rest] = place.split(".");
  if (block === "vars") {
    if (name === "static") return [`Variable ${rest.join(".")}`, value];
    if (name === "source") return [`Variable ${rest.slice(1).join(".")} of ${rest[0]}`, value];
    return [`Variable ${rest.join(".")} of ${name === "record" ? "each record" : "the run"}`, value];
  }
  if (block === "sources") return [`${rest.join(" ").replaceAll("_", " ").replace(/^options /, "").replace(/^./, (c) => c.toUpperCase())} of ${name}`, value];
  if (block === "steps") {
    const step = [name, ...rest.slice(0, -1)].join(".");
    const kind = rest.at(-1);
    if (kind === "set") return [`Rules of ${step}`, value?.replace(/^config\.cxl: /, "")];
    const verb = { bypass: "Leaves out", remove: "Leaves out", add: "Adds", replace: "Replaces", patch_schema: "Changes the fields of" }[kind ?? ""];
    return [`${verb ?? "Changes"} ${step}`];
  }
  return [`Setting ${rest.join(".")} of ${name}`, value];
}

export const KINDS: { [kind: string]: string } = {
  source: "Source",
  transform: "Calculate or filter",
  aggregate: "Group",
  route: "Split",
  merge: "Join lists",
  combine: "Look up",
  sink: "Output",
  reshape: "Reshape",
  cull: "Remove groups",
  envelope: "Envelope",
  composition: "Shared steps",
};

export const OPS: [string, string][] = [
  ["==", "is"],
  ["!=", "is not"],
  [">=", "is at least"],
  [">", "is more than"],
  ["<=", "is at most"],
  ["<", "is less than"],
  ["contains", "contains"],
  ["starts_with", "starts with"],
  ["is_empty", "is empty"],
  ["is_null", "has no value"],
];

export const noValue = (op: string) => op === "is_empty" || op === "is_null";

export function sayCondition(c: Condition, settings: Setting[] = []) {
  return c.tests
    .map((t) => {
      const op = OPS.find((o) => o[0] === t.op)?.[1] ?? t.op;
      const shared = t.text ? undefined : settings.find((s) => t.value === `$vars.${s.name}`);
      const value = shared?.value !== undefined ? `${shared.value} (${shared.name})` : t.value.replace(/^\$vars\./, "");
      return `${t.field} ${op}${noValue(t.op) ? "" : ` ${value || "blank"}`}`;
    })
    .join(` ${c.join} `);
}

const file = (path?: string) => path?.split(/[/\\]/).filter(Boolean).at(-1);

/** The type of a step, in the word that the YAML has for it. A step that only
 * hands on what a composition gets has none there. */
export const typeOf = (stage: Stage) => (stage.given === undefined ? stage.kind : "input");

export function does(stage: Stage, pipeline: Pipeline): string {
  if (stage.locked) return "Has settings that only the YAML shows";
  const cxl = statements(string(stage.config, "cxl") ?? "");
  switch (stage.kind) {
    case "source":
      if (stage.given !== undefined) return stage.given ? `The records of ${stage.given}` : "Gets no records";
      return `Reads ${file(string(stage.config, "path")) ?? string(stage.config, "glob") ?? "records"}`;
    case "sink":
      return `Writes ${file(string(stage.config, "path")) ?? "records"}`;
    case "route":
      return `Splits in ${stage.ports.length}`;
    case "merge":
      return `Puts ${list(stage.inputs.map((i) => i.stage))} into one list`;
    case "aggregate": {
      const by = strings(stage.config, "group_by");
      const groups = at(stage.config, "time_window") ? [...by, "time"] : by;
      if (at(stage.config, "group_by")?.kind === "other") return "Groups records";
      if (!at(stage.config, "time_window") && apart(pipeline, stage.inputs, by)) return groups.length ? `Groups by ${list(groups)}, each file on its own` : "Totals each file on its own";
      return groups.length ? `Groups by ${list(groups)}` : "Totals every record";
    }
    case "combine": {
      const others = stage.inputs.filter((i) => i !== driver(stage));
      const rule = matches(string(stage.config, "where") ?? "");
      const by = rule?.map(([a]) => a.split(".")[1]);
      return `Looks up ${list(others.map((i) => i.stage))}${by?.length ? ` by ${list(by)}` : ""}`;
    }
    case "reshape":
      return `Changes or adds records in each ${list(strings(stage.config, "partition_by")) || "group"}`;
    case "cull":
      return `Can remove every record of one ${list(strings(stage.config, "partition_by")) || "group"}`;
    case "envelope":
      return stage.inputs[1] ? `Wraps the records with the header from ${stage.inputs[1].stage}` : "Wraps the records with a header and footer";
    case "composition":
      return `Runs the shared steps in ${file(string(stage.node, "use")) ?? "another file"}`;
  }
  const filters = cxl.filter((s) => s.word === "filter").map((s) => condition(s.body));
  if (filters.length) {
    // One after the other, filters keep what fits all of them.
    const plain = filters.every((c) => c && (filters.length === 1 || c.join === "and"));
    return plain ? `Keeps records where ${filters.map((c) => sayCondition(c!, pipeline.settings)).join(" and ")}` : "Keeps some of the records";
  }
  if (cxl.some((s) => s.word === "distinct")) return "Leaves out repeats";
  if (unread(stage)) return "Runs an expression";
  const made = cxl.filter((s) => s.word === "emit" && s.name && s.name !== s.body);
  if (!made.length) return cxl.length ? `Passes on ${cxl.length} fields` : "Passes records on";
  return `Sets ${made.length > 2 ? `${made.length} fields` : list(made.map((s) => s.name!))}`;
}

const CATEGORIES: { [key: string]: string } = {
  missing_required_field: "has no value",
  type_coercion_failure: "could not be worked out",
  required_field_conversion_failure: "could not be converted",
  nan_in_output_field: "is not a number",
  aggregate_type_error: "could not be totalled",
  aggregate_finalize: "could not be totalled",
  validation_failure: "did not pass its check",
  correlated: "belongs to a record that was rejected",
  group_size_exceeded: "belongs to a group that is too large",
  document_rejected: "belongs to a file that was rejected",
  late_record: "arrived too late",
  expansion_limit_exceeded: "made too many records",
  combine_output_row: "could not be worked out",
  mutation_conflict: "was changed by two rules at once",
  structural_validation: "does not fit the structure of its file",
  multi_value_join_collision: "contains the character that separates its values",
};

/**
 * Why the engine rejected a record, naming the field when it did. It has one
 * reason for a value that a source cannot convert and any fault in a rule.
 */
export function rejection(category?: string, field?: string, converted = false) {
  const why = converted && category === "type_coercion_failure" ? "could not be converted" : (CATEGORIES[category ?? ""] ?? category?.replaceAll("_", " ") ?? "error");
  return field ? `${field} ${why}` : why;
}

export function outcome(o: Outcome, kind: string): string {
  switch (o.kind) {
    case "read":
      return "read";
    case "to":
      return `to ${o.port}`;
    case "matched":
      return "matched";
    case "unmatched":
      return "no match found";
    case "groups":
      return o.total === 1 ? "group" : "groups";
    case "written":
      return "would be written";
    case "held":
      return "held back";
    case "left_out":
      return o.reason === "filter"
        ? "left out by the filter"
        : o.reason === "repeat"
          ? "left out as repeats"
          : o.reason === "no_match"
            ? "left out, no match"
            : o.reason === "unsorted"
              ? "left out, no value to sort by"
              : "left out";
    case "stopped":
      return `stopped: ${rejection(o.category, o.field, kind === "source")}`;
  }
  return kind === "cull" ? "kept" : "passed";
}

/** Stages where one record can be counted several times: where it goes several
 * ways, finds several matches or becomes several records, and wherever its copies go from there.
 * `failed` says that the run ended early. */
export function repeated(stages: Counted[], failed = false): Set<string> {
  const reads = new Map(stages.map((s) => [s.name, s.inputs.filter((i) => !i.lookup)]));
  const kinds = new Map(stages.map((s) => [s.name, s.kind]));
  const readers = new Map<string, number>();
  for (const { stage, port } of [...reads.values()].flat()) readers.set(`${stage}\n${port ?? ""}`, (readers.get(`${stage}\n${port ?? ""}`) ?? 0) + 1);
  // What several steps read goes to each of them.
  const shared = new Set([...readers].flatMap(([key, n]) => (n > 1 ? [key.split("\n")[0]] : [])));
  /** The shared steps that the records of a step came through. */
  const through = (name: string, met = new Set<string>()): Set<string> => {
    if (met.has(name)) return met;
    met.add(name);
    // A group is a new record.
    if (kinds.get(name) !== "aggregate") for (const i of reads.get(name) ?? []) through(i.stage, met);
    return met;
  };
  const found = new Set<string>();
  for (const { name, kind, received, outcomes, seen } of stages) {
    // Records that are not counted can hide copies that are.
    const hides = (failed || !seen) && !["source", "aggregate", "merge", "sink"].includes(kind);
    if (hides || (kind !== "source" && kind !== "aggregate" && outcomes.reduce((n, o) => n + o.total, 0) > received)) found.add(name);
    const met = new Set<string>();
    for (const i of reads.get(name)!)
      for (const s of through(i.stage)) {
        if (shared.has(s) && met.has(s)) found.add(name);
        met.add(s);
      }
  }
  // A step can be listed before those that it reads.
  for (let size = -1; size !== found.size; ) {
    size = found.size;
    for (const s of stages) if (s.kind !== "aggregate" && reads.get(s.name)!.some((i) => found.has(i.stage))) found.add(s.name);
  }
  return found;
}

/** Whether one record can be counted several times at a stage. The copies that
 * a group stops are still records, and only its groups are new ones. */
export const doubled = ({ name, kind, inputs }: Counted, copies: Set<string>) =>
  copies.has(name) || (kind === "aggregate" && inputs.some((i) => !i.lookup && copies.has(i.stage)));

/** The step that a failed run failed at. */
export function broke(failure: string, stages: string[], counted = new Map<string, Counted>()) {
  const told = stages.find((s) => counted.get(s)?.state === "failed");
  if (told) return told;
  // The word for a kind of step can also stand before something else.
  const named = [...failure.split("\n")[0].matchAll(/\b(?:source|combine|transform|aggregate|aggregation|route|merge|cull|reshape|envelope|sink|output|node|composition)[ =:]+["'`]?([\w.-]*\w)/gi)].map((m) => m[1]);
  return named.find((s) => stages.includes(s));
}

/** What happened at a stage, for those chosen and for the others. `twice` says
 * that one record can be counted there several times. */
export function tally(o: Outcome, { kind }: Counted, filtered: boolean, twice = false): { n: string; says: string; rest: string } {
  const others = o.total - o.shown;
  if (!filtered || !others) return { n: count(o.total), says: outcome(o, kind), rest: "" };
  const copies = twice && o.kind !== "groups";
  // The copies of a chosen record are no other records.
  const other = copies ? "not chosen" : others === 1 ? "other" : "others";
  if (o.shown) return { n: count(o.shown), says: outcome({ ...o, total: o.shown }, kind), rest: `${count(others)} ${other}` };
  if (copies) return { n: count(others), says: outcome(o, kind), rest: other };
  if (o.kind === "unmatched") return { n: count(others), says: `${other} found no match`, rest: "" };
  return { n: count(others), says: o.kind === "groups" ? `other ${outcome(o, kind)}` : `${other} ${outcome(o, kind)}`, rest: "" };
}

/** How many of the records that were read are chosen, where that is known.
 * `at` names the step of each condition, and `copies` those where one record can be counted several times. */
export function chosen(stages: Counted[], at: string[] = [], copies = new Set<string>(), failed = false): { shown: number; total: number } | undefined {
  const sum = (of: Counted[], key: "shown" | "total") => of.flatMap((s) => s.outcomes).reduce((n, o) => n + o[key], 0);
  const read = stages.filter((s) => s.kind === "source" && !s.supply);
  const known = read.every((s) => s.followed !== false);
  const shown = sum(read, "shown");
  if (known && shown) return { shown, total: sum(read, "total") };
  // Records that are only looked up can be chosen too, and a group whose
  // records each fit another condition.
  if (stages.some((s) => s.followed !== false && sum([s], "shown"))) return;
  // Nothing fits if nothing does there, also where the way back is not known.
  // Several conditions can each fit another copy of one record, also in the
  // groups that copies are in, and a step
  // without any records was not finished if the run failed.
  const none = stages.some((s) => at.includes(s.name) && (at.length === 1 || !copies.size) && s.followed !== false && (sum([s], "total") || (!failed && s.seen)));
  // What cannot be followed to the step of a condition says nothing about it.
  const met = stages.every((s) => !at.includes(s.name) || s.followed !== false);
  return met && (known || none) ? { shown: 0, total: sum(read, "total") } : undefined;
}

export const LOST = "Records cannot be followed here from these conditions.";

/** Whether no chosen record came to a step that counts none of them. One can
 * have come there if the run ended early, a step could not count all of its
 * records, or `several` conditions fit other copies of it or others of its group. */
export const sure = (stages: Counted[], failed: boolean, copies: Set<string>, several: boolean) => !failed && !copies.size && stages.every((s) => s.seen && !(several && s.kind === "aggregate"));

/** What a step without any chosen record says. */
export const absent = (certain: boolean) => `None of the chosen records ${certain ? "came" : "is counted"} here.`;

/** Why the counts of a stage are not the whole story, if they are not. */
export const doubt = (c: Pick<Counted, "seen" | "varies" | "by_time" | "mixed">) =>
  c.varies === "order"
    ? "A real run can keep other records here. This goes by the order of the records, and a step before it passes them on in no fixed order."
    : c.varies
      ? "These counts can differ in a real run, because a total could not be worked out."
      : c.mixed
        ? "These shared steps have several outputs. Clinker hands on the records of the first one for each of them, so what goes on from here can be wrong."
        : !c.seen
          ? "Some records could not be counted here."
          : c.by_time
            ? "This goes by a value that is new in every run, such as the time, so a later run can give other records here."
            : undefined;

/** Whether a failed run tells how many records were at a step. None is an
 * answer only where the step was finished. */
export const answered = (c?: Counted) => !!c && (c.outcomes.some((o) => o.total > 0) || (c.state === "finished" && c.seen));

/** What became of a step in a failed run that does not have all of its numbers,
 * in full and in few words. */
export function ending(c?: Counted): { says: string; short: string } | undefined {
  if (c?.state === "failed") return { says: answered(c) ? "The run failed here, so these are not all records." : "The run failed here.", short: "failed here" };
  if (c?.state === "stopped") return { says: answered(c) ? "The run stopped while this was at work, so these are not all records." : "The run stopped while this was at work.", short: "stopped halfway" };
  if (c?.state === "finished") return answered(c) ? undefined : { says: "This was finished, but its records could not be counted.", short: "not counted" };
  return { says: "Did not run, because the run failed first.", short: "did not run" };
}

/** The same as a heading about the step. */
export function endedAt(name: string, c?: Counted) {
  if (c?.state === "failed") return `The run failed at ${name}`;
  if (c?.state === "stopped") return `The run stopped while ${name} was at work`;
  if (c?.state === "finished") return `The records at ${name} could not be counted`;
  return `${name} did not run`;
}

/** The calls that an error inside shared steps names, outermost first, and the error. */
function insideOf(message: string): [string, string] {
  const calls: string[] = [];
  const rest = message.replace(/^(?:in composition "[^"]*": )+/, (all) => {
    calls.push(...[...all.matchAll(/"([^"]*)"/g)].map((m) => m[1]));
    return "";
  });
  return [calls.join(" › "), rest];
}

/** That a grouping hands on its groups and not the records behind them. */
export const became = ({ received, out }: Counted) =>
  `${count(received)} ${received === 1 ? "record" : "records"} came in. ${out === 1 ? "1 row goes" : `${count(out)} rows go`} on, one for each group.`;

/** Why another run could end differently, to add after what this one did. */
export const again = (varies: Varies) =>
  varies === "order"
    ? "Another run can end differently, because something here goes by the order of the records, and that order is not fixed."
    : varies === "time"
      ? "A later run can end differently, because something here goes by a value that is new in every run, such as the time."
      : varies
        ? "Another run can end differently, because a total could not be worked out."
        : "";

const NEEDED: { [type: string]: string } = {
  Int: "a whole number",
  Float: "a number",
  Decimal: "a number",
  Bool: "true or false",
  Date: "a date",
  DateTime: "a date and time",
};

/** Why a run ended. The engine reports a value of the wrong type as a list of
 * details; any other message is a sentence already. */
export function reason(failure: string): string {
  const [calls, line] = insideOf(failure.split("\n")[0]);
  if (calls) return `In ${calls}: ${reason(line)}`;
  const m = /\[E126\] source="([^"\\]*)" file="([^"\\]*)" row=(\d+) .*?field="([^"\\]*)" declared_type=(?:Nullable\()?(\w+)\)? preview="([^"\\]*)" original_bytes=(\d+):/.exec(line);
  const type = m && NEEDED[m[5]];
  if (!type) return line;
  const [, source, path, row, field, , value, bytes] = m;
  // A source can read several files, and counts its records over all of them.
  const name = path.split("/").at(-1);
  // A long value is cut short in the message.
  const whole = new TextEncoder().encode(value).length === Number(bytes);
  return `Record ${row} of ${source}${name ? `, from ${name},` : ""} ${value ? `has ${whole ? `"${value}"` : "a value"} in ${field}, which is not ${type}` : `has nothing in ${field}, which must be ${type}`}.`;
}

/** That a draft fails, said no more firmly than is known. */
export const fails = (varies: Varies) => (varies ? "This run failed" : "This run would fail");

/** Outcomes that mean something went wrong, not that a rule was applied. A
 * record that is held back has nothing wrong with it. */
export const isProblem = (o: Outcome) =>
  o.total > 0 && (o.kind === "stopped" || o.kind === "unmatched");

export const hasProblem = (s?: Counted) => !!s?.outcomes.some(isProblem);

/** Where a record failed. The engine does not say which of several splits it
 * was, and a check of whole groups is no step of the pipeline. */
export const place = (stage: string | null, inside: string[] = []) =>
  stage === null ? "a split" : /^(__)?correlation_commit/.test(stage) ? "the check of whole groups" : [stage, ...inside].join(" › ");

export const unit = (kind: string, n: number) =>
  kind === "aggregate" ? (n === 1 ? "group" : "groups") : n === 1 ? "record" : "records";

/** What a record is called at every step, in each view. */
export const called = ({ of, kind, number }: From) => `${of}: ${unit(kind, 1)} ${count(number)}`;

/** What one row stands for when each thing in a list has one. */
export function sayUnfolded(rows: number, kept: number, name: string, { shown, total, kind }: { shown: number; total: number; kind: string }) {
  const from = `${count(rows)} ${rows === 1 ? "row" : "rows"} from the ${count(shown)} ${unit(kind, shown)}${shown < total ? " on this page" : ""}.`;
  return kept ? `${from} ${count(kept)} of them ${kept === 1 ? "is" : "are"} kept although nothing is in ${name}.` : from;
}

/** Where a row belongs, from the inside out. `own` is absent for one that has nothing at its level. */
export const belongs = (name: string, own: { at: number; of: number } | undefined, around: { name: string; at: number; label: string }[]) =>
  [own ? `${name} ${count(own.at)} of ${count(own.of)}` : `Nothing in ${name}`, ...around.map((a) => `in ${a.name} ${count(a.at)}${a.label && ` (${a.label})`}`)].join(", ");

export function share(n: number, of: number) {
  const p = (n / of) * 100;
  if (n && p < 0.1) return "less than 0.1%";
  if (n < of && p > 99.9) return "more than 99.9%";
  // A part never reads as all of them.
  const whole = p >= 10 && (n === of || p < 99.5);
  return whole || Number.isInteger(p) ? `${Math.round(p)}%` : `${p.toFixed(1)}%`;
}

export function show(cell: Cell): string {
  if (cell === null) return "empty";
  if (typeof cell === "string") return cell === "" ? "blank" : cell;
  if ("n" in cell) return cell.n;
  if ("b" in cell) return String(cell.b);
  if ("j" in cell) return cell.j;
  return "not set";
}

/** What kind of value it is, where two of them look the same. */
export const kindOfCell = (cell: Cell) =>
  cell === null || (typeof cell === "object" && "missing" in cell) ? "no value" : typeof cell === "string" ? "text" : "n" in cell ? "number" : "b" in cell ? "true or false" : "list or group";

export const isQuiet = (cell: Cell) =>
  cell === null || cell === "" || (typeof cell === "object" && "missing" in cell);

export const isDigits = (cell: Cell) => cell !== null && typeof cell === "object" && "n" in cell;

/** Every condition of a split, for its heading. */
export function sayRoute(stage: Stage, port: string) {
  const conditions = at(stage.config, "conditions");
  const source = string(conditions, port);
  if (!source) return "everything else";
  const rule = condition(source);
  return rule ? sayCondition(rule) : source;
}

/** What sets a journey apart, and where it leads. */
export type Told = {
  what: string;
  where: string;
  bad: boolean;
  /** Nothing is wrong with them, but they are held back. */
  held?: boolean;
  /** The step to look at. */
  at: string;
  /** The whole of it, for a number of records. */
  says: (n: number) => string;
};

export function tell(journeys: Journey[], stages: Counted[]): Told[] {
  const known = new Map(stages.map((s) => [s.name, s]));
  const steps = (j: Journey) =>
    j.way.flatMap(([name, key]) => {
      const stage = known.get(name);
      return stage ? [{ stage, outcome: stage.outcomes.find((o) => o.key === key) }] : [];
    });
  const lookups = stages.filter((s) => s.outcomes.some((o) => o.kind === "unmatched")).length;
  const starts = new Set(journeys.map((j) => j.start)).size;
  const all = journeys.map((j): Told => {
    const way = steps(j);
    const all = (kind: Outcome["kind"]) => way.filter((s) => s.outcome?.kind === kind);
    const [stops, misses, lefts, backs] = [all("stopped"), all("unmatched"), all("left_out"), all("held")];
    const names = (at: typeof way) => list([...new Set(at.map((s) => s.stage.name))]);
    const kind = known.get(j.start)?.kind ?? "source";
    const unclear = way.filter((s) => !s.outcome);
    const outputs = way.filter((s) => s.stage.kind === "sink" && s.outcome && !s.outcome.ends);
    const ends = [...outputs, ...unclear.filter((s) => s.stage.kind === "aggregate")].map((s) => s.stage.name);
    const lost = unclear.find((s) => s.stage.kind !== "aggregate");
    const to = ends.length ? `to ${list(ends.length > 3 ? [...ends.slice(0, 2), `${ends.length - 2} more`] : ends)}` : "";
    const from = starts > 1 ? `, from ${j.start}` : "";
    // A branch that cannot be followed further may lead to an output too.
    const on = [to, lost ? `not followed past ${lost.stage.name}` : ""].filter(Boolean).join(", ");
    const where = (on || "to no output") + from;
    const noun = (n: number) => `${count(n)} ${unit(kind, n)}${starts > 1 ? ` of ${j.start}` : ""}`;
    const moves = (n: number) => `${n === 1 ? "goes" : "go"} ${to || (lost ? `to ${lost.stage.name}` : "to no output")}`;
    const goes = (n: number) => `${noun(n)} ${moves(n)}`;
    const past = lost ? `, and cannot be followed past ${lost.stage.name}` : "";
    const also = (n: number) => (on ? `, but also ${moves(n)}${past}` : "");
    // Every problem is named, also beside another one or before a rule.
    const missed = misses.length ? `no match at ${names(misses)}` : "";
    const found = missed ? ` found ${missed} and` : "";
    if (stops.length) {
      const [{ outcome: o, stage: s }] = stops;
      const why = stops.length > 1 ? "" : rejection(o!.category, o!.field, s.kind === "source");
      const at = names(stops);
      return {
        what: [missed, `stopped at ${at}`].filter(Boolean).join(", "),
        where: ([why, on ? `but also ${on}` : ""].filter(Boolean).join(", ") || "for different reasons") + from,
        bad: true,
        at: s.name,
        says: (n) => `${noun(n)}${found} stopped at ${at}${why && `: ${why}`}${also(n)}`,
      };
    }
    if (backs.length) {
      const at = names(backs);
      return {
        what: [missed, "held back"].filter(Boolean).join(", "),
        where: (on ? `at ${at}, but also ${on}` : `at ${at}`) + from,
        bad: false,
        held: true,
        at: backs[0].stage.name,
        says: (n) => `${noun(n)}${found} ${n === 1 ? "is" : "are"} held back at ${at}${also(n)}, because another record of ${n === 1 ? "its" : "their"} correlation group failed`,
      };
    }
    if (lefts.length) {
      const at = names(lefts);
      const why = lefts.length > 1 ? "" : outcome(lefts[0].outcome!, lefts[0].stage.kind).replace(/^left out,? ?/, "");
      return {
        what: [missed, `left out at ${at}`].filter(Boolean).join(", "),
        where: on ? `but also ${where}` : (why || "to no output") + from,
        bad: !!missed,
        at: (misses[0] ?? lefts[0]).stage.name,
        says: (n) => `${noun(n)}${found} ${n === 1 ? "is" : "are"} left out at ${at}${also(n)}`,
      };
    }
    if (missed) return { what: lookups > 1 ? missed : "no match", where, bad: true, at: misses[0].stage.name, says: (n) => `${goes(n)} without a match at ${names(misses)}${past}` };
    const what = kind === "aggregate" ? "groups" : lookups && all("matched").length ? "matched" : j.sure ? "no problem" : "no known problem";
    return { what, where, bad: false, at: way.at(-1)?.stage.name ?? j.start, says: (n) => `${goes(n)}${j.sure && outputs.length ? " without a problem" : past}` };
  });
  // Two that end alike went through different parts of a split.
  return all.map((t, i) => {
    if (all.filter((o) => o.what === t.what && o.where === t.where).length < 2) return t;
    const parts = steps(journeys[i]).flatMap((s) => (s.outcome?.kind === "to" ? [s.outcome.port!] : []));
    return parts.length ? { ...t, where: `${t.where} through ${list(parts)}` } : t;
  });
}

/** What became of all records, in one sentence. `failed` is how many failed, where every
 * source has a correlation key that tells it. */
export function whole({ records, through, unmatched, lost, held = 0, stopped, clean }: Ends, stages: Counted[], failed?: number) {
  if (!records) return "No records were read";
  const noun = records === 1 ? "record" : "records";
  if (!through && !lost && records === 1 && clean) return "The record does not go through";
  if (through === records && clean) return records === 1 ? "The record goes through without a problem" : `All ${count(records)} records go through without a problem`;
  const at = (kind: Outcome["kind"]) => {
    const steps = stages.filter((s) => s.outcomes.some((o) => o.kind === kind && o.total > 0)).map((s) => s.name);
    return steps.length > 2 ? `${count(steps.length)} steps` : list(steps);
  };
  // A number of those that went through is enough only if no others missed.
  const misses = stages.flatMap((s) => s.outcomes).reduce((n, o) => n + (o.kind === "unmatched" ? o.total : 0), 0);
  // A group misses once for all of its records, so the two can agree by chance.
  // One that is only looked up is not what misses.
  const grouped = new Set<string>();
  for (let size = -1; size !== grouped.size; ) {
    size = grouped.size;
    for (const s of stages) if (s.kind === "aggregate" || s.inputs.some((i) => !i.lookup && grouped.has(i.stage))) grouped.add(s.name);
  }
  const missed = stages.some((s) => grouped.has(s.name) && s.outcomes.some((o) => o.kind === "unmatched" && o.total > 0));
  const without = !lost && misses === unmatched && !missed ? unmatched : 0;
  // What went wrong anywhere, also beside the records that went through.
  const wrong: string[] = [];
  if (stopped) wrong.push(held && failed ? `${count(failed)} failed` : at("stopped") ? `records stopped at ${at("stopped")}` : "records were rejected");
  if (held) wrong.push(`${count(held)} ${held === 1 ? "is" : "are"} held back`);
  if (!without && at("unmatched")) wrong.push(`${stopped && !held ? "" : "records "}found no match at ${at("unmatched")}`);
  const unsaid = stages.filter((s) => s.unsaid).map((s) => s.name);
  if (unsaid.length) wrong.push(`it is not known whether all found a match at ${unsaid.length > 2 ? `${count(unsaid.length)} steps` : list(unsaid)}`);
  if (!clean && !without && !wrong.length) wrong.push("it is not certain that nothing went wrong");
  const but = !wrong.length ? "" : held && failed ? `. ${list(wrong)}` : `, but ${wrong.join(" and ")}`;
  // Those that cannot be followed may have reached an output or not.
  if (lost) {
    const which = lost === records ? (records === 1 ? "it" : "they") : `${count(lost)} of them`;
    const said = `${count(records)} ${noun} ${records === 1 ? "was" : "were"} read, and ${which} cannot be followed to the end`;
    return wrong.length ? `${said}. ${wrong.join(" and ").replace(/^./, (c) => c.toUpperCase())}` : said;
  }
  const start = through === records ? count(records) : `${count(through)} of ${count(records)}`;
  const goes = `${start} ${noun} ${through === 1 || records === 1 ? "goes" : "go"} through`;
  if (without) return `${goes}${without === through ? " without a match" : `, ${count(without)} of them without a match`}${but}`;
  return goes + but;
}
