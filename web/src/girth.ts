// How thick the lines of the graph are, and where they lie when several meet.
import type { Point } from "./layout";

export type Girth = {
  from: string;
  to: string;
  port?: string | null;
  start: Point;
  end: Point;
  /** Its start is at the name of its branch, and stays there. */
  own: boolean;
  /** All records that went this way. Undefined if that is not known, or they are only looked up. */
  all?: number;
};

const LEAST = 1.5;

/** The thickness of a line, in proportion to its records. The line with the most is `span` thick. */
export const girth = (records: number, most: number, span: number) => (records ? Math.max(LEAST, (records / Math.max(most, 1)) * span) : 0);

/** Puts lines that meet at a card beside each other, in the order of where
 *  they come from or go to, so that none covers another. */
export function abreast<T extends Girth>(lines: T[], thick: (records: number) => number, room: number, spread: boolean): T[] {
  const placed = lines.map((l) => ({ ...l }));
  const meet = (end: "start" | "end", key: (l: T) => string, other: "start" | "end") => {
    const met = new Map<string, T[]>();
    for (const l of placed) if (l.all && !(end === "start" && l.own)) met.set(key(l), [...(met.get(key(l)) ?? []), l]);
    for (const group of met.values()) {
      if (group.length < 2) continue;
      const total = group.reduce((n, l) => n + thick(l.all!), 0);
      const squeeze = Math.min(1, room / total);
      let y = -total / 2;
      for (const l of group.sort((a, b) => a[other].y - b[other].y)) {
        l[end] = { ...l[end], y: l[end].y + (y + thick(l.all!) / 2) * squeeze };
        y += thick(l.all!);
      }
    }
  };
  meet("end", (l) => l.to, "start");
  // A split shares its records out. A step without one hands all of them to
  // each step that reads it, so those lines begin at one place.
  if (spread) meet("start", (l) => (l.port == null ? `${l.from} ${l.to}` : l.from), "end");
  return placed;
}
