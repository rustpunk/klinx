// Where each card of the graph goes. Records run from left to right. A card
// hangs from the line through its heading, so opening one makes it longer
// without bending the lines, and a line that passes a column of cards gets a
// place of its own in that column.
//
// The steps are those of "A Technique for Drawing Directed Graphs" (Gansner,
// Koutsofios, North and Vo, 1993): choose columns, order each column, then
// place it. Columns and places are both the answer to `solve`.
import type { Pipeline } from "./pipeline";

export const CARD = 216;
/** How far below the top of a card its lines arrive and leave. */
export const PORT = 28;
const ACROSS = 72;
const DOWN = 24;
const LINE = 12;
const EDGE = 24;

export type Point = { x: number; y: number };
export type Box = Point & { height: number };
export type Wire = { from: string; to: string; /** Places it passes between its two cards. */ by: Point[] };
export type Drawing = { boxes: Map<string, Box>; wires: Wire[]; width: number; height: number };

type Link = { a: number; b: number; /** Least distance from a to b. */ min: number; weight: number };

/**
 * Numbers for `n` things that keep every link at least `min` long and make the
 * weighted sum of all lengths as small as it can be, by the network simplex
 * method. The links must join everything and have no cycle.
 */
export function solve(n: number, links: Link[]): number[] {
  const at = Array<number>(n).fill(0);
  for (let moved = true; moved; ) {
    moved = false;
    for (const l of links)
      if (at[l.b] < at[l.a] + l.min) {
        at[l.b] = at[l.a] + l.min;
        moved = true;
      }
  }
  const slack = (l: Link) => at[l.b] - at[l.a] - l.min;
  const near = Array.from({ length: n }, () => [] as number[]);
  links.forEach((l, i) => (near[l.a].push(i), near[l.b].push(i)));
  const pull = Array<number>(n).fill(0);
  for (const l of links) {
    pull[l.a] += l.weight;
    pull[l.b] -= l.weight;
  }

  // A tree of links without slack that reaches everything.
  const tree = new Set<number>();
  const reached = new Set([0]);
  while (true) {
    for (const v of reached)
      for (const i of near[v]) {
        const other = links[i].a === v ? links[i].b : links[i].a;
        if (!reached.has(other) && !slack(links[i])) {
          reached.add(other);
          tree.add(i);
        }
      }
    if (reached.size === n) break;
    let next: Link | undefined;
    for (const l of links) if (reached.has(l.a) !== reached.has(l.b) && (!next || slack(l) < slack(next))) next = l;
    if (!next) break;
    const by = reached.has(next.a) ? slack(next) : -slack(next);
    for (const v of reached) at[v] += by;
  }

  // Exchange a link that would be better longer for the one that then stops it.
  // Every state on the way is valid, so a limit only costs some neatness.
  for (let round = 0; round < 20 * n; round++) {
    const parent = Array<number>(n).fill(-1);
    const order = [0];
    const seen = new Set(order);
    for (const v of order)
      for (const i of near[v]) {
        const other = links[i].a === v ? links[i].b : links[i].a;
        if (!tree.has(i) || seen.has(other)) continue;
        seen.add(other);
        parent[other] = i;
        order.push(other);
      }
    const sum = [...pull];
    let worst = -1;
    let gain = -1e-9;
    for (const v of [...order].reverse()) {
      if (parent[v] < 0) continue;
      const l = links[parent[v]];
      sum[l.a === v ? l.b : l.a] += sum[v];
      const cut = l.a === v ? sum[v] : -sum[v];
      if (cut < gain) {
        gain = cut;
        worst = v;
      }
    }
    if (worst < 0) break;
    const leaving = parent[worst];
    const below = new Set([worst]);
    for (const v of below)
      for (const i of near[v]) if (tree.has(i) && i !== leaving) below.add(links[i].a === v ? links[i].b : links[i].a);
    const start = links[leaving].a === worst;
    let entering = -1;
    for (const [i, l] of links.entries())
      if (below.has(l.b) === start && below.has(l.a) !== start && (entering < 0 || slack(l) < slack(links[entering]))) entering = i;
    if (entering < 0) break;
    const by = start ? -slack(links[entering]) : slack(links[entering]);
    for (const v of below) at[v] += by;
    tree.delete(leaving);
    tree.add(entering);
  }
  return at;
}

