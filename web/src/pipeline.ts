// What the browser knows about a pipeline from its text alone. The engine
// decides what a pipeline means. This only finds its parts, so that a stage
// can be listed, described and edited before, or without, a test run.
import { at, contentEnd, lineOf, pair, parse, stated, string, strings } from "./yaml";
import type { Mapping, Scalar, Sequence, Yaml } from "./yaml";

export type Input = {
  stage: string;
  /** The named output it reads, also where the text leaves the name out. */
  port?: string;
  /** The name a lookup gives this input in its expressions. */
  role?: string;
  /** The reference in the text, for rewiring. */
  at: Scalar;
};

export type Stage = {
  name: string;
  kind: string;
  /** Position in the authored list. */
  index: number;
  node: Mapping;
  config?: Mapping;
  /** It has settings, but in a form that cannot be read. */
  locked: boolean;
  inputs: Input[];
  /** It reads something this module cannot name, such as an alias. */
  hidden: boolean;
  /** For an input of shared steps, what the call hands them. */
  given?: string;
  /** Named outputs. Empty when the stage has a single unnamed one. */
  ports: string[];
  note?: string;
  from: number;
  to: number;
  firstLine: number;
  lastLine: number;
};

export type Setting = {
  name: string;
  type: string;
  value?: string;
  node: Mapping;
  /** Stages whose text reads it. */
  uses: string[];
};

export type Pipeline = {
  root: Mapping;
  list: Sequence;
  /** Every stage after the stages it reads, otherwise as authored. */
  stages: Stage[];
  settings: Setting[];
};

function reference(node: Yaml | null | undefined, role?: string): Input[] {
  if (node?.kind !== "scalar") return [];
  const dot = node.value.indexOf(".");
  return [
    dot < 0
      ? { stage: node.value, role, at: node }
      : { stage: node.value.slice(0, dot), port: node.value.slice(dot + 1), role, at: node },
  ];
}

/** Where a step says what it reads. The records of the first go on. */
const READS = ["input", "body", "inputs", "header", "trailer"];

function inputs(node: Mapping): Input[] {
  const found: Input[] = [];
  for (const key of READS) {
    const value = pair(node, key)?.value;
    if (value?.kind === "seq") found.push(...value.items.flatMap((i) => reference(i.value)));
    else if (value?.kind === "map")
      found.push(...value.pairs.flatMap((p) => reference(p.value, p.key)));
    else found.push(...reference(value));
  }
  return found;
}

function ports(kind: string, config?: Mapping): string[] {
  if (kind === "route") {
    const conditions = pair(config, "conditions")?.value;
    const names = conditions?.kind === "map" ? conditions.pairs.map((p) => p.key) : [];
    const rest = string(config, "default");
    return rest && !names.includes(rest) ? [...names, rest] : names;
  }
  if (kind === "cull") {
    const removed = string(config, "removed_to");
    return removed ? [removed] : [];
  }
  return [];
}

