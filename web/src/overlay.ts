// The file in which a channel changes one pipeline. As in a pipeline, a change
// replaces only the characters concerned, or returns undefined.
import type { Edit } from "./edits";
import type { Setting } from "./pipeline";
import { at, insertPair, onOneLine, pair, parse, removePair, scalar, setTyped, string } from "./yaml";

const KEYS = ["vars", "static"];
const TABS = /^ *\t/m;

/** The file of a channel that changes nothing yet. */
export const blank = (target: string) => `channel:\n  target: ${scalar(target, true)}\n`;

/** The value that the file gives a variable, or undefined if it gives none. */
export const own = (text: string, name: string) => string(parse(text), ...KEYS, name, "default");

/** Give a variable another value. Its type has to be that of the pipeline. */
export function give(text: string, { name, type }: Setting, value: string): Edit {
  // YAML has no tabs before a line, so what the file says is not known.
  if (TABS.test(text)) return;
  const isText = type === "string";
  const given = isText ? value : value.trim();
  let node = parse(text);
  const path = [...KEYS, name];
  while (path.length && node?.kind === "map") {
    const next = pair(node, path[0]);
    if (!next) {
      const leaf = `{ type: ${type}, default: ${scalar(given, isText || /^(date|datetime)$/.test(type))} }`;
      const keys = path.map((key) => scalar(key, true));
      if (node.flow) return insertPair(text, node, keys.reduceRight((inner, key, i) => (i === keys.length - 1 ? `${key}: ${inner}` : `${key}: { ${inner} }`), leaf));
      return insertPair(text, node, keys.map((key, i) => `${"  ".repeat(i)}${key}:`).join("\n") + ` ${leaf}`);
    }
    node = next.value ?? undefined;
    path.shift();
  }
  const old = at(node ?? null, "default");
  // A block would add a line break to the value that nobody typed.
  if (old?.kind === "scalar" && old.block && !given.includes("\n")) return onOneLine(text, old, scalar(given, isText));
  return node?.kind === "map" ? setTyped(text, node, "default", given, type) : undefined;
}

/** Leave a variable to the pipeline and the groups again. */
export function release(text: string, name: string): Edit {
  if (TABS.test(text)) return;
  const root = parse(text);
  const path = [...KEYS, name];
  // Nothing may be left empty, so the outermost part that holds only this goes.
  for (let depth = path.length - 1; depth >= 0; depth--) {
    const map = depth ? at(root, ...path.slice(0, depth)) : root;
    if (map?.kind !== "map" || !pair(map, path[depth])) return;
    if (map.pairs.length > 1) return removePair(text, map, path[depth]);
  }
}
