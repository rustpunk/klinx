import { count, list, reason, rejection } from "./words";
import type { Counted } from "./api";
import type { Pipeline, Stage } from "./pipeline";
import { APART, BY_FIELD, CXL, GROUPS } from "./renames";
import type { Scalar, Yaml } from "./yaml";

const TYPES: { [type: string]: string } = {
  String: "text",
  Int: "a whole number",
  Float: "a number",
  Decimal: "a number",
  Numeric: "a number",
  Date: "a date",
  DateTime: "a time",
  Bool: "true or false",
  Array: "a list",
  Map: "a group of values",
};

/** How many letters differ between two words. */
function apart(a: string, b: string) {
  let row = Array.from({ length: b.length + 1 }, (_, i) => i);
  for (let i = 1; i <= a.length; i++) {
    const next = [i];
    for (let j = 1; j <= b.length; j++) next.push(Math.min(row[j] + 1, next[j - 1] + 1, row[j - 1] + (a[i - 1] === b[j - 1] ? 0 : 1)));
    row = next;
  }
  return row[b.length];
}

/** The name that was probably meant. */
export function meant(name: string, names: string[]) {
  const near = names.filter((n) => n !== name).map((n) => [apart(name.toLowerCase(), n.toLowerCase()), n] as const).sort((a, b) => a[0] - b[0])[0];
  return near && near[0] <= Math.min(3, name.length / 2) ? near[1] : undefined;
}

/** A type in plain words, as the engine or a list of fields names it. */
export function kindOf(type?: string) {
  const bare = type?.replace(/^Nullable\((.*)\)$|\?$/, "$1").replace(/_/g, "").toLowerCase();
  return bare && Object.entries(TYPES).find(([name]) => name.toLowerCase() === bare)?.[1];
}

export type Fault = {
  step?: string;
  says: string;
  /** The engine reads no further in the step, and cannot tell its fields. */
  first?: boolean;
  /** Names that it is about, as they are written in the step. */
  names?: string[];
  /** The engine does not say which use of the name it means. */
  any?: boolean;
  /** They are steps that it reads from, not fields. */
  steps?: boolean;
  /** They do not arrive at the step. */
  missing?: boolean;
};

/** The steps whose fields the engine cannot tell, each with the wrong step that
 * is the reason. A split and an envelope hand on what arrives even when they
 * are wrong, a source has the fields it lists, and a merge those of its first
 * input. `inside` names the shared steps that have a fault in their own file. */
export function untold(pipeline: Pipeline, faults: Fault[], inside: string[] = []): Map<string, string> {
  const wrong = new Set([...inside, ...faults.flatMap((f) => (f.first && f.step ? [f.step] : []))]);
  const lost = new Map<string, string>();
  for (const s of pipeline.stages) {
    const read = s.kind === "merge" || s.kind === "envelope" ? s.inputs.slice(0, 1) : s.inputs;
    const above = read.map((i) => lost.get(i.stage)).find(Boolean);
    const cause = above ?? (wrong.has(s.name) && !["source", "route", "envelope"].includes(s.kind) ? s.name : undefined);
    if (cause) lost.set(s.name, cause);
  }
  return lost;
}

/** The step to put right before it is known whether a field is really missing. */
export function waits({ names, missing }: Fault, stage: Stage, lost: Map<string, string>): string | undefined {
  if (!missing || !names) return;
  // A look-up says which of its inputs should have the field.
  const roles = names.map((n) => (n.includes(".") ? n.slice(0, n.indexOf(".")) : undefined));
  return stage.inputs.filter((i) => roles.some((r) => r === undefined || r === i.role)).map((i) => lost.get(i.stage)).find(Boolean);
}

/** The expressions of a step. A setting or a branch can have the name of a
 * field, and fixed words such as "first" can too. */
const expressions = (node: Yaml | null | undefined, inside = false): Scalar[] =>
  node?.kind === "scalar" ? (inside ? [node] : [])
  : node?.kind === "seq" ? node.items.flatMap((i) => expressions(i.value, inside))
  : node?.kind === "map" ? node.pairs.flatMap((p) => (inside ? expressions(p.value, true) : p.key === "log" || p.key === "files" || APART.has(p.key) ? [] : expressions(p.value, CXL.has(p.key) || GROUPS.has(p.key) || BY_FIELD.has(p.key))))
  : [];