/** Something with a place in a column: a card, or a line on its way past. */
type Item = { id: number; stage?: number; column: number; before: Item[]; after: Item[] };

function crossings(columns: Item[][]) {
  let found = 0;
  for (const [c, column] of columns.entries()) {
    const place = new Map(columns[c + 1]?.map((item, i) => [item, i]));
    const passed: number[] = [];
    for (const item of column) {
      const ends = item.after.map((other) => place.get(other)!);
      for (const end of ends) for (const p of passed) if (p > end) found++;
      passed.push(...ends);
    }
  }
  return found;
}

/** Order every column so that few lines cross. The order of the file decides ties. */
function untangle(authored: Item[][]) {
  let best = authored;
  let fewest = crossings(best);
  // Starting from either end finds different orders.
  for (const start of [0, 1]) {
    const columns = authored.map((c) => [...c]);
    for (let sweep = start, idle = 0; fewest && idle < 6 && sweep < 40; sweep++) {
      const right = sweep % 2 === 0;
      const place = new Map(columns.flatMap((c) => c.map((item, i) => [item, i] as const)));
      for (const column of right ? columns : [...columns].reverse()) {
        const wish = new Map(
          column.map((item, i) => {
            const near = right ? item.before : item.after;
            return [item, near.length ? near.reduce((n, o) => n + place.get(o)!, 0) / near.length : i];
          }),
        );
        column.sort((a, b) => wish.get(a)! - wish.get(b)!);
        column.forEach((item, i) => place.set(item, i));
      }
      // Then exchange neighbours for as long as that helps.
      const over = (a: Item[], b: Item[]) => a.reduce((n, x) => n + b.filter((y) => place.get(x)! > place.get(y)!).length, 0);
      for (let better = true, turn = 0; better && turn < 10; turn++) {
        better = false;
        for (const column of columns)
          for (let i = 1; i < column.length; i++) {
            const [a, b] = [column[i - 1], column[i]];
            if (over(a.before, b.before) + over(a.after, b.after) <= over(b.before, a.before) + over(b.after, a.after)) continue;
            [column[i - 1], column[i]] = [b, a];
            place.set(b, i - 1).set(a, i);
            better = true;
          }
      }
      const now = crossings(columns);
      idle++;
      if (now < fewest) {
        fewest = now;
        best = columns.map((c) => [...c]);
        idle = 0;
      }
    }
  }
  return best;
}

