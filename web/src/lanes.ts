// The rail beside the stage list. A stage's records run down its lane until
// the last stage that reads them, so every branch and join stays visible.
import type { Pipeline } from "./pipeline";

export type Rail = {
  lane: number;
  /** Lanes with a line in the upper and lower half of this row. */
  above: number[];
  below: number[];
  /** Lanes joined to this stage by a horizontal line. */
  joins: number[];
};

export function lanes({ stages }: Pipeline): { rails: Rail[]; width: number } {
  const place = new Map(stages.map((s, i) => [s.name, i]));
  const last = stages.map((s, i) =>
    stages.reduce(
      (end, reader, j) => (reader.inputs.some((n) => n.stage === s.name) ? Math.max(end, j) : end),
      i,
    ),
  );
  /** Which stage's records each lane carries. */
  const held: (number | undefined)[] = [];
  const rails: Rail[] = [];
  let width = 1;
  for (const [row, stage] of stages.entries()) {
    const above = held.flatMap((h, lane) => (h === undefined ? [] : [lane]));
    const parents = [...new Set(stage.inputs.map((n) => place.get(n.stage)))].filter(
      (p): p is number => p !== undefined && p < row,
    );
    const from = parents.map((p) => held.indexOf(p)).filter((l) => l >= 0);
    for (const p of parents) {
      const lane = held.indexOf(p);
      if (lane >= 0 && last[p] <= row) held[lane] = undefined;
    }
    // Continue straight down from the first input when its lane is free.
    let lane = from.find((l) => held[l] === undefined) ?? held.findIndex((h) => h === undefined);
    if (lane < 0) lane = held.length;
    if (!from.length) {
      // A new source starts beside the running lanes, not in a gap.
      const free = held.findIndex((h) => h === undefined);
      lane = free < 0 ? held.length : free;
    }
    held[lane] = last[row] > row ? row : undefined;
    width = Math.max(width, lane + 1, held.length);
    rails.push({
      lane,
      above,
      below: held.flatMap((h, l) => (h === undefined ? [] : [l])),
      joins: from.filter((l) => l !== lane),
    });
  }
  return { rails, width };
}
