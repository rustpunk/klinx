import { useLayoutEffect, useState } from "react";
import type { CSSProperties, RefObject } from "react";
import type { Journey } from "./api";
import { fits, usePointed } from "./pointed";
import type { Drawing } from "./strands";

/** How far below the top of a row its name is. */
const NAME = 24;
const BEND = 60;

/** Where each row of the list is, kept up to date as rows open and wrap. */
function useRows(list: RefObject<HTMLOListElement | null>, count: number) {
  const [rows, setRows] = useState<number[]>([]);
  useLayoutEffect(() => {
    const items = [...(list.current?.children ?? [])].filter((c): c is HTMLElement => c instanceof HTMLLIElement);
    const measure = () => {
      const next = items.map((i) => i.offsetTop + NAME);
      setRows((now) => (now.join() === next.join() ? now : next));
    };
    measure();
    const watch = new ResizeObserver(measure);
    for (const item of items) watch.observe(item);
    return () => watch.disconnect();
  }, [list, count]);
  return rows;
}

export function Strands({
  drawing,
  journeys,
  list,
  steps,
  picked,
  old,
  narrow,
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
}) {
  const y = useRows(list, steps);
  const pointed = usePointed();
  if (y.length < steps) return null;
  const side = narrow ? 5 : 8;
  const near = pointed && journeys.some((j) => fits(pointed, j)) ? pointed : undefined;
  const faint = (journey: number) => (near ? !fits(near, journeys[journey]) : picked && !journeys[journey].shown);
  const some = picked || !!near;
  // A bend starts below the row before, so that it crosses no other step.
  const bend = (from: number, to: number, x: number, end: number) => {
    const start = Math.max(y[to - 1] + (to - 1 === from ? 0 : NAME), y[to] - BEND);
    const middle = (start + y[to]) / 2;
    return x === end ? `M${x} ${y[from]}V${y[to]}` : `M${x} ${y[from]}V${start}C${x} ${middle} ${end} ${middle} ${end} ${y[to]}`;
  };
  const across = (from: number, to: number, x: number, end: number) => {
    const turn = Math.min(8, Math.abs(x - end));
    return x === end ? `M${x} ${y[from]}V${y[to]}` : `M${x} ${y[from]}V${y[to] - turn}Q${x} ${y[to]} ${x + (end < x ? -turn : turn)} ${y[to]}H${end}`;
  };
  // Every line has a grey one below all the others. Fading a line out leaves
  // that, so what stands out is always over the rest.
  const lines = [...drawing.segments].sort((a, b) => Number(a.hot) - Number(b.hot)).map((s) => ({ ...s, d: bend(s.from, s.to, s.x, s.end) }));
  const visited = (row: number) => !some || drawing.segments.some((s) => (s.to === row || s.from === row) && !faint(s.journey)) || drawing.stubs.some((s) => s.row === row && !faint(s.journey));
  return (
    <svg aria-hidden="true" className={`strands ${old ? "old" : ""}`} style={{ "--thin": narrow ? 1 : 1.75, "--thick": narrow ? 2.5 : 3.5 } as CSSProperties} width={drawing.width} height={y.at(-1)! + NAME}>
      {drawing.supplies.map((s, i) => (
        <path key={`p${i}`} className="supply" d={across(s.from, s.to, s.x, s.end)} />
      ))}
      {lines.map((s, i) => (
        <path key={`u${i}`} className="under" d={s.d} />
      ))}
      {lines.map((s, i) => (
        <path key={i} className={`strand ${s.hot ? "hot" : ""} ${faint(s.journey) ? "faint" : some ? "picked" : ""}`} d={s.d} />
      ))}
      {drawing.stubs.map((s, i) => {
        const end = y[s.row] + 24;
        const d = `M${s.x} ${y[s.row]}V${end}${s.stopped ? `M${s.x - 4} ${end}l8 8m0 -8l-8 8` : `M${s.x - 4} ${end}h8`}`;
        return (
          <g key={`s${i}`}>
            <path className="under" d={d} />
            <path className={`strand ${s.stopped ? "hot" : "left"} ${faint(s.journey) ? "faint" : ""}`} d={d} />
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
  );
}
