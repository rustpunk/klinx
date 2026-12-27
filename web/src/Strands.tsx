import { useLayoutEffect, useMemo, useRef, useState } from "react";
import type { CSSProperties, RefObject } from "react";
import { flushSync } from "react-dom";
import type { Journey } from "./api";
import { Flow } from "./Flow";
import type { Along, Run } from "./Flow";
import { fits, usePointed } from "./pointed";
import type { Drawing, Segment, Stub } from "./strands";

/** How far below the top of a row its name is. */
const NAME = 24;
const BEND = 60;

type Line = Segment | Stub;
/** Lines that go the same way have the same. */
const leg = (l: Line) => ("to" in l ? `${l.from} ${l.to}` : l.row);

/** Where each row of the list is, kept up to date as rows open and wrap. */
function useRows(list: RefObject<HTMLOListElement | null>, count: number, away: number[]) {
  const [rows, setRows] = useState<number[]>([]);
  const look = useRef<() => void>(undefined);
  useLayoutEffect(() => {
    const items = [...(list.current?.children ?? [])].filter((c): c is HTMLElement => c instanceof HTMLLIElement);
    const measure = () => {
      const next = items.map((i) => i.offsetTop + NAME);
      setRows((now) => (now.join() === next.join() ? now : next));
    };
    measure();
    look.current = measure;
    const watch = new ResizeObserver(() => flushSync(measure));
    for (const item of items) watch.observe(item);
    return () => watch.disconnect();
  }, [list, count]);
  // The observer reports a row that opened only after the slide has begun.
  useLayoutEffect(() => look.current?.(), [away]);
  return useMemo(() => rows.map((at, i) => at + (away[i] ?? 0)), [rows, away]);
}

export function Strands({
  drawing,
  journeys,
  list,
  steps,
  picked,
  old,
  narrow,
  away,
  single,
  trail,
  cue,
  run,
  onMoving,
}: {
  drawing: Drawing;
  journeys: Journey[];
  list: RefObject<HTMLOListElement | null>;
  steps: number;
  /** Conditions apply, so only the journeys of records that fit stand out. */
  picked: boolean;
  /** The numbers are from an earlier version of the pipeline. */
  old: boolean;
  narrow: boolean;
  /** How far each row still is from its place, while it slides there. */
  away: number[];
  /** One record is followed. Its rows are in `trail` once they are known. */
  single: boolean;
  trail?: number[];
  /** The records leave again when this changes. */
  cue: string;
  run: Run;
  onMoving: (moving: boolean) => void;
}) {
  const y = useRows(list, steps, away);
  const pointed = usePointed();
  if (y.length < steps) return null;
  const side = narrow ? 5 : 8;
  const near = pointed && journeys.some((j) => fits(pointed, j)) ? pointed : undefined;
  // One record needs no more than one of the lines of its journey.
  const first = (all: Line[], line: Line) => all.find((l) => l.journey === line.journey && leg(l) === leg(line)) === line;
  const faint = (line: Line) => {
    const { shown } = journeys[line.journey];
    if (near) return !fits(near, journeys[line.journey]);
    return picked && (!shown || (single && !first("to" in line ? drawing.segments : drawing.stubs, line)));
  };
  const some = picked || !!near;
  // A bend starts below the row before, so that it crosses no other step.
  const turn = (from: number, to: number) => Math.max(y[to - 1] + (to - 1 === from ? 0 : NAME), y[to] - BEND);
  const bend = (from: number, to: number, x: number, end: number) => {
    const start = turn(from, to);
    const middle = (start + y[to]) / 2;
    return x === end ? `M${x} ${y[from]}V${y[to]}` : `M${x} ${y[from]}V${start}C${x} ${middle} ${end} ${middle} ${end} ${y[to]}`;
  };
  // The same curve as in `bend`.
  const along: Along = ({ from, to, x, end }, t) => {
    if (x === end) return [x, y[from] + (y[to] - y[from]) * t];
    const start = turn(from, to);
    const middle = (start + y[to]) / 2;
    const down = start - y[from];
    const straight = down / (down + (y[to] - start) * 1.25 || 1);
    if (t < straight) return [x, y[from] + (down * t) / straight];
    const u = (t - straight) / (1 - straight);
    const v = 1 - u;
    return [x * v * v * (v + 3 * u) + end * u * u * (3 * v + u), start * v ** 3 + 3 * u * v * middle + y[to] * u ** 3];
  };
  const across = (from: number, to: number, x: number, end: number) => {
    const corner = Math.min(8, Math.abs(x - end));
    return x === end ? `M${x} ${y[from]}V${y[to]}` : `M${x} ${y[from]}V${y[to] - corner}Q${x} ${y[to]} ${x + (end < x ? -corner : corner)} ${y[to]}H${end}`;
  };
  // Every line has a grey one below all the others. Fading a line out leaves
  // that, so what stands out is always over the rest.
  const lines = [...drawing.segments].sort((a, b) => Number(a.hot) - Number(b.hot) || Number(!!a.held) - Number(!!b.held)).map((s) => ({ s, d: bend(s.from, s.to, s.x, s.end) }));
  const visited = (row: number) => !some || drawing.segments.some((s) => (s.to === row || s.from === row) && !faint(s)) || drawing.stubs.some((s) => s.row === row && !faint(s));
  return (
    <>
      <svg aria-hidden="true" className={`strands ${old ? "old" : ""}`} style={{ "--thin": narrow ? 1 : 1.75, "--thick": narrow ? 2.5 : 3.5 } as CSSProperties} width={drawing.width} height={y.at(-1)! + NAME + 9}>
        {drawing.supplies.map((s, i) => (
          <path key={`p${i}`} className="supply" d={across(s.from, s.to, s.x, s.end)} />
        ))}
        {lines.map(({ d }, i) => (
          <path key={`u${i}`} className="under" d={d} />
        ))}
        {lines.map(({ s, d }, i) => (
          <path key={i} className={`strand ${s.held ? "held" : s.hot ? "hot" : ""} ${faint(s) ? "faint" : some ? "picked" : ""}`} d={d} />
        ))}
        {drawing.stubs.map((s, i) => {
          const end = y[s.row] + 24;
          const d = `M${s.x} ${y[s.row]}V${end}${s.held ? "" : s.stopped ? `M${s.x - 4} ${end}l8 8m0 -8l-8 8` : `M${s.x - 4} ${end}h8`}`;
          return (
            <g key={`s${i}`}>
              <path className="under" d={d} />
              <path className={`strand ${s.held ? "held" : s.stopped ? "hot" : "left"} ${faint(s) ? "faint" : ""}`} d={d} />
              {s.held && <rect className={`held-end ${faint(s) ? "faint" : ""}`} x={s.x - 3.5} y={end} width="7" height="7" rx="1.5" />}
            </g>
          );
        })}
        {drawing.supplies.map((s, i) => (
          <circle key={`d${i}`} className="supply-dot" cx={s.x} cy={y[s.from]} r={narrow ? 3 : 5} />
        ))}
        {drawing.stations.map((s) => (
          <rect key={s.row} className={`station ${s.empty ? "empty" : s.ends ? "ends" : ""} ${visited(s.row) ? "" : "faint"}`} x={s.from - side} width={s.to - s.from + 2 * side} y={y[s.row] - side / 1.5} height={side * 1.35} rx={side * 0.68} />
        ))}
      </svg>
      {!(single && !trail) && <Flow drawing={drawing} y={y} faint={faint} along={along} cue={cue} trail={single ? trail : undefined} run={run} narrow={narrow} onMoving={onMoving} />}
    </>
  );
}
