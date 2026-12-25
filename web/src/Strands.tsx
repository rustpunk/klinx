import { useLayoutEffect, useState } from "react";
import type { CSSProperties, RefObject } from "react";
import type { Journey } from "./api";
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
  if (y.length < steps) return null;
  const side = narrow ? 5 : 8;
  const faint = (journey: number) => picked && journeys[journey].shown === 0;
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
  // What stands out is drawn last, over the rest.
  const lines = [...drawing.segments].sort((a, b) => Number(!faint(a.journey)) - Number(!faint(b.journey)) || Number(a.hot) - Number(b.hot));
  const visited = (row: number) => !picked || drawing.segments.some((s) => (s.to === row || s.from === row) && !faint(s.journey)) || drawing.stubs.some((s) => s.row === row && !faint(s.journey));
  return (
    <svg aria-hidden="true" className={`strands ${old ? "old" : ""}`} style={{ "--thin": narrow ? 1 : 1.75, "--thick": narrow ? 2.5 : 3.5 } as CSSProperties} width={drawing.width} height={y.at(-1)! + NAME}>
      {drawing.supplies.map((s, i) => (
        <path key={`p${i}`} className="supply" d={across(s.from, s.to, s.x, s.end)} />
      ))}
      {lines.map((s, i) => (
        <path key={i} className={`strand ${faint(s.journey) ? "faint" : s.hot ? "hot" : ""} ${picked && !faint(s.journey) ? "picked" : ""}`} d={bend(s.from, s.to, s.x, s.end)} />
      ))}
      {drawing.stubs.map((s, i) => {
        const end = y[s.row] + 24;
        return (
          <path
            key={`s${i}`}
            className={`strand ${faint(s.journey) ? "faint" : s.stopped ? "hot" : "left"}`}
            d={`M${s.x} ${y[s.row]}V${end}${s.stopped ? `M${s.x - 4} ${end}l8 8m0 -8l-8 8` : `M${s.x - 4} ${end}h8`}`}
          />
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