/** Where a step uses the name that a fault is about, rather than where it
 * gives that name to a field, or mentions it in a note. */
export function namedAt(text: string, stage: Stage, { names, steps, any }: Fault): number | undefined {
  if (!names?.length) return;
  if (steps) return stage.inputs.find((i) => i.stage === names[0] || i.stage === names[0].split(".")[0])?.at.from;
  // Texts and comments keep their length, so that places stay the same.
  const blank = (part: string) => " ".repeat(part.length);
  const word = new RegExp(`(?<![\\w.$])${names[0].replace(/[^\w]/g, "\\$&")}(?!\\w)`, "g");
  let unclear = false;
  const all = expressions(stage.config).flatMap(({ from, to, style }) => {
    // Quotes around all of it are those of the YAML.
    const quote = style === "quoted" ? text[from] : "";
    const texts = quote === '"' ? /'[^'\n]*'|\\"(?:[^"\\\n]|\\[^"\n])*\\"/g : quote ? /"[^"\n]*"|''[^'\n]*''/g : /"(?:[^"\\\n]|\\.)*"|'(?:[^'\\\n]|\\.)*'/g;
    const code = text.slice(from, to).replace(texts, blank).replace(/#\d[^#\n]*#|(?<!\S)#.*$/gm, blank);
    // A value of a list has its name only inside its brackets. What stands
    // there is right, and which of several other uses is meant is not known.
    const bound = new RegExp(`(?:^|[\\s;{(\\[])(?:emit\\s+each|let|for)\\s+$`);
    const given = [...code.matchAll(word)].some((m) => bound.test(code.slice(0, m.index)));
    const uses = [...code.matchAll(word)].flatMap((m) => {
      const [before, after] = [code.slice(0, m.index), code.slice(m.index + m[0].length)];
      // The name that a value gets, or a key of a value in braces.
      return bound.test(before) || (/(^|[\s;{])(emit|let)\s+$/.test(before) && /^\s*=(?!=)/.test(after)) || /^\s*:(?!:)/.test(after) ? [] : [from + m.index];
    });
    unclear ||= given && uses.length > 1;
    return uses;
  });
  // A use that may be right is not marked.
  return unclear || (any && all.length > 1) ? undefined : all[0];
}

/** What a message of the engine means for the pipeline, or its first line where
 * that is not known. `arriving` lists the fields that a step receives. */
