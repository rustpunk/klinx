import { Fragment, useEffect, useLayoutEffect, useMemo, useRef, useState } from "react";
import type { KeyboardEvent, PointerEvent } from "react";
import type { Counted } from "./api";
import { CARD, PORT, arrange, thread } from "./layout";
import type { Wire } from "./layout";
import { decided, how } from "./lineage";
import type { Path, Pin } from "./lineage";
import type { Pipeline, Stage } from "./pipeline";
import type { Mark } from "./Steps";
import { LOST, absent, count, does, doubt, hasProblem, list } from "./words";

const HEAD = 2 * PORT;
const ROW = 28;
const TALL = 44;
/** Fields a card lists before it offers the rest. */
const SOME = 6;
/** The smallest a graph is drawn unless all of it is asked for. Smaller is hard to read, and to hit. */
const LEGIBLE = 0.9;
/** Below this only the names are drawn, larger. */
const FAR = 0.65;

type Line = { field: string; says: string; role?: "value" | "decides"; top: number; height: number };
type Card = { stage: Stage; lines: Line[]; notes: string[]; more: number; height: number };

/** A long name may go on a second line after an underscore. */
const breaks = (name: string) =>
  name.split(/(?<=_)/).map((part, i) => (
    <Fragment key={i}>
      {i > 0 && <wbr />}
      {part}
    </Fragment>
  ));