export function arrange({ stages }: Pipeline, heights: Map<string, number>): Drawing {
  if (!stages.length) return { boxes: new Map(), wires: [], width: 0, height: 0 };
  const index = new Map(stages.map((s, i) => [s.name, i]));
  const inputs = stages.map((s, i) => [...new Set(s.inputs.map((n) => index.get(n.stage)))].filter((p): p is number => p !== undefined && p < i));

  // Columns that keep the lines short. The last number only joins the rest.
  const n = stages.length;
  const flow = inputs.flatMap((from, b) => from.map((a) => ({ a, b, min: 1, weight: 1 })));
  const rank = solve(n + 1, [...flow, ...stages.map((_, b) => ({ a: n, b, min: 0, weight: 0 }))]).slice(0, n);
  const first = Math.min(...rank);
  let columns: Item[][] = Array.from({ length: Math.max(...rank) - first + 1 }, () => []);
  let id = 0;
  const add = (column: number, stage?: number) => {
    const item: Item = { id: id++, stage, column, before: [], after: [] };
    columns[column].push(item);
    return item;
  };
  const cards = stages.map((_, i) => add(rank[i] - first, i));
  const ways = flow.map(({ a, b }) => {
    const items = [cards[a]];
    for (let c = cards[a].column + 1; c < cards[b].column; c++) items.push(add(c));
    items.push(cards[b]);
    for (const [i, item] of items.entries()) {
      if (i) item.before.push(items[i - 1]);
      if (i < items.length - 1) item.after.push(items[i + 1]);
    }
    return { a, b, items };
  });
  columns = untangle(columns);

  // Places that keep the lines straight: most of all those that pass columns,
  // then the longest way through the pipeline. Side ways bend to meet it.
  const readers = stages.map((_, a) => flow.filter((l) => l.a === a).map((l) => l.b));
  const ahead = Array<number>(n).fill(0);
  for (let i = n; i--; ) ahead[i] = Math.max(0, ...readers[i].map((b) => ahead[b] + 1));
  const behind: number[] = [];
  for (const from of inputs) behind.push(Math.max(0, ...from.map((a) => behind[a] + 1)));
  const longest = (all: number[], length: number[]) => all.reduce((best, i) => (length[i] > length[best] ? i : best));
  const tall = (item: Item) => (item.stage === undefined ? LINE : heights.get(stages[item.stage].name)!);
  const port = (item: Item) => (item.stage === undefined ? LINE / 2 : PORT);
  const links: Link[] = [];
  for (const column of columns)
    for (const [i, below] of column.entries()) {
      const above = column[i - 1];
      if (!above) continue;
      const gap = above.stage === undefined || below.stage === undefined ? LINE : DOWN;
      links.push({ a: above.id, b: below.id, min: tall(above) - port(above) + gap + port(below), weight: 0 });
    }
  let count = id;
  for (const { a, b, items } of ways) {
    const main = (longest(inputs[b], behind) === a ? 2 : 1) * (longest(readers[a], ahead) === b ? 2 : 1);
    for (const [i, to] of items.entries()) {
      const from = items[i - 1];
      if (!from) continue;
      const passing = [from, to].filter((item) => item.stage === undefined).length;
      const weight = main * [1, 2, 8][passing];
      links.push({ a: count, b: from.id, min: 0, weight }, { a: count, b: to.id, min: 0, weight });
      count++;
    }
  }
  const top = count++;
  for (let v = 0; v < top; v++) links.push({ a: top, b: v, min: 0, weight: 0 });
  const y = solve(count, links);

  const all = columns.flat();
  const highest = Math.min(...all.map((item) => y[item.id] - port(item)));
  const lowest = Math.max(...all.map((item) => y[item.id] - port(item) + tall(item)));
  const left = (column: number) => EDGE + column * (CARD + ACROSS);
  const line = (item: Item) => y[item.id] - highest + EDGE;
  return {
    boxes: new Map(cards.map((c, i) => [stages[i].name, { x: left(c.column), y: line(c) - PORT, height: tall(c) }])),
    wires: ways.map(({ a, b, items }) => ({
      from: stages[a].name,
      to: stages[b].name,
      by: items.slice(1, -1).flatMap((item) => [
        { x: left(item.column), y: line(item) },
        { x: left(item.column) + CARD, y: line(item) },
      ]),
    })),
    width: left(columns.length - 1) + CARD + EDGE,
    height: lowest - highest + 2 * EDGE,
  };
}

/** A line through points that leaves and meets each of them level. */
export function thread(points: Point[]) {
  return points
    .map((p, i) => {
      if (!i) return `M${p.x} ${p.y}`;
      const q = points[i - 1];
      const middle = (p.x + q.x) / 2;
      return p.y === q.y ? `L${p.x} ${p.y}` : `C${middle} ${q.y} ${middle} ${p.y} ${p.x} ${p.y}`;
    })
    .join("");
}
