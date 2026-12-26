// Names to offer while the YAML is typed: fields in expressions and lists of
// fields, settings, and steps to read from. It goes by the lines above the
// cursor, because a file is seldom valid while someone writes in it.
import { kindOf } from "./faults";
import { TOTALS, following, nameable, reserved } from "./pipeline";
import type { Pipeline } from "./pipeline";
import { APART, BY_FIELD, CXL, FIELDS, GROUPS } from "./renames";
import { at, scalar } from "./yaml";
import { KINDS } from "./words";

export type Field = { name: string; type?: string };
export type Offer = { name: string; about?: string };
/** Where the word that is being typed starts, and what could stand there. */
export type Offers = { from: number; names: Offer[] };

type Place = { step?: string; /** Its position among the steps. */ index: number; kind?: string; keys: string[]; /** What stands there so far. */ value: string; /** The lines of a block of text above this one. */ above: string[]; block: boolean };

const KEY = /^([\w$-]+):(?:\s+(.*))?$/;
/** A line without its dashes, and how far in that starts. */
function part(line: string) {
  const lead = /^\s*(?:-\s+)*/.exec(line)![0];
  return { at: lead.length, dash: lead.includes("-"), rest: line.slice(lead.length) };
}

const last = (lines: string[], fits: (line: string, i: number) => boolean) => lines.reduce((found, l, i) => (fits(l, i) ? i : found), -1);