export function fault(message: string, arriving: (step: string) => string[] = () => []): Fault {
  const line = message.split("\n")[0];
  const [, code, rest] = /^(?:\[?(E\d+)\]?:? )?(.*)$/.exec(line)!;
  const step = /"([^"\\]+)"/.exec(rest)?.[1].replace(/ \(branch .*\)$/, "").replace(/:[^:]+:(?:when|drop_group_when|(?:set|override)\..*)$|:(?:header|footer)\.[^:]*$/, "");
  const first = /^E(156|169|20[023]|30[14]|311)$/.test(code ?? "");
  const raw = { step, first, says: reason(line) };
  if (code === "E203" && step) {
    const names = [...new Set([...rest.matchAll(/unresolved identifier '([^']+)'/g)].map((m) => m[1]))];
    const settings = [...new Set([...rest.matchAll(/unknown vars key '\$vars\.([^']+)'/g)].map((m) => m[1]))];
    if (!names.length && settings.length) return { step, first, says: `${step} uses ${settings.length === 1 ? "the shared setting" : "the shared settings"} ${list(settings)}, which this pipeline does not have.` };
    if (!names.length) return raw;
    const close = names.length === 1 ? meant(names[0], arriving(step)) : undefined;
    return { step, first, names, missing: true, says: `${step} uses ${list(names)}, which no step before it provides.${close ? ` Did you mean ${close}?` : ""}` };
  }
  if (code === "E200" && step) {
    // Both are numbers in plain words, so the way out has to say more.
    if (/cannot mix decimal and float/.test(rest)) {
      const name = /field '([^']+)' is declared as (?:Nullable\()?Decimal\b/.exec(rest)?.[1];
      return { step, first, names: name ? [name] : undefined, any: true, says: `${step} mixes an exact decimal number${name ? `, ${name},` : ""} with one that is not exact. Turn one of them into the other, with .to_decimal() or .to_float().` };
    }
    const used = /field '([^']+)' is declared as ([\w()]+) in schema but used as ([\w()]+) here/.exec(rest);
    if (used && kindOf(used[2]) && kindOf(used[3]) && kindOf(used[2]) !== kindOf(used[3])) return { step, first, names: [used[1]], any: true, says: `${step} uses ${used[1]} as ${kindOf(used[3])}, but it is ${kindOf(used[2])}.` };
    const [, how, a, b] = /(compare|combine operands of type) ([\w()]+) and ([\w()]+)/.exec(rest) ?? [];
    if (how && kindOf(a) && kindOf(b)) return { step, first, says: `${step} ${how === "compare" ? "compares" : "calculates with"} ${kindOf(a)} and ${kindOf(b)}, which do not go together.` };
    return raw;
  }
  if (code === "E202" && step) return { step, first, says: `An expression in ${step} cannot be read. ${/expected '\)', got (Newline|Eof|end)/i.test(rest) ? "A closing bracket is missing on the same line." : "Something is missing or in the wrong place."}` };
  if ((code === "E304" || code === "E308") && step) {
    const field = /unknown field `([^`]+)`/.exec(rest)?.[1];
    return field ? { step, first, names: [field], missing: true, says: `${step} ${code === "E304" ? "matches records by" : "uses"} ${field}, which does not arrive there.` } : raw;
  }
  if (code === "E319" && step) return { step, says: `A record found no match at ${step}, which is set to fail the whole run then.` };
  const twice = /^composition node .* duplicate node name: "([^"]+)"/.exec(rest)?.[1];
  if (code === "E001" && twice) return { step, says: `Two of the shared steps in ${step} are called ${twice}. Give one of them another name.` };
  if (code === "E001" && step) return { step, says: `Two steps are called ${step}. Give one of them another name.` };
  const unread = /^node "([^"]+)" input "([^"]+)" references an undeclared node/.exec(rest) ?? /^at line \d+: combine "([^"]+)" input '[^']*' references undeclared upstream "([^"]+)"/.exec(rest);
  if (code === "E004" && unread) return { step: unread[1], names: [unread[2]], steps: true, says: `${unread[1]} reads from ${unread[2]}, which is not in this pipeline.` };
  const choice = /line (\d+) column \d+: unknown variant `([^`]*)`, expected (?:one of )?(.+)$/.exec(line);
  if (choice) return { says: `Line ${choice[1]}: ${choice[2] && choice[2] !== "~" ? choice[2] : "an empty value"} cannot be used here. Use ${list(choice[3].replaceAll("`", "").split(/, | or /), "or")}.` };
  return raw;
}

/** Why records stop where a formula is tried. */
export function stopped({ outcomes, received }: Counted): string | undefined {
  const all = outcomes.filter((o) => o.kind === "stopped" && o.total);
  const n = all.reduce((sum, o) => sum + o.total, 0);
  if (!n) return;
  const why = all.length === 1 ? `: ${rejection(all[0].category, all[0].field)}` : "";
  return `${n === received ? (n === 1 ? "The record" : `All ${count(n)} records`) : `${count(n)} of ${count(received)} records`} would stop here${why}.`;
}

/** What a fault in a value was, where the engine names it. */
export const cause = (detail = "") =>
  /division by zero/.test(detail) ? "It divides by zero." : /expected known method/.test(detail) ? "It uses a function that Clinker does not have." : undefined;

/** Why a whole run fails. The engine does not say at which step a value could
 * not be worked out, and at most which field it was for. Several steps of the
 * pipeline in `text` can set one of that name. */
export function failing(failure: string, text = ""): string {
  const why = cause(failure);
  if (!why) return fault(failure).says;
  const field = /field '([^']+)':/.exec(failure)?.[1];
  const sets = [...text.matchAll(/\bemit\s+([\w$.]+)\s*=(?!=)/g)].filter((m) => m[1] === field);
  const says = why.replace("It", field ? `The value of ${field}` : "A value");
  return field && sets.length < 2 ? says : says.replace(/\.$/, ", here or in another step.");
}