export function Graph({
  pipeline,
  counted,
  filtered,
  stale,
  failed,
  copies,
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
  /** Only some records are asked for. */
  filtered: boolean;
  stale: boolean;
  failed: boolean;
  /** The steps where one record can be counted several times. */
  copies: Set<string>;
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
  const [whole, setWhole] = useState(false);

  const nobody = absent([...counted.values()], failed, copies);
  const { cards, drawing } = useMemo(() => {
    const cards = pipeline.stages.map((stage): Card => {
      const values = path?.fields.get(stage.name) ?? [];
      const deciders = path?.deciders.get(stage.name) ?? [];
      const on = [...values, ...deciders];
      const open = every || full.includes(stage.name);
      // While a field is followed, or all of the graph is shown, a card opened
      // only by being selected would hide more than it tells.
      const all = open || (stage.name === selected && !(whole && !path)) ? [...new Set([...fieldsOf(stage.name).map((f) => f.name), ...on])] : on;
      const some = path ? 0 : SOME;
      const shown = open || (some && all.length <= some + 1) ? all : all.filter((f, i) => i < some || on.includes(f));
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
  }, [pipeline, path, every, full, selected, whole, fieldsOf]);

  const frame = useRef<HTMLDivElement>(null);
  const [room, setRoom] = useState({ width: 0, height: 0 });
  useLayoutEffect(() => {
    const at = frame.current;
    if (!at) return;
    const watch = new ResizeObserver(() => setRoom({ width: at.offsetWidth, height: at.offsetHeight }));
    watch.observe(at);
    return () => watch.disconnect();
  }, []);
  const fit = room.width ? Math.min(1, room.width / drawing.width, room.height / drawing.height) : 1;
  const zoom = whole ? fit : Math.max(LEGIBLE, fit);
  useEffect(() => {
    frame.current?.querySelector("li[data-on] > .card-head")?.scrollIntoView({ block: "nearest", inline: "center" });
  }, [selected, room.width > 0]);
  /** Move the sheet by dragging the space between the cards. */
  const drag = (event: PointerEvent<HTMLDivElement>) => {
    const at = event.currentTarget;
    if (event.pointerType !== "mouse" || event.button || (event.target as Element).closest(".card")) return;
    const edge = at.getBoundingClientRect();
    if (event.clientX - edge.left > at.clientWidth || event.clientY - edge.top > at.clientHeight) return;
    const [x, y] = [at.scrollLeft + event.clientX, at.scrollTop + event.clientY];
    const pull = (e: globalThis.PointerEvent) => at.scrollTo(x - e.clientX, y - e.clientY);
    const stop = () => {
      at.removeEventListener("pointermove", pull);
      at.removeEventListener("lostpointercapture", stop);
    };
    at.setPointerCapture(event.pointerId);
    at.addEventListener("pointermove", pull);
    at.addEventListener("lostpointercapture", stop);
  };
  const move = (event: KeyboardEvent, index: number) => {
    const all = pipeline.stages;
    const ways: Record<string, () => number> = {
      ArrowDown: () => index + 1,
      ArrowUp: () => index - 1,
      ArrowLeft: () => all.findIndex((s) => s.name === all[index].inputs[0]?.stage),
      ArrowRight: () => all.findIndex((s) => s.inputs.some((n) => n.stage === all[index].name)),
    };
    const to = ways[event.key]?.();
    if (to === undefined) return;
    event.preventDefault();
    if (!all[to]) return;
    onSelect(all[to]);
    frame.current?.querySelectorAll<HTMLElement>(".card-head")[to]?.focus();
  };

  const card = new Map(cards.map((c) => [c.stage.name, c]));
  const box = (name: string) => drawing.boxes.get(name)!;
  const wire = new Map(drawing.wires.map((w) => [`${w.from} ${w.to}`, w]));
  const line = (stage: string, field: string) => card.get(stage)?.lines.find((l) => l.field === field);

  /** The wires from one step to another that is further on. */
  const between = (from: string, to: string) => {
    const ways = new Map<string, Wire[]>([[from, []]]);
    for (const [at, way] of ways) for (const w of drawing.wires) if (w.from === at && !ways.has(w.to)) ways.set(w.to, [...way, w]);
    return ways.get(to) ?? [];
  };

  /** From the right of a field, or of a heading, to the left of another. */
  const cable = (w: Wire, field: string | undefined, into: string | undefined, nth: number) => {
    const [a, b] = [box(w.from), box(w.to)];
    const start = field === undefined ? { top: PORT - ROW / 2 } : line(w.from, field);
    const end = into === undefined ? { top: 0 } : line(w.to, into);
    if (!start || !end) return;
    const beside = ((nth % 3) - 1) * 3;
    return thread([
      { x: a.x + CARD, y: a.y + start.top + ROW / 2 },
      ...w.by.map((p) => ({ x: p.x, y: p.y + beside })),
      { x: b.x, y: b.y + (into === undefined ? PORT : end.top + ROW / 2) },
    ]);
  };
  const cables = path && [
    ...path.values.map((l) => ({ ...l, into: l.into as string | undefined, dashed: false })),
    ...path.decisions.map((l) => ({ ...l, into: undefined, dashed: true })),
  ].flatMap((l, i) => {
    const direct = wire.get(`${l.from} ${l.to}`);
    return (direct ? [direct] : between(l.from, l.to)).flatMap((w, nth) => {
      const d = cable(w, nth ? undefined : l.field, l.into, i);
      return d ? [{ key: `${l.from} ${l.field} ${l.to} ${l.into ?? l.kind} ${nth}`, d, dashed: l.dashed }] : [];
    });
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
          <span className="hint">Select a field to follow it from start to end.</span>
        )}
      </div>
      <div className={`graph ${path ? "tracing" : ""} ${whole ? "whole" : ""} ${zoom < FAR ? "far" : ""}`} ref={frame} onPointerDown={drag}>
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
                  { x: box(w.from).x + CARD, y: box(w.from).y + PORT },
                  ...w.by,
                  { x: box(w.to).x, y: box(w.to).y + PORT },
                ])}
              />
            ))}
            {cables?.map((c) => <path key={c.key} className={`cable ${c.dashed ? "dashed" : ""}`} d={c.d} markerEnd="url(#tip)" />)}
          </svg>
          <ol aria-label="Steps and how they connect">
            {cards.map(({ stage, lines, notes, more, height }, i) => {
              const { x, y } = box(stage.name);
              const c = counted.get(stage.name);
              const lost = filtered && c?.followed === false;
              const none = filtered && !lost && !!c && !c.outcomes.some((o) => o.shown);
              const blank = lost ? LOST : none ? nobody : "";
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
                      <strong title={stage.name}>{breaks(stage.name)}</strong>
                      {blank ? (
                        <span className="number" title={blank}>
                          <span aria-hidden="true">–</span>
                          <span className="visually-hidden">. {blank}</span>
                        </span>
                      ) : (
                        c && (
                          <span className={`number ${stale ? "stale" : ""}`} title={doubt(c)}>
                            {doubt(c) && <span aria-hidden="true">≈ </span>}
                            {count(c.out)}
                            <span className="visually-hidden"> out{doubt(c) && `. ${doubt(c)}`}</span>
                          </span>
                        )
                      )}
                    </span>
                    <small>
                      {mark?.changed && <em>{mark.changed} </em>}
                      {mark?.idle ?? does(stage, pipeline)}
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
                      {lines.length ? `Show ${count(more)} more` : `Show ${count(more)} fields`}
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
