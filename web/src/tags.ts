// Which names of the 3D view are shown, and where. The picture matters more
// than the names: they keep off the blocks, and few are shown until someone
// comes closer.
import type { Point } from "./layout";

export type Tag = {
  id: string;
  width: number;
  height: number;
  /** The most important get their place first. */
  weight: number;
  /** Shown even where it covers something. */
  must?: boolean;
  /** The top and the foot of its block on the screen. */
  up: Point;
  down: Point;
};
export type Put = { id: string; x: number; y: number; width: number; height: number; end: "up" | "down" };
/** Which part of a rectangle lies over blocks, from 0 to 1. */
export type Covered = (x: number, y: number, width: number, height: number) => number;

const OVER = 0.14;
/** Better no name than one that is hard to tell apart from others. */
const WORST = 190;

type Line = { x0: number; x1: number; y0: number; y1: number };
const lineOf = (t: Tag, p: Put): Line => {
  const at = t[p.end];
  const x = Math.max(p.x + 2, Math.min(p.x + p.width - 2, at.x));
  const y = p.y > at.y ? p.y : p.y + p.height;
  return { x0: Math.min(x, at.x), x1: Math.max(x, at.x), y0: Math.min(y, at.y), y1: Math.max(y, at.y) };
};
const meets = (l: Line, p: Put) => l.x0 < p.x + p.width + 2 && l.x1 > p.x - 2 && l.y0 < p.y + p.height && l.y1 > p.y;

export function settle(tags: Tag[], width: number, height: number, most: number, covered: Covered): Put[] {
  const put: { place: Put; line: Line }[] = [];
  let shown = 0;
  for (const t of [...tags].sort((a, b) => b.weight - a.weight)) {
    if (!t.must && shown >= most) continue;
    const inside = (p: Point) => p.x > 0 && p.x < width && p.y > 0 && p.y < height;
    if (!inside(t.up) && !inside(t.down)) continue;
    let best: { cost: number; place: Put; line: Line } | undefined;
    const offer = (end: Put["end"], left: number, y: number, far: number) => {
      const x = Math.max(4, Math.min(width - t.width - 4, left));
      if (y < 2 || y + t.height > height - 2 || (best && far >= best.cost)) return;
      if (put.some(({ place: q }) => x < q.x + q.width + 7 && x + t.width + 7 > q.x && y < q.y + q.height + 3 && y + t.height + 3 > q.y)) return;
      const over = covered(x, y, t.width, t.height);
      if (over > (t.must ? 0.6 : OVER)) return;
      const place = { id: t.id, x, y, width: t.width, height: t.height, end };
      const line = lineOf(t, place);
      const cost = far + over * 300 + put.filter((q) => meets(line, q.place) || meets(q.line, place)).length * 150;
      if (!best || cost < best.cost) best = { cost, place, line };
    };
    const reach = t.must ? 230 : 120;
    for (let d = 12; d < reach; d += 12)
      for (const side of [1, 0.5, 0]) {
        offer("up", t.up.x - 9 - (t.width - 18) * side, t.up.y - d - t.height, d + (1 - side) * 34);
        offer("down", t.down.x - 9 - (t.width - 18) * (1 - side), t.down.y + d, d + (1 - side) * 20 + 30);
      }
    if (!best || (best.cost > WORST && !t.must)) continue;
    put.push(best);
    shown++;
  }
  return put.map((p) => p.place);
}

/** Answers how much of a rectangle is covered by these shapes, on a coarse grid. */
export function shadow(shapes: Point[][], width: number, height: number): Covered {
  const CELL = 6;
  const [w, h] = [Math.max(1, Math.ceil(width / CELL)), Math.max(1, Math.ceil(height / CELL))];
  const c = Object.assign(document.createElement("canvas"), { width: w, height: h }).getContext("2d", { willReadFrequently: true });
  if (!c) return () => 0;
  c.scale(1 / CELL, 1 / CELL);
  for (const shape of shapes) {
    c.beginPath();
    for (const p of shape) c.lineTo(p.x, p.y);
    c.fill();
  }
  const { data } = c.getImageData(0, 0, w, h);
  // Sums of all cells above and to the left, so that a rectangle takes four of them.
  const sum = new Uint32Array((w + 1) * (h + 1));
  for (let y = 0; y < h; y++)
    for (let x = 0, row = 0; x < w; x++) {
      row += data[(y * w + x) * 4 + 3] > 90 ? 1 : 0;
      sum[(y + 1) * (w + 1) + x + 1] = sum[y * (w + 1) + x + 1] + row;
    }
  const cell = (v: number, most: number) => Math.max(0, Math.min(most, Math.round(v / CELL)));
  return (x, y, wide, high) => {
    const [a, b, t, u] = [cell(x, w), cell(x + wide, w), cell(y, h), cell(y + high, h)];
    const n = (b - a) * (u - t);
    return n ? (sum[u * (w + 1) + b] - sum[t * (w + 1) + b] - sum[u * (w + 1) + a] + sum[t * (w + 1) + a]) / n : 0;
  };
}