export function read(text: string): Pipeline | undefined {
  const root = parse(text);
  if (root?.kind !== "map") return;
  const list = at(root, "nodes");
  if (list?.kind !== "seq") return;
  const authored: Stage[] = [];
  for (const [index, item] of list.items.entries()) {
    const node = item.value;
    const name = string(node, "name");
    const kind = string(node, "type");
    if (node?.kind !== "map" || !name || !kind || authored.some((s) => s.name === name)) return;
    const config = pair(node, "config")?.value;
    const map = config?.kind === "map" ? config : undefined;
    const to = contentEnd(text, item);
    authored.push({
      name,
      kind,
      index,
      node,
      config: map,
      locked: !!config && !map,
      inputs: inputs(node),
      hidden: READS.some((key) => {
        const value = pair(node, key)?.value;
        const parts = value?.kind === "seq" ? value.items : value?.kind === "map" ? value.pairs : [{ value }];
        return parts.some((p) => p.value?.kind === "other");
      }),
      ports: ports(kind, map),
      note: string(node, "description"),
      from: item.from,
      to,
      firstLine: lineOf(text, item.from),
      lastLine: lineOf(text, to),
    });
  }
  // The engine lets a step read a split by its bare name, and gives it the
  // branch that has the step's own name. Any other name stands for the rest.
  for (const s of authored)
    for (const input of s.inputs) {
      const from = authored.find((a) => a.name === input.stage);
      const named = input.port ?? s.name;
      if (from) input.port = from.ports.includes(named) ? named : undefined;
    }
  const stages: Stage[] = [];
  const waiting = [...authored];
  while (waiting.length) {
    const next = waiting.findIndex((s) =>
      s.inputs.every((i) => !waiting.some((w) => w !== s && w.name === i.stage)),
    );
    // A loop is an error the engine reports. Keep listing its stages.
    stages.push(...waiting.splice(Math.max(next, 0), 1));
  }
  const vars = at(root, "pipeline", "vars");
  const settings = (vars?.kind === "map" ? vars.pairs : []).flatMap((p): Setting[] => {
    if (p.value?.kind !== "map") return [];
    const word = new RegExp(`\\$vars\\.${p.key.replace(/\W/g, "\\$&")}(?!\\w)`);
    return [
      {
        name: p.key,
        type: string(p.value, "type") ?? "",
        value: string(p.value, "default"),
        node: p.value,
        uses: stages.filter((s) => word.test(text.slice(s.from, s.to))).map((s) => s.name),
      },
    ];
  });
  return { root, list, stages, settings };
}

export type Shared = Pipeline & {
  /** The outputs, each with the step whose records it hands on. */
  gives: [string, string][];
};

/** The text of shared steps as a pipeline of its own, in which the inputs are
 * the first steps. `given` tells what the call hands to each. */
export function readShared(text: string, given: Yaml | null | undefined): Shared | undefined {
  const pipeline = read(text);
  const ports = at(pipeline?.root, "_compose", "inputs");
  if (!pipeline || ports?.kind !== "map") return;
  const line = (at: number) => lineOf(text, at);
  const first = ports.pairs.map((p): Stage => {
    const to = p.value ? contentEnd(text, p.value) : p.from + p.key.length;
    const from = string(given, p.key);
    return { name: p.key, kind: "source", index: -1, node: ports, locked: false, inputs: [], hidden: false, given: from ?? "", ports: [], from: p.from, to, firstLine: line(p.from), lastLine: line(to) };
  });
  const outputs = at(pipeline.root, "_compose", "outputs");
  const gives = outputs?.kind === "map" ? outputs.pairs.flatMap((p): [string, string][] => (p.value?.kind === "scalar" ? [[p.key, p.value.value]] : [])) : [];
  return { ...pipeline, stages: [...first, ...pipeline.stages], gives };
}

/** Whether a text has no steps at all, rather than steps that `read` cannot
 * make out. */
