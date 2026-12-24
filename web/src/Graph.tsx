import { useEffect, useLayoutEffect, useMemo, useRef, useState } from "react";
import type { KeyboardEvent } from "react";
import type { Counted } from "./api";
import { CARD, arrange, thread } from "./layout";
import type { Box, Point, Wire } from "./layout";
import { decided, how } from "./lineage";
import type { Path, Pin } from "./lineage";
import type { Pipeline, Stage } from "./pipeline";
import type { Mark } from "./Steps";
import { count, does, hasProblem, list } from "./words";

const HEAD = 56;
const ROW = 28;
const TALL = 44;
/** Fields a card lists before it offers the rest. */
const SOME = 12;

type Line = { field: string; says: string; role?: "value" | "decides"; top: number; height: number };
type Card = { stage: Stage; lines: Line[]; notes: string[]; more: number; height: number };

export function Graph({
  pipeline,
  counted,
  stale,
  selected,
  marks,
  fieldsOf,
  pin,
  path,
  onSelect,
  onPin,
}: {
  pipeline: Pipeline;
  counted: Map<string, Counted>;
  stale: boolean;
  selected: string;
  marks: Map<string, Mark>;
  fieldsOf: (stage: string) => { name: string }[];
  pin?: Pin;
  path?: Path;
  onSelect: (stage: Stage) => void;
  onPin: (pin: Pin) => void;
}) {
  const [every, setEvery] = useState(false);
  const [full, setFull] = useState<string[]>([]);

  const { cards, drawing } = useMemo(() => {
    const cards = pipeline.stages.map((stage): Card => {
      const values = path?.fields.get(stage.name) ?? [];
      const deciders = path?.deciders.get(stage.name) ?? [];
      const on = [...values, ...deciders];
      const all = every || stage.name === selected ? [...new Set([...fieldsOf(stage.name).map((f) => f.name), ...on])] : on;
      const shown = full.includes(stage.name) || all.length <= SOME + 1 ? all : all.filter((f, i) => i < SOME || on.includes(f));
      const notes = path ? decided(path, stage) : [];
      let y = HEAD + notes.length * ROW;
      const lines = shown.map((field): Line => {
        const role = values.includes(field) ? "value" : deciders.includes(field) ? "decides" : undefined;
        const says = role === "value" ? how(path!, stage, field) : "";
        const line = { field, says, role, top: y, height: says ? TALL : ROW } as const;
        y += line.height;
        return line;
      });
      const more = all.length - shown.length;
      return { stage, lines, notes, more, height: y + (more ? ROW : 0) + (lines.length || notes.length ? 6 : 0) };
    });
    return { cards, drawing: arrange(pipeline, new Map(cards.map((c) => [c.stage.name, c.height]))) };
  }, [pipeline, path, every, full, selected, fieldsOf]);

  const frame = useRef<HTMLDivElement>(null);
  const [whole, setWhole] = useState(false);
  const [room, setRoom] = useState({ width: 0, height: 0 });
  useLayoutEffect(() => {
    const at = frame.current;
    if (!at || !whole) return;
    const watch = new ResizeObserver(() => setRoom({ width: at.clientWidth, height: at.clientHeight }));
    watch.observe(at);
    return () => watch.disconnect();
  }, [whole]);
  const zoom = whole && room.width ? Math.min(1, room.width / drawing.width, room.height / drawing.height) : 1;
  useEffect(() => {
    frame.current?.querySelector("li[data-on]")?.scrollIntoView({ block: "nearest", inline: "nearest" });
  }, [selected]);
  const move = (event: KeyboardEvent, index: number) => {
    const step = event.key === "ArrowDown" ? 1 : event.key === "ArrowUp" ? -1 : 0;
    const next = pipeline.stages[index + step];
    if (!step || !next) return;
    event.preventDefault();
    onSelect(next);
    frame.current?.querySelectorAll<HTMLElement>(".card-head")[index + step]?.focus();
  };

  const card = new Map(cards.map((c) => [c.stage.name, c]));
  const box = (name: string) => drawing.boxes.get(name)!;
  const wire = new Map(drawing.wires.map((w) => [`${w.from} ${w.to}`, w]));
  const middle = (b: Box) => b.x + CARD / 2;
  const line = (stage: string, field: string) => card.get(stage)?.lines.find((l) => l.field === field);

  /** From the side of a field to the side of another, or to the top of a card. */
  const cable = (w: Wire, field: string, into: string | undefined, nth: number) => {
    const a = box(w.from);
    const b = box(w.to);
    const start = line(w.from, field);
    const end = into === undefined ? undefined : line(w.to, into);
    if (!start || (into !== undefined && !end)) return;
    const away = middle(w.by[0] ? { ...b, x: w.by[0].x - CARD / 2 } : b) - middle(a);
    const back = middle(a) - middle(b);
    const out = away < -CARD ? -1 : 1;
    const side = Math.abs(back) < CARD ? out : Math.sign(back);
    const gap = 9 + (nth % 3) * 6;
    const edge = (at: Box, s: number) => (s > 0 ? at.x + CARD : at.x);
    const x1 = edge(a, out);
    const y1 = a.y + start.top + 14;
    const points: Point[] = [{ x: x1 + out * gap, y: y1 + gap }, { x: x1 + out * gap, y: a.bottom }, ...w.by];
    const head = `M${x1} ${y1}Q${x1 + out * gap} ${y1} `;
    if (!end) return head + thread([...points, { x: middle(b) + (nth % 3) * 8, y: b.y }]).slice(1);
    const x2 = edge(b, side);
    const y2 = b.y + end.top + 14;
    return `${head}${thread([...points, { x: x2 + side * gap, y: b.top }, { x: x2 + side * gap, y: y2 - gap }]).slice(1)}Q${x2 + side * gap} ${y2} ${x2} ${y2}`;
  };
  const cables = path && [
    ...path.values.map((l) => ({ ...l, into: l.into as string | undefined, dashed: false })),
    ...path.decisions.map((l) => ({ ...l, into: undefined, dashed: true })),
  ].flatMap((l, i) => {
    const w = wire.get(`${l.from} ${l.to}`);
    const d = w && cable(w, l.field, l.into, i);
    return d ? [{ key: `${l.from} ${l.field} ${l.to} ${l.into ?? l.kind}`, d, dashed: l.dashed }] : [];
  });

  return (
    <>
      <div className="graph-tools">
        <label>
          <input type="checkbox" checked={every} onChange={(e) => setEvery(e.target.checked)} /> Fields on every step
        </label>
        <label>
          <input type="checkbox" checked={whole} onChange={(e) => setWhole(e.target.checked)} /> Fit the whole pipeline
        </label>
        {path ? (
          <span className="legend hint">
            <svg aria-hidden="true" width="28" height="8">
              <line x1="0" x2="28" y1="4" y2="4" />
            </svg>
            its value goes on
            <svg aria-hidden="true" width="28" height="8">
              <line className="dashed" x1="0" x2="28" y1="4" y2="4" />
            </svg>
            it only decides something
          </span>
        ) : (
          <span className="hint">Select a field to see everything it is made from and used for.</span>
        )}
      </div>
      <div className={`graph ${path ? "tracing" : ""} ${whole ? "whole" : ""}`} ref={frame}>
        <div className="sheet" style={{ width: drawing.width, height: drawing.height, zoom }}>
          <svg aria-hidden="true" width={drawing.width} height={drawing.height}>
            <defs>
              <marker id="tip" viewBox="0 0 8 8" refX="7" refY="4" markerWidth="8" markerHeight="8" markerUnits="userSpaceOnUse" orient="auto">
                <path d="M0 0L8 4L0 8Z" />
              </marker>
            </defs>
            {drawing.wires.map((w) => (
              <path
                key={`${w.from} ${w.to}`}
                className="wire"
                d={thread([
                  { x: middle(box(w.from)), y: box(w.from).y + box(w.from).height },
                  { x: middle(box(w.from)), y: box(w.from).bottom },
                  ...w.by,
                  { x: middle(box(w.to)), y: box(w.to).y },
                ])}
              />
            ))}
            {cables?.map((c) => <path key={c.key} className={`cable ${c.dashed ? "dashed" : ""}`} d={c.d} markerEnd="url(#tip)" />)}
          </svg>
          <ol aria-label="Steps and how they connect">
            {cards.map(({ stage, lines, notes, more, height }, i) => {
              const { x, y } = box(stage.name);
              const c = counted.get(stage.name);
              const mark = marks.get(stage.name);
              const on = stage.name === selected;
              const onPath = path?.fields.has(stage.name) || !!notes.length || path?.deciders.has(stage.name);
              const before = [...new Set(stage.inputs.map((n) => n.stage))];
              return (
                <li
                  key={stage.name}
                  data-on={on || undefined}
                  className={`card ${stage.kind === "composition" ? "shared" : ""} ${onPath ? "on-path" : ""} ${mark?.problem || hasProblem(c) ? "bad" : ""}`}
                  style={{ left: x, top: y, width: CARD, height }}
                >
                  <button className="card-head" style={{ height: HEAD }} aria-pressed={on} onClick={() => onSelect(stage)} onKeyDown={(e) => move(e, i)}>
                    <span>
                      <strong title={stage.name}>{stage.name}</strong>
                      {c && <span className={`number ${stale ? "stale" : ""}`}>{count(c.out)}<span className="visually-hidden"> out</span></span>}
                    </span>
                    <small>
                      {mark?.changed && <em>{mark.changed} </em>}
                      {does(stage)}
                    </small>
                    {(mark?.problem || hasProblem(c)) && <span className="visually-hidden">. Has a problem</span>}
                    {before.length > 0 && <span className="visually-hidden">. After {list(before)}</span>}
                  </button>
                  {notes.map((n) => (
                    <p key={n} className="note" title={n} style={{ height: ROW }}>
                      {n}
                    </p>
                  ))}
                  {lines.length > 0 && (
                    <ul aria-label={`Fields at ${stage.name}`}>
                      {lines.map((l) => (
                        <li key={l.field}>
                          <button
                            className={`field ${l.role ?? ""}`}
                            style={{ height: l.height }}
                            aria-pressed={pin?.stage === stage.name && pin.field === l.field}
                            title={l.says ? `${l.field}: ${l.says}` : l.field}
                            onClick={() => onPin({ stage: stage.name, field: l.field })}
                          >
                            <span>{l.field}</span>
                            {l.says && <small>{l.says}</small>}
                          </button>
                        </li>
                      ))}
                    </ul>
                  )}
                  {more > 0 && (
                    <button className="field link" style={{ height: ROW }} onClick={() => setFull([...full, stage.name])}>
                      Show {count(more)} more
                    </button>
                  )}
                </li>
              );
            })}
          </ol>
        </div>
      </div>
    </>
  );
}
