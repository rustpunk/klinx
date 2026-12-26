// Records on their way along the lines beside the steps. The dots show where
// records go and in what order, never how many there are.
import { useEffect, useRef } from "react";
import type { Drawing, Segment, Stub } from "./strands";
import { calm } from "./motion";

/** What the dots do: go through once by themselves, go on until stopped, or nothing. A new object starts them again. */
export type Run = { go: "once" | "loop" | "off" };
/** A place on a line, where `t` runs from 0 at its start to 1 at its end. */
export type Along = (line: Segment, t: number) => [x: number, y: number];

/** Nothing moves by itself for longer than this. */
const MOST = 4600;
const SPREAD = 520;
const FALL = 200;
const RING = 500;
const WAVES = { once: { count: 2, apart: 620 }, loop: { count: Infinity, apart: 1100 } };

/** How long the followed record takes from one step to the next. */
export const stride = (steps: number) => Math.min(320, 2400 / Math.max(steps, 1));

/** When a record gets to each line, how long it is on it, and the line that it began on. */
export function schedule(segments: Segment[], y: number[], most = Infinity) {
  const order = segments.map((_, i) => i).sort((a, b) => segments[a].from - segments[b].from);
  const took = segments.map((s) => 170 + Math.min(700, y[s.to] - y[s.from]) * 0.7);
  const begin: number[] = [];
  const root: number[] = [];
  let longest = 0;
  for (const i of order) {
    const s = segments[i];
    const before = order.find((p) => segments[p].journey === s.journey && segments[p].to === s.from && Math.abs(segments[p].end - s.x) < 0.01);
    // A group starts when its records have come in.
    const came = before !== undefined ? [before] : order.filter((p) => segments[p].to === s.from);
    begin[i] = Math.max(0, ...came.map((p) => begin[p] + took[p]));
    root[i] = before === undefined ? i : root[before];
    longest = Math.max(longest, begin[i] + took[i]);
  }
  const pace = Math.min(1, most / Math.max(1, longest));
  return { begin: begin.map((t) => t * pace), took: took.map((t) => t * pace), root, end: longest * pace };
}