export function stepless(text: string) {
  if (!text.replace(/^\s*#.*$/gm, "").trim()) return true;
  const root = parse(text);
  if (root?.kind !== "map") return false;
  const list = pair(root, "nodes")?.value;
  return !list || (list.kind === "seq" && !list.items.length);
}

export function following(pipeline: Pipeline, name: string): Stage[] {
  const reached = new Set([name]);
  return pipeline.stages.filter((s) => {
    if (!s.inputs.some((i) => reached.has(i.stage))) return false;
    reached.add(s.name);
    return true;
  });
}

/** What a node says, however it is laid out. */
function said(text: string, node?: Yaml | null): unknown {
  if (!node) return null;
  if (node.kind === "map") return { map: node.pairs.map((p) => [p.key, said(text, p.value)]) };
  if (node.kind === "seq") return { list: node.items.map((i) => said(text, i.value)) };
  // Without quotes, a value can be a number or a truth value.
  if (node.kind === "scalar") return [node.value, node.style === "plain" && /^([-+]?\.?\d.*|[-+]?\.(inf|nan)|true|false|null|~)?$/i.test(node.value)];
  return { other: text.slice(node.from, node.to) };
}

/** The step that decides what an output writes if it leaves out the fields
 * that no step sets, and the fields it sets. The engine goes by one step only,
 * the last one before the output. If that step sets no field, or is of a kind
 * that hands on a whole new record, every field that arrives is written.
 * Undefined fields are fields that the text does not tell. */
export function sets(pipeline: Pipeline, output: Stage): { step?: Stage; fields?: string[] } {
  let step: Stage | undefined = output;
  do step = step.hidden || step.inputs.length > 1 ? undefined : pipeline.stages.find((s) => s.name === step?.inputs[0]?.stage);
  while (step?.kind === "route");
  if (!step || step.kind === "composition" || (step.kind === "transform" && unread(step))) return { step };
  const cxl = step.kind === "transform" ? (string(step.config, "cxl") ?? "") : "";
  const fields = statements(cxl).flatMap((s) => (s.word === "emit" && s.name && !s.name.startsWith("$") ? [s.name] : []));
  return { step, fields: [...new Set(fields)] };
}

/** Outputs that can write the same records in another way than before. */
export function rewritten(before: string, after: string): string[] {
  const settings = (text: string) => {
    const pipeline = read(text);
    const outputs = pipeline?.stages.filter((s) => s.kind === "sink") ?? [];
    return new Map(
      outputs.map((s) => {
        // The step before such an output can change what it writes.
        const { step, fields } = stated(s.config, "true", "include_unmapped") === "false" && !at(s.config, "mapping") ? sets(pipeline!, s) : {};
        return [s.name, JSON.stringify([said(text, s.config), (fields && [...fields].sort()) ?? (step && said(text, step.node))])];
      }),
    );
  };
  const old = settings(before);
  // What an alias stands for is written somewhere else in the file.
  return [...settings(after)].filter(([name, now]) => old.has(name) && (old.get(name) !== now || (before !== after && now.includes('{"other":')))).map(([name]) => name);
}

/** Statements of an expression block, each with the lines it covers. */
export type Statement = {
  word: string;
  name?: string;
  body: string;
  from: number;
  to: number;
};

const WORDS = /^(emit|filter|distinct|let|trace|use|log|explode)\b/;

/** Whether a line holds more than one statement, or one inside another. The
 * engine allows it. Changing one of them by its lines would change the other. */
export function crowded(cxl: string) {
  const plain = cxl.replace(new RegExp(String.raw`${TEXT}|#\d[^#\n]*#|#[^\n]*`, "g"), (all) => (/^#(?!\d.*#$)/.test(all) ? "" : '""'));
  let open = 0;
  return plain.split("\n").some((line) => {
    if (/\S.*(?<![\w.$])(emit|filter|distinct|let|trace|use)\b|^\s+(emit|filter|distinct|let|trace|use)\b/.test(line)) return true;
    // A block does not have to be indented.
    if (open > 0 && WORDS.test(line)) return true;
    open += (line.match(/[{([]/g)?.length ?? 0) - (line.match(/[})\]]/g)?.length ?? 0);
    return false;
  });
}

/** None when they cannot be told apart by their lines. */
export function statements(cxl: string): Statement[] {
  if (crowded(cxl)) return [];
  const found: Statement[] = [];
  const lines = cxl.split("\n");
  for (const [line, raw] of lines.entries()) {
    const word = raw.match(WORDS)?.[1];
    if (word) found.push({ word, body: raw.slice(word.length).trim(), from: line, to: line + 1 });
    else if (raw.trim() && !raw.trimStart().startsWith("#") && found.length) {
      // Comments between its lines are part of a statement. Later ones are not.
      const last = found.at(-1)!;
      last.body += "\n" + lines.slice(last.to, line + 1).join("\n").trimEnd();
      last.to = line + 1;
    }
  }
  for (const s of found) {
    const named = s.word === "emit" || s.word === "let" ? s.body.match(/^([\w$.]+)\s*=(?!=)\s*/) : null;
    if (named) {
      s.name = named[1];
      s.body = s.body.slice(named[0].length);
    }
  }
  return found;
}

/** The input whose records continue through a lookup. */
export function driver(stage: Stage) {
  const named = string(stage.config, "drive");
  return stage.inputs.find((i) => i.role === named) ?? stage.inputs[0];
}

/** What a lookup compares: a field of the records that go on, and one of the
 * records it looks in. Undefined for a rule that is not of that form. */
export function lookedUp(stage: Stage) {
  if (stage.kind !== "combine") return;
  const role = driver(stage)?.role;
  const pairs = matches(string(stage.config, "where") ?? "")?.map((pair) => pair.map((side) => side.split(".")));
  // A comparison within the records that go on looks nowhere.
  if (pairs?.some(([a, b]) => a[0] === b[0])) return;
  const known = pairs?.map(([a, b]) => (a[0] === role ? { field: a[1], from: b[0], key: b[1] } : b[0] === role ? { field: b[1], from: a[0], key: a[1] } : undefined));
  if (!known?.length || known.some((k) => !k)) return;
  // Another branch of a split can have what this one has not.
  return known.map((k) => {
    const input = stage.inputs.find((i) => i.role === k!.from);
    return { ...k!, from: input ? [input.stage, input.port].filter(Boolean).join(".") : k!.from };
  });
}

/** The sources whose files a stage still keeps apart in what it hands on. */
function origins(pipeline: Pipeline, name: string): Stage[] {
  const stage = pipeline.stages.find((s) => s.name === name);
  if (!stage) return [];
  if (stage.kind === "source") return [stage];
  // The engine puts the records of all files together here.
  const mixes = ["aggregate", "reshape", "composition"].includes(stage.kind) || (stage.kind === "envelope" && string(stage.config, "strategy") === "concat");
  if (mixes) return [];
  const one = stage.kind === "combine" ? driver(stage) : stage.kind === "envelope" ? stage.inputs[0] : undefined;
  return (one ? [one] : stage.inputs).flatMap((i) => origins(pipeline, i.stage));
}

/** Whether a grouping of these inputs makes groups for each file apart, so
 * that one value can have several. The engine does that unless the grouping
 * leaves out a field that ties records together. */
export function apart(pipeline: Pipeline, inputs: { stage: string }[], by: string[]) {
  const from = [...new Set(inputs.flatMap((i) => origins(pipeline, i.stage)))];
  const many = from.length > 1 || from.some((s) => ["paths", "glob", "regex"].some((key) => at(s.config, key)));
  const tied = from.flatMap((s) => string(s.config, "correlation_key") ?? strings(s.config, "correlation_key"));
  return many && tied.every((field) => by.includes(field));
}

/** Whether a stage has an expression that `statements` cannot take apart. */
export function unread(stage: Stage) {
  const cxl = string(stage.config, "cxl");
  return stage.locked || (!!at(stage.config, "cxl") && (cxl === undefined || crowded(cxl)));
}

export function setStatement(cxl: string, s: Statement, next: string | null) {
  const lines = cxl.split("\n");
  // Spaces at the end are not part of what is edited, so they stay.
  const end = /\s*$/.exec(lines[s.to - 1])![0];
  lines.splice(s.from, s.to - s.from, ...(next === null ? [] : (next + end).split("\n")));
  return lines.join("\n");
}

/** Give a statement another name and leave the rest as it is written. */
export function rename(cxl: string, s: Statement, name: string) {
  // The name comes first after the word, and can be a part of that word.
  const lines = cxl.split("\n");
  const start = lines.slice(0, s.from).join("\n").length + (s.from && 1);
  const at = cxl.indexOf(s.name!, start + s.word.length);
  return cxl.slice(0, at) + name + cxl.slice(at + s.name!.length);
}

/** Whether an expression can name a field. The engine has no way to write
 * a name with a space or a dot in it, or one of its own words. */
export const nameable = (name: string) => /^(?!_$)[A-Za-z_]\w*$/.test(name) && !reserved(name);

/** The functions that work out a value for a whole group. */
export const TOTALS = new Set(["sum", "count", "avg", "min", "max", "collect", "weighted_avg"]);

/** Words that mean something else in an expression. */
const RESERVED = new Set("let emit if then else and or not match use as fn trace null true false now it filter distinct by for in".split(" "));
export const reserved = (name: string) => RESERVED.has(name);

export type Test = { field: string; op: string; value: string; text: boolean; date?: boolean; decimal?: boolean; gaps?: boolean };
export type Condition = { tests: Test[]; join: "and" | "or" };

export const TEXT = String.raw`"(?:[^"\\]|\\.)*"|'(?:[^'\\]|\\.)*'`;
const TEST = new RegExp(
  String.raw`^\s*([A-Za-z_][\w.]*?)(?:\s*(==|!=|>=|<=|>|<)\s*("-?\d+(?:\.\d+)?"\.to_decimal\(\)|${TEXT}|-?\d+(?:\.\d+)?|#\d{4}-\d{2}-\d{2}#|true|false|\$vars\.\w+)|\.(contains|starts_with)\((${TEXT})\)|\.(is_null|is_empty)\(\))\s*`,
);
const JOIN = /^(?:(and|or)\b\s*|$)/;
// Without a value there is nothing to compare, and the engine wants a yes or no.
const GAPS = /^\?\?\s*false\s*\)\s*/;

// The engine knows these escapes and keeps the backslash of any other.
const ESCAPES: { [c: string]: string } = { n: "\n", t: "\t", r: "\r", "\\": "\\", '"': '"', "'": "'" };
const bare = (raw: string) => raw.slice(1, -1).replace(/\\(.)/g, (all, c) => ESCAPES[c] ?? all);
const quoted = (value: string) =>
  `"${value.replace(/[\\"\n\t\r]/g, (c) => ({ "\n": "\\n", "\t": "\\t", "\r": "\\r" })[c] ?? `\\${c}`)}"`;

/** A condition made only of comparisons, or undefined for anything else. */
export function condition(source: string): Condition | undefined {
  const tests: Test[] = [];
  const joins = new Set<string>();
  let rest = source.trim();
  while (rest) {
    const open = /^\s*\(/.exec(rest);
    const m = TEST.exec(open ? rest.slice(open[0].length) : rest);
    if (!m) return;
    rest = rest.slice((open?.[0].length ?? 0) + m[0].length);
    const gaps = open && GAPS.exec(rest);
    if (open && !gaps) return;
    if (gaps) rest = rest.slice(gaps[0].length);
    const join = JOIN.exec(rest);
    if (!join) return;
    const raw = m[3] ?? m[5] ?? "";
    const decimal = raw.endsWith(".to_decimal()");
    const text = /^["']/.test(raw) && !decimal;
    const date = raw.startsWith("#");
    tests.push({
      field: m[1],
      op: m[2] ?? m[4] ?? m[6],
      value: text ? bare(raw) : date ? raw.slice(1, -1) : decimal ? raw.split('"')[1] : raw,
      text,
      ...(date && { date }),
      ...(decimal && { decimal }),
      ...(gaps && { gaps: true }),
    });
    rest = rest.slice(join[0].length);
    if (join[1]) joins.add(join[1]);
    // A trailing "and" has nothing after it.
    if (join[1] && !rest) return;
  }
  if (!tests.length || joins.size > 1) return;
  return { tests, join: joins.has("or") ? "or" : "and" };
}

export function expression({ tests, join }: Condition) {
  return tests
    .map(({ field, op, value, text, date, decimal, gaps }) => {
      if (op === "is_null" || op === "is_empty") return `${field}.${op}()`;
      const written = text ? quoted(value) : date ? `#${value}#` : decimal ? `"${value}".to_decimal()` : value;
      const test = op === "contains" || op === "starts_with" ? `${field}.${op}(${written})` : `${field} ${op} ${written}`;
      return gaps ? `(${test} ?? false)` : test;
    })
    .join(` ${join} `);
}

const NUMERIC = /^(int|integer|float|number|numeric|decimal)$/i;
export const isNumber = (type?: string) => !!type && NUMERIC.test(type.replace(/\?$/, ""));

export const isDate = (type?: string) => /^date\??$/i.test(type ?? "");
export const DATE = /^\d{4}-(0[1-9]|1[0-2])-(0[1-9]|[12]\d|3[01])$/;

const NUMBER = /^-?\d+(\.\d+)?$/;
const TRUTH = /^(true|false)$/;

/** What a value could be besides text, where its field's type does not settle it. */
export function besides(value: string, type?: string) {
  if (isNumber(type) || isDate(type) || /^(string|bool)/i.test(type ?? "")) return;
  value = value.trim();
  return NUMBER.test(value) ? "a number" : TRUTH.test(value) ? "true or false" : DATE.test(value) ? "a date" : undefined;
}

/** Write a value the way its field's type needs it. */
export function typed({ gaps: had, ...test }: Test, type?: string): Test {
  // The engine compares an empty value only with == and !=.
  const gaps = !["==", "!=", "is_null", "is_empty"].includes(test.op) && (type ? type.endsWith("?") : had);
  return { ...valued(test, type), ...(gaps && { gaps }) };
}

function valued({ date: _, decimal, ...test }: Test, type?: string): Test {
  const value = test.value.trim();
  if (test.op === "contains" || test.op === "starts_with") return { ...test, text: true };
  if (value.startsWith("$vars.")) return { ...test, value, text: false };
  // Without a type that settles it, text stays text and anything else does not become it.
  const loose = !test.text && !!besides(value, type);
  if (DATE.test(value) && (isDate(type) || loose)) return { ...test, value, text: false, date: true };
  if (NUMBER.test(value) && (isNumber(type) || loose)) {
    // The engine does not compare a decimal with a plain number that has a fraction.
    const exact = value.includes(".") && (type ? /^decimal\??$/i.test(type) : decimal);
    return { ...test, value, text: false, ...(exact && { decimal: true }) };
  }
  if (TRUTH.test(value) && (/^bool/i.test(type ?? "") || loose)) return { ...test, value, text: false };
  return { ...test, text: true };
}

/** A division of a whole-number field by a whole number, which the engine cuts
 * to a whole number, written so that it keeps the decimals. */
export function uncut(source: string, fields: { name: string; type?: string }[]) {
  const whole = (name: string) => /^(int|integer)\??$/i.test(fields.find((f) => f.name === name)?.type ?? "");
  const code = source.replace(new RegExp(TEXT, "g"), '""');
  const cut = (name: string) => /^\d+$/.test(name) || whole(name);
  // What is multiplied before it counts too: one decimal there keeps the rest.
  for (const [, before, a, b] of code.matchAll(/(?<![\w.]|[*/%]\s*)((?:[\w.]+\s*[*/%]\s*)*?)(\w+)\s*\/\s*(\w+)(?![\w.(])/g)) {
    if (!cut(a) || !cut(b) || !before.split(/[*/%]/).every((x) => !x.trim() || cut(x.trim()))) continue;
    if (whole(a)) return `${a}.to_float() / ${b}`;
    const field = before.match(/[A-Za-z_]\w*/)?.[0];
    if (field) return `${before.replace(field, `${field}.to_float()`)}${a} / ${b}`;
  }
}

/** The files that a run of the pipeline replaces, as far as their names tell. */
export function replaced(pipeline: Pipeline): string[] {
  const errors = at(pipeline.root, "error_handling", "dlq");
  const each = at(errors, "per_source");
  return [
    ...pipeline.stages.filter((s) => s.kind === "sink").map((s) => string(s.config, "path")),
    string(errors, "path"),
    ...(each?.kind === "map" ? each.pairs.map((p) => string(p.value, "path")) : []),
  ].filter((path) => path !== undefined);
}

const plainPath = (path: string) => path.replace(/^(\.\/)+/, "").toLowerCase();
/** Whether both name the same file, also on a disk that ignores capitals. */
export const sameFile = (a: string, b: string) => plainPath(a) === plainPath(b);

/** `a.x == b.x` pairs of a lookup, or undefined for any other rule. */
export function matches(where: string) {
  const found: [string, string][] = [];
  for (const part of where.split(/\s+and\s+/)) {
    const m = /^\s*([A-Za-z_]\w*\.\w+)\s*==\s*([A-Za-z_]\w*\.\w+)\s*$/.exec(part);
    if (!m) return;
    found.push([m[1], m[2]]);
  }
  return found;
}
