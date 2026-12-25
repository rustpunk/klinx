// Names to offer while the YAML is typed: fields in expressions and lists of
// fields, settings, and steps to read from. It goes by the lines above the
// cursor, because a file is seldom valid while someone writes in it.
import { kindOf } from "./faults";
import { following } from "./pipeline";
import type { Pipeline } from "./pipeline";
import { APART, BY_FIELD, CXL, FIELDS, GROUPS } from "./renames";
import { KINDS } from "./words";

export type Field = { name: string; type?: string };
export type Offer = { name: string; about?: string };
/** Where the word that is being typed starts, and what could stand there. */
export type Offers = { from: number; names: Offer[] };

type Place = { step?: string; kind?: string; keys: string[]; /** What stands there so far. */ value: string; /** The lines of a block of text above this one. */ above: string[]; block: boolean };

const KEY = /^([\w$-]+):(?:\s+(.*))?$/;
/** A line without its dashes, and how far in that starts. */
function part(line: string) {
  const lead = /^\s*(?:-\s+)*/.exec(line)![0];
  return { at: lead.length, dash: lead.includes("-"), rest: line.slice(lead.length) };
}

const last = (lines: string[], fits: (line: string, i: number) => boolean) => lines.reduce((found, l, i) => (fits(l, i) ? i : found), -1);

/** The settings that a place in the text is in, from the step inwards. */
function placed(before: string[]): Place | undefined {
  const start = last(before, (l) => /^nodes:\s*$/.test(l));
  if (start < 0 || before.slice(start + 1).some((l) => /^[^\s#-]/.test(l))) return;
  const depth = before.slice(start + 1).find((l) => /^\s*-\s/.test(l))?.indexOf("-");
  if (depth === undefined) return;
  const first = last(before, (l, i) => i > start && l[depth] === "-" && !l.slice(0, depth).trim());
  const item = before.slice(first);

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
    value = value.slice(Math.max(...["[", "{", ","].map((c) => value.lastIndexOf(c))) + 1).trimStart();
    const inner = KEY.exec(value);
    if (inner) {
      keys.push(inner[1]);
      value = inner[2] ?? "";
    }
  }
  const own = part(item[0]).at;
  const says = (name: string) => item.map(part).find((p) => p.at === own && KEY.exec(p.rest)?.[1] === name)?.rest.slice(name.length + 1).trim().replace(/^(["'])(.*)\1$/, "$2");
  return { step: says("name"), kind: says("type"), keys, value, above, block };
}

const plain = (name: string) => /^[A-Za-z_][\w-]*$/.test(name);
const readable = (name: string) => /^[A-Za-z_]\w*$/.test(name);

/** What could stand where the cursor is. `asked` is false while someone only
 * types, and then nothing is offered before the first letter. */
export function offers(before: string, pipeline: Pipeline, fieldsOf: (step: string) => Field[], asked: boolean): Offers | undefined {
  const place = placed(before.split("\n"));
  if (!place) return;
  const { keys, kind, block } = place;
  const key = keys.at(-1)!;
  const step = pipeline.stages.find((s) => s.name === place.step);
  const told = ({ name, type }: Field): Offer => ({ name, about: kindOf(type) });
  const answer = (word: string, names: Offer[]): Offers | undefined =>
    // Enter goes on to the next line once a name is complete.
    (!word && !asked) || !names.length || (!asked && names.some((n) => n.name === word)) ? undefined : { from: before.length - word.length, names: [...new Map(names.map((n) => [n.name, n])).values()] };

  const whole = /^["']?([\w$.-]*)$/.exec(place.value)?.[1];
  if (keys[0] !== "config") {
    if (whole === undefined || block || !["input", "inputs", "body", "header", "trailer"].includes(keys[0]) || keys.length > 2) return;
    const after = new Set(step && following(pipeline, step.name).map((s) => s.name));
    const steps = pipeline.stages.filter((s) => s !== step && s.kind !== "sink" && !after.has(s.name) && plain(s.name));
    return answer(whole, steps.flatMap((s) => [...(s.kind === "route" ? [] : [s.name]), ...s.ports.filter(plain).map((p) => `${s.name}.${p}`)].map((name) => ({ name, about: KINDS[s.kind] }))));
  }
  if (!step || (kind === "source" && keys.some((k) => APART.has(k)))) return;
  const arriving = kind === "source" ? fieldsOf(step.name) : step.inputs.flatMap((i) => fieldsOf(i.stage));

  const parent = keys.length > 2 ? keys.at(-2)! : "";
  if (CXL.has(key) || GROUPS.has(parent) || BY_FIELD.has(parent)) {
    const quote = !block && /^["']/.exec(place.value)?.[0];
    const typed = quote === '"' ? place.value.slice(1).replace(/\\(.)/g, "$1") : quote ? place.value.slice(1).replaceAll("''", "'") : place.value;
    const code = typed.replace(/"(?:[^"\\]|\\.)*"|'(?:[^'\\]|\\.)*'|#\d[^#]*#/g, " ");
    const word = /[\w$.]*$/.exec(code)![0];
    const lead = code.slice(0, code.length - word.length);
    // In a text, in a comment, in a number, or where a new name is given.
    if (/["'#]/.test(code) || /^[\d.]/.test(word) || /(^|[\s;{])(emit|let)\s+$/.test(lead)) return;
    if (!asked && key === "cxl" && !lead.trim()) return;
    const names: Offer[] = [];
    if (kind === "combine") for (const i of step.inputs) names.push(...fieldsOf(i.stage).filter((f) => readable(f.name)).map((f) => ({ ...told(f), name: `${i.role ?? i.stage}.${f.name}` })));
    else names.push(...arriving.filter((f) => readable(f.name)).map(told));
    if (kind === "transform")
      for (const line of place.above) {
        const set = /^\s*(?:emit|let)\s+([A-Za-z_]\w*)\s*=/.exec(line)?.[1];
        if (set) names.push({ name: set, about: "set above" });
      }
    names.push(...pipeline.settings.map((s) => ({ name: `$vars.${s.name}`, about: "setting" })));
    // After the dot of a value comes a function.
    const dot = word.lastIndexOf(".");
    return dot < 0 ? answer(word, names) : answer(word, names.filter((n) => n.name.startsWith(word.slice(0, dot + 1))));
  }
  const mapped = kind === "sink" && (key === "exclude" || key === "mapping" || parent === "mapping");
  if (whole !== undefined && !block && (FIELDS.has(key) || mapped)) return answer(whole, arriving.filter((f) => plain(f.name)).map(told));
}