/** The part of a one-line list or group of settings that is being written. */
function within(text: string): { keys: string[]; value: string } | undefined {
  const open: { mark: string; key?: string }[] = [];
  let from = 0;
  let quote = "";
  for (let i = 0; i < text.length; i++) {
    const c = text[i];
    if (quote) {
      if (quote === '"' && c === "\\") i++;
      else if (c === quote) quote = "";
    } else if ((c === '"' || c === "'") && /[[{,:]\s*$/.test(text.slice(0, i))) quote = c;
    else if (c === "[" || c === "{") {
      open.push({ mark: c, key: KEY.exec(text.slice(from, i).trim())?.[1] });
      from = i + 1;
    } else if (c === "]" || c === "}") {
      open.pop();
      from = i + 1;
    } else if (c === ",") from = i + 1;
  }
  const keys = open.flatMap((o) => o.key ?? []);
  const rest = text.slice(from).trimStart();
  if (!open.length) return;
  if (open.at(-1)!.mark === "[") return { keys, value: rest };
  // Without a name before it, this is the name of a setting.
  const named = KEY.exec(rest);
  return named ? { keys: [...keys, named[1]], value: named[2] ?? "" } : undefined;
}

/** The settings that a place in the text is in, from the step inwards. */
function placed(before: string[]): Place | undefined {
  const start = last(before, (l) => /^nodes:\s*(#.*)?$/.test(l));
  if (start < 0 || before.slice(start + 1).some((l) => /^[^\s#-]/.test(l))) return;
  const depth = before.slice(start + 1).find((l) => /^\s*-\s/.test(l))?.indexOf("-");
  if (depth === undefined) return;
  const first = last(before, (l, i) => i > start && l[depth] === "-" && !l.slice(0, depth).trim());
  const item = before.slice(first);
  // A step on one line does not say in time what it is called.
  if (part(item[0]).rest.startsWith("{")) return;

  const line = part(item.at(-1)!);
  const inline = KEY.exec(line.rest);
  const keys: string[] = [];
  let value = inline ? (inline[2] ?? "") : line.rest;
  if (inline) keys.unshift(inline[1]);
  let column = line.at;
  let above: string[] = [];
  let block = false;
  for (let i = item.length - 2; i >= 0; i--) {
    const { at, rest } = part(item[i]);
    const key = at < column && KEY.exec(rest);
    if (!key) continue;
    if (!keys.length && /^[|>]/.test(key[2] ?? "")) {
      block = true;
      above = item.slice(i + 1, -1);
    }
    keys.unshift(key[1]);
    column = at;
  }
  // A word on a line of its own is the start of a setting, not a value.
  if (!inline && !block && !line.dash) return;
  if (!block && /^[[{]/.test(value)) {
    const inner = within(value);
    if (!inner) return;
    keys.push(...inner.keys);
    value = inner.value;
  }
  const own = part(item[0]).at;
  const says = (name: string) => item.map(part).find((p) => p.at === own && KEY.exec(p.rest)?.[1] === name)?.rest.slice(name.length + 1).trim().replace(/^(?:(["'])(.*?)\1|(.*?))(?:\s+#.*)?$/, "$2$3");
  const index = before.slice(start + 1, first).filter((l) => l[depth] === "-" && !l.slice(0, depth).trim()).length;
  return { step: says("name"), index, kind: says("type"), keys, value, above, block };
}

/** YAML reads some names as something else, such as no, without quotes. */
const plain = (name: string) => /^[A-Za-z_][\w-]*$/.test(name) && scalar(name) === name;

/** Whether something is typed between the brackets of a total. */
function totalled(lead: string) {
  const open: boolean[] = [];
  for (const [part, name] of lead.matchAll(/(?<![\w.$])([A-Za-z_]\w*)\s*\(|[()]/g)) {
    if (part === ")") open.pop();
    else open.push(TOTALS.has(name));
  }
  return open.includes(true);
}

/** Whether the name of a value in braces is typed, which is a new one. */
function keyed(lead: string) {
  const open: { mark: string; from: number }[] = [];
  let from = 0;
  for (let i = 0; i < lead.length; i++) {
    const c = lead[i];
    if ("([{".includes(c)) {
      open.push({ mark: c, from });
      from = i + 1;
    } else if (")]}".includes(c)) from = open.pop()?.from ?? 0;
    else if (c === ",") from = i + 1;
  }
  const last = open.at(-1);
  if (last?.mark !== "{") return false;
  // Braces also hold the choices of a match, and what is done for each value of a list.
  const before = lead.slice(0, Math.max(from, 0)).slice(last.from);
  if (/\bmatch\b[^{]*\{[^{}]*$/.test(before) || /^\s*emit\s+each\b[^{]*\{[^{}]*$/.test(lead.slice(0, from))) return false;
  return !lead.slice(from).includes(":");
}

/** Words that a value can follow. */
const JOINS = new Set(["and", "or", "not", "if", "then", "else", "in", "by", "match", "filter", "trace", "log", "explode"]);

/** Whether brackets of a statement are open at its end, apart from the braces
 * that hold other statements. */
function continues(statement: string) {
  let depth = 0;
  let each = /^\s*emit\s+each\b/.test(statement);
  for (const c of statement) {
    if (each && c === "{" && !depth) each = false;
    else if ("([{".includes(c)) depth++;
    else if (")]}".includes(c)) depth--;
  }
  return depth > 0;
}

/** Whether the braces around a name given at the start of `lines` are still
 * open at the end: those of an `emit each` for its own value, and for others
 * the ones they stand in. */
function reaches(lines: string, each: boolean) {
  let from = 0;
  if (each) {
    // A list or a call before them can have braces of its own.
    for (let depth = 0; from < lines.length && (depth || lines[from] !== "{"); from++) depth += "([".includes(lines[from]) ? 1 : ")]".includes(lines[from]) ? -1 : 0;
    if (from++ >= lines.length) return false;
  }
  let depth = 0;
  for (const c of lines.slice(from)) {
    if (c === "{") depth++;
    else if (c === "}" && --depth < 0) return false;
  }
  return true;
}

/** What could stand where the cursor is. `asked` is false while someone only
 * types, and then nothing is offered before the first letter. */
export function offers(before: string, pipeline: Pipeline, fieldsOf: (step: string) => Field[], asked: boolean): Offers | undefined {
  const place = placed(before.split("\n"));
  if (!place) return;
  const { keys, block } = place;
  const key = keys.at(-1)!;
  const step = pipeline.stages.find((s) => s.name === place.step);
  // Its kind can stand below the cursor.
  const kind = place.kind ?? step?.kind;
  const told = ({ name, type }: Field): Offer => ({ name, about: kindOf(type) });
  const answer = (word: string, names: Offer[], known: string[] = []): Offers | undefined =>
    // Enter goes on to the next line once a word is complete.
    (!asked && (reserved(word) || known.includes(word))) || (!word && !asked) || !names.length || (!asked && names.some((n) => n.name === word)) ? undefined : { from: before.length - word.length, names: [...new Map(names.map((n) => [n.name, n])).values()] };

  const whole = /^["']?([\w$.-]*)$/.exec(place.value)?.[1];
  if (keys[0] !== "config") {
    if (whole === undefined || block || !["input", "inputs", "body", "header"].includes(keys[0]) || keys.length > 2) return;
    // Its name can stand below the cursor too.
    const own = step ?? (place.step === undefined ? pipeline.stages.find((s) => s.index === place.index) : undefined);
    const after = new Set(own && following(pipeline, own.name).map((s) => s.name));
    const steps = pipeline.stages.filter((s) => s !== own && s.kind !== "sink" && !after.has(s.name) && plain(s.name));
    // The name of a split alone gives the branch called like the step that reads it.
    return answer(whole, steps.flatMap((s) => [...(s.kind === "route" ? [] : [s.name]), ...s.ports.filter(plain).map((p) => `${s.name}.${p}`)].map((name) => ({ name, about: KINDS[s.kind] }))), pipeline.stages.map((s) => s.name));
  }
  // Files have an order of their own, and a message is told at fixed times.
  if (!step || (kind === "source" && keys.some((k) => APART.has(k) || k === "files")) || (keys.includes("log") && key === "when")) return;
  const arriving = kind === "source" ? fieldsOf(step.name) : step.inputs.flatMap((i) => fieldsOf(i.stage));

  const parent = keys.length > 2 ? keys.at(-2)! : "";
  // The header and footer that an envelope writes are groups of settings.
  const framed = kind === "envelope" ? ["header", "footer"].find((k) => keys.lastIndexOf(k) === keys.length - 3) : undefined;
  if (CXL.has(key) || framed || (GROUPS.has(parent) && kind !== "envelope") || BY_FIELD.has(parent)) {
    const quote = !block && /^["']/.exec(place.value)?.[0];
    const typed = quote === '"' ? place.value.slice(1).replace(/\\(.)/g, (_, c) => (c === "n" ? "\n" : c === "t" ? " " : c)) : quote ? place.value.slice(1).replaceAll("''", "'") : place.value;
    // One line of YAML can hold several of the expression.
    const bare = (text: string) => text.replace(/"(?:[^"\\]|\\.)*"|'(?:[^'\\]|\\.)*'|#\d[^#]*#/g, "0");
    const lines = bare(typed).split("\n");
    const code = lines.pop()!;
    const word = /[\w$.]*$/.exec(code)![0];
    const lead = code.slice(0, code.length - word.length);
    // In a text, in a comment, in a number, or where a new name is given.
    if (/["'#]/.test(code) || /^[\d.]/.test(word) || /(^|[\s;{])(emit|let|each|use|as|for|fn)\s+$/.test(lead)) return;
    if (!asked && key === "cxl" && !lead.trim()) return;
    const names: Offer[] = [];
    // The statement that is being written, and what stands above it.
    const above = [...place.above.map((l) => bare(l).replace(/#.*$/, "")), ...lines].filter((l) => l.trim());
    const begins = (line: string) => /^\s*(emit|let|filter|distinct)\b/.test(line);
    const own = [lead];
    while (!begins(own[0]) && above.length) own.unshift(above.pop()!);
    const now = own.join("\n");
    // A word such as emit begins a line, unless brackets above are still open.
    if (key === "cxl" && !lead.trim() && !continues(now)) return;
    // After a value comes an operator, or the equals sign after a new name.
    const ended = /([\w$.]*[\w)\]}])\s+$/.exec(now)?.[1];
    if (ended && !JOINS.has(ended)) return;
    // Only a certain word, or a new name, can stand here.
    if (/^\s*distinct\s*$/.test(now) || keyed(now)) return;
    // Outside its totals a group has only the values that make it.
    const by = at(step.config, kind === "cull" ? "partition_by" : "group_by");
    const grouped = ((kind === "aggregate" && key === "cxl" && !/^\s*(let|filter)\b/.test(now)) || key === "drop_group_when" || framed === "footer") && !totalled(now);
    const repeats = /^\s*distinct\b/.test(now);
    // The engine reads no names given above beside a window.
    const windowed = !!at(step.config, "analytic_window");
    const fits = (f: Field) => nameable(f.name) && (!grouped || (by?.kind === "seq" && by.items.some((i) => i.value?.kind === "scalar" && i.value.value === f.name)));
    // A header is written before any record has come, and a look-up can only
    // tell its own names apart for repeats.
    if (framed === "header" || (kind === "combine" && repeats)) names.length = 0;
    else if (kind === "combine") for (const i of step.inputs) names.push(...fieldsOf(i.stage).filter(fits).map((f) => ({ ...told(f), name: `${i.role ?? i.stage}.${f.name}` })));
    else names.push(...arriving.filter(fits).map(told));
    // A name may be complete although it cannot be used here.
    const known = [...arriving.map((f) => f.name), ...[...now.matchAll(/\bfor\s+([A-Za-z_]\w*)/g)].map((m) => m[1])];
    above.forEach((line, i) => {
      const [, how, each] = /^\s*(let|emit(?:\s+each)?)\s+([A-Za-z_]\w*)\b/.exec(line) ?? [];
      if (!how) return;
      known.push(each);
      // The engine knows a field that is set here only in the next steps, and
      // what is named between the braces of a list only there.
      if (!grouped && !windowed && how !== "emit" && reaches([...above.slice(i), now].join("\n"), how !== "let")) names.push({ name: each, about: "set above" });
    });
    if (!grouped && !repeats && framed !== "footer") names.push(...pipeline.settings.filter((s) => nameable(s.name)).map((s) => ({ name: `$vars.${s.name}`, about: "setting" })));
    // After the dot of a value comes a function.
    const dot = word.lastIndexOf(".");
    return dot < 0 ? answer(word, names, known) : answer(word, names.filter((n) => n.name.startsWith(word.slice(0, dot + 1))));
  }
  // The order of a window is a list of settings.
  const mapped = kind === "sink" && (key === "exclude" || key === "mapping" || parent === "mapping");
  if (whole !== undefined && !block && ((FIELDS.has(key) && !(parent === "analytic_window" && key === "sort_by")) || mapped)) return answer(whole, arriving.filter((f) => plain(f.name)).map(told));
}
