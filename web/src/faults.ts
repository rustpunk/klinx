import { count, list, reason, rejection } from "./words";
import type { Counted } from "./api";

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
  const near = names.map((n) => [apart(name.toLowerCase(), n.toLowerCase()), n] as const).sort((a, b) => a[0] - b[0])[0];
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
  /** A later step cannot be judged before this is put right. */
  first?: boolean;
  /** Names that it is about, as they are written in the step. */
  names?: string[];
};

/** What a message of the engine means for the pipeline, or its first line where
 * that is not known. `arriving` lists the fields that a step receives. */
export function fault(message: string, arriving: (step: string) => string[] = () => []): Fault {
  const line = message.split("\n")[0];
  const [, code, rest] = /^(?:\[?(E\d+)\]?:? )?(.*)$/.exec(line)!;
  const step = /"([^"\\]+)"/.exec(rest)?.[1];
  const first = code === "E200" || code === "E202" || code === "E203";
  const raw = { step, first, says: reason(line) };
  if (code === "E203" && step) {
    const names = [...new Set([...rest.matchAll(/unresolved identifier '([^']+)'/g)].map((m) => m[1]))];
    if (!names.length) return raw;
    const close = names.length === 1 ? meant(names[0], arriving(step)) : undefined;
    return { step, first, names, says: `${step} uses ${list(names)}, which no step before it provides.${close ? ` Did you mean ${close}?` : ""}` };
  }
  if (code === "E200" && step) {
    const used = /field '([^']+)' is declared as ([\w()]+) in schema but used as ([\w()]+) here/.exec(rest);
    if (used && kindOf(used[2]) && kindOf(used[3])) return { step, first, names: [used[1]], says: `${step} uses ${used[1]} as ${kindOf(used[3])}, but it is ${kindOf(used[2])}.` };
    const [, how, a, b] = /(compare|combine operands of type) ([\w()]+) and ([\w()]+)/.exec(rest) ?? [];
    if (how && kindOf(a) && kindOf(b)) return { step, first, says: `${step} ${how === "compare" ? "compares" : "calculates with"} ${kindOf(a)} and ${kindOf(b)}, which do not go together.` };
    return raw;
  }
  if (code === "E202" && step) return { step, first, says: `An expression in ${step} cannot be read. ${/expected '\)'/.test(rest) ? "A closing bracket is missing." : "Something is missing or in the wrong place."}` };
  if ((code === "E304" || code === "E308") && step) {
    const field = /unknown field `([^`]+)`/.exec(rest)?.[1];
    return field ? { step, names: [field], says: `${step} ${code === "E304" ? "matches records by" : "uses"} ${field}, which does not arrive there.` } : raw;
  }
  if (code === "E319" && step) return { step, says: `A record found no match at ${step}, which is set to fail the whole run then.` };
  if (code === "E001" && step) return { step, says: `Two steps are called ${step}. Give one of them another name.` };
  const unread = /^node "([^"]+)" input "([^"]+)" references an undeclared node/.exec(rest);
  if (code === "E004" && unread) return { step: unread[1], names: [unread[2]], says: `${unread[1]} reads from ${unread[2]}, which is not in this pipeline.` };
  const choice = /line (\d+) column \d+: unknown variant `([^`]*)`, expected (?:one of )?(.+)$/.exec(line);
  if (choice) return { says: `Line ${choice[1]}: ${choice[2] || "nothing"} cannot be used here. Use ${list(choice[3].replaceAll("`", "").split(/, | or /), "or")}.` };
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