export function Flow({
  drawing,
  y,
  faint,
  along,
  cue,
  trail,
  run,
  narrow,
  onMoving,
}: {
  drawing: Drawing;
  /** Where each row is. */
  y: number[];
  faint: (line: Segment | Stub) => boolean;
  along: Along;
  /** The records start again when this changes. */
  cue: string;
  /** Rows of the one record that is followed. */
  trail?: number[];
  run: Run;
  narrow: boolean;
  onMoving: (moving: boolean) => void;
}) {
  const canvas = useRef<HTMLCanvasElement>(null);
  const now = useRef({ drawing, y, faint, along, narrow });
  now.current = { drawing, y, faint, along, narrow };
  const redraw = useRef<() => void>(undefined);
  const seen = useRef("");
  const rows = trail?.join();
  useEffect(() => {
    const el = canvas.current!;
    const g = el.getContext("2d")!;
    const key = `${cue} ${rows}`;
    const fresh = seen.current !== key;
    seen.current = key;
    const go = run.go === "off" && fresh ? "once" : run.go;
    const still = go === "off" || (go === "once" && calm());
    const way = rows?.split(",").filter(Boolean).map(Number);
    if (still && !way?.length) return;
    const began = still ? -Infinity : performance.now();
    let frame = 0;
    const dot = (x: number, at: number, r: number, fill: string) => {
      g.fillStyle = fill;
      g.beginPath();
      g.arc(x, at, r, 0, 7);
      g.fill();
    };
    const ring = (x: number, at: number, t: number, stroke: string) => {
      g.globalAlpha = 1 - t;
      g.strokeStyle = stroke;
      g.lineWidth = 1.5;
      g.beginPath();
      g.arc(x, at, 5 + t * 10, 0, 7);
      g.stroke();
      g.globalAlpha = 1;
    };

    /** The one record goes from step to step, and rests at the last. */
    const travel = (rows: number[], t: number, color: (name: string) => string) => {
      const { drawing, y, faint, along } = now.current;
      const lines = drawing.segments.filter((s) => !faint(s));
      const each = stride(rows.length);
      const at = Math.min(rows.length - 1, Math.floor(t / each));
      const next = rows[at + 1];
      const spot = (row: number): [number, number] => {
        const x = lines.find((s) => s.to === row)?.end ?? lines.find((s) => s.from === row)?.x ?? drawing.stubs.find((s) => s.row === row && !faint(s))?.x ?? drawing.stations.find((s) => s.row === row)?.from ?? 0;
        return [x, y[row]];
      };
      const line = lines.find((s) => s.to === next && rows.includes(s.from));
      const part = (t / each) % 1;
      const eased = part < 0.5 ? 2 * part * part : 1 - (2 - 2 * part) ** 2 / 2;
      const [px, py] = next === undefined ? spot(rows[at]) : line ? along(line, eased) : spot(next);
      const rested = t - each * (rows.length - 1);
      if (rested > 0 && rested < RING) ring(px, py, rested / RING, color("--text"));
      dot(px, py, 7.5, color("--surface"));
      dot(px, py, 6, color("--text"));
      return rested < RING;
    };

    /** Records leave one after the other on every line. */
    const stream = (t: number, color: (name: string) => string) => {
      const { drawing, y, faint, along, narrow } = now.current;
      const waves = WAVES[go === "loop" ? "loop" : "once"];
      const tail = SPREAD + FALL + RING;
      const lines = drawing.segments.filter((s) => !faint(s));
      const { begin, took, root, end } = schedule(lines, y, go === "loop" ? Infinity : MOST - tail - waves.apart);
      const [fill, hot] = [color("--strand-dot"), color("--problem")];
      const size = narrow ? { plain: 2, hot: 3 } : { plain: 3, hot: 4.2 };
      // Neighbours do not leave together, so that they read as many records.
      const late = (line: number) => (line * 137) % SPREAD;
      const each = (start: number, long: number, put: (age: number) => void) => {
        for (let n = Math.min(waves.count - 1, Math.floor((t - start) / waves.apart)); n >= 0; n--) {
          const age = t - start - n * waves.apart;
          if (age >= long) return;
          put(age);
        }
      };
      lines.forEach((s, i) => each(begin[i] + late(root[i]), took[i], (age) => dot(...along(s, age / took[i]), s.hot ? size.hot : size.plain, s.hot ? hot : fill)));
      for (const s of drawing.stubs)
        if (s.stopped && !faint(s)) {
          const from = lines.findIndex((l) => l.journey === s.journey && l.to === s.row && Math.abs(l.end - s.x) < 0.01);
          each(from < 0 ? 0 : late(root[from]) + begin[from] + took[from], FALL + RING, (age) =>
            age < FALL ? dot(s.x, y[s.row] + (24 * age) / FALL, size.hot, hot) : ring(s.x, y[s.row] + 28, (age - FALL) / RING, hot),
          );
        }
      return go === "loop" || t < end + waves.apart + tail;
    };

    const draw = () => {
      const { drawing, y } = now.current;
      const [w, h] = [drawing.width, y.at(-1)! + 40];
      // Browsers refuse a canvas that is too high.
      const sharp = Math.min(2, devicePixelRatio || 1, 16000 / h);
      const [wide, high] = [Math.ceil(w * sharp), Math.ceil(h * sharp)];
      if (el.width !== wide) el.width = wide;
      if (el.height !== high) el.height = high;
      g.setTransform(sharp, 0, 0, sharp, 0, 0);
      g.clearRect(0, 0, w, h);
      const ink = getComputedStyle(el);
      const color = (name: string) => ink.getPropertyValue(name).trim();
      const t = performance.now() - began;
      const busy = way ? way.length > 0 && travel(way, Math.min(t, 1e6), color) : stream(t, color);
      onMoving(busy);
      frame = busy ? requestAnimationFrame(draw) : 0;
    };
    draw();
    // One that has come to rest moves with its row.
    redraw.current = () => void (frame || draw());
    return () => {
      cancelAnimationFrame(frame);
      redraw.current = undefined;
      onMoving(false);
      g.clearRect(0, 0, el.width, el.height);
    };
  }, [cue, rows, run, onMoving]);
  useEffect(() => redraw.current?.(), [y]);
  return <canvas ref={canvas} aria-hidden="true" className="flow" style={{ width: drawing.width, height: y.at(-1)! + 40 }} />;
}
