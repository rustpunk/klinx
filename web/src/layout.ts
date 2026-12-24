// Where each card of the graph goes. Records run from top to bottom, and a
// line that passes a row of cards gets a place of its own in that row.
import type { Pipeline } from "./pipeline";

export const CARD = 240;
const ACROSS = 48;
const DOWN = 48;
const LINE = 12;
const EDGE = 40;

export type Point = { x: number; y: number };
export type Box = Point & { height: number; /** Top and bottom of its row. */ top: number; bottom: number };
export type Wire = { from: string; to: string; /** Places it passes between its two cards. */ by: Point[] };
export type Drawing = { boxes: Map<string, Box>; wires: Wire[]; width: number; height: number };

type Item = { name?: string; width: number; up: Item[]; down: Item[]; x: number };

/** Keep an order of items, as near as possible to where each wants to be. */
function settle(row: Item[], want: (item: Item) => number) {
  const blocks: { sum: number; size: number; items: Item[] }[] = [];
  let offset = 0;
  const offsets = new Map<Item, number>();
  for (const [i, item] of row.entries()) {
    if (i) offset += (row[i - 1].width + item.width) / 2 + ACROSS;
    offsets.set(item, offset);
    blocks.push({ sum: want(item) - offset, size: 1, items: [item] });
    for (let last = blocks.at(-1)!, before = blocks.at(-2); before && before.sum / before.size > last.sum / last.size; before = blocks.at(-2)) {
      blocks.pop();
      before.sum += last.sum;
      before.size += last.size;
      before.items.push(...last.items);
      last = before;
    }
  }
  for (const b of blocks) for (const item of b.items) item.x = b.sum / b.size + offsets.get(item)!;
}

export function arrange({ stages }: Pipeline, heights: Map<string, number>): Drawing {
  const place = new Map(stages.map((s, i) => [s.name, i]));
  const inputs = stages.map((s, i) => [...new Set(s.inputs.map((n) => place.get(n.stage)))].filter((p): p is number => p !== undefined && p < i));
  const rank: number[] = [];
  for (const from of inputs) rank.push(from.length ? Math.max(...from.map((p) => rank[p])) + 1 : 0);
  // A source stands just above the first step that reads it.
  for (const [i, from] of inputs.entries()) {
    const readers = inputs.flatMap((p, j) => (p.includes(i) ? [rank[j]] : []));
    if (!from.length && readers.length) rank[i] = Math.min(...readers) - 1;
  }

  const rows: Item[][] = Array.from({ length: Math.max(0, ...rank) + 1 }, () => []);
  const items = stages.map((s, i) => {
    const item: Item = { name: s.name, width: CARD, up: [], down: [], x: 0 };
    rows[rank[i]].push(item);
    return item;
  });
  const passes: { from: number; to: number; items: Item[] }[] = [];
  for (const [to, all] of inputs.entries())
    for (const from of all) {
      const pass = { from, to, items: [] as Item[] };
      let above = items[from];
      for (let r = rank[from] + 1; r <= rank[to]; r++) {
        const next = r === rank[to] ? items[to] : { width: LINE, up: [], down: [], x: 0 };
        if (next !== items[to]) {
          rows[r].push(next);
          pass.items.push(next);
        }
        above.down.push(next);
        next.up.push(above);
        above = next;
      }
      passes.push(pass);
    }

  const mean = (all: Item[], of: (item: Item) => number, or: number) => (all.length ? all.reduce((n, i) => n + of(i), 0) / all.length : or);
  for (let sweep = 0; sweep < 6; sweep++) {
    const down = sweep % 2 === 0;
    const order = new Map(rows.flatMap((row) => row.map((item, i) => [item, i - row.length / 2] as const)));
    for (const row of down ? rows : [...rows].reverse()) {
      const near = new Map(row.map((item) => [item, mean(down ? item.up : item.down, (i) => order.get(i)!, order.get(item)!)]));
      row.sort((a, b) => near.get(a)! - near.get(b)!);
      row.forEach((item, i) => order.set(item, i - row.length / 2));
    }
  }
  for (const row of rows) settle(row, () => 0);
  for (let sweep = 0; sweep < 12; sweep++)
    for (const row of sweep % 2 ? [...rows].reverse() : rows) settle(row, (item) => mean([...item.up, ...item.down], (i) => i.x, item.x));

  const all = rows.flat();
  const left = Math.min(...all.map((i) => i.x - i.width / 2), 0);
  const right = Math.max(...all.map((i) => i.x + i.width / 2), 0);
  const boxes = new Map<string, Box>();
  const spans: { top: number; bottom: number }[] = [];
  let y = EDGE / 2;
  for (const row of rows) {
    const bottom = y + Math.max(0, ...row.map((i) => (i.name === undefined ? 0 : heights.get(i.name)!)));
    spans.push({ top: y, bottom });
    for (const i of row) if (i.name !== undefined) boxes.set(i.name, { x: i.x - i.width / 2 - left + EDGE, y, height: heights.get(i.name)!, top: y, bottom });
    y = bottom + DOWN;
  }
  return {
    boxes,
    wires: passes.map((p) => ({
      from: stages[p.from].name,
      to: stages[p.to].name,
      by: p.items.flatMap((item, i) => {
        const { top, bottom } = spans[rank[p.from] + 1 + i];
        const x = item.x - left + EDGE;
        return [{ x, y: top }, { x, y: bottom }];
      }),
    })),
    width: right - left + 2 * EDGE,
    height: y - DOWN + EDGE / 2,
  };
}

/** A line through points that leaves and meets each of them upright. */
export function thread(points: Point[]) {
  return points
    .map((p, i) => {
      if (!i) return `M${p.x} ${p.y}`;
      const q = points[i - 1];
      const middle = (p.y + q.y) / 2;
      return p.x === q.x ? `L${p.x} ${p.y}` : `C${q.x} ${middle} ${p.x} ${middle} ${p.x} ${p.y}`;
    })
    .join("");
}
