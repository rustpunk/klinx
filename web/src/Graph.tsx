import { Fragment, useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState } from "react";
import type { CSSProperties, KeyboardEvent, PointerEvent } from "react";
import type { Correlation, Counted, Outcome } from "./api";
import { costs, doomed, keyOf, waiting } from "./correlation";
import { HeldMark, KeyMark } from "./Correlation";
import { abreast, girth } from "./girth";
import { CARD, PORT, arrange, thread } from "./layout";
import type { Wire } from "./layout";
import { decided, how } from "./lineage";
import type { Path, Pin } from "./lineage";
import { calm } from "./motion";
import type { Pipeline, Stage } from "./pipeline";
import type { Mark } from "./Steps";
import { typeOf, LOST, absent, broke, count, does, doubt, hasProblem, isProblem, list, doubled, tally } from "./words";

const ROW = 28;
const TALL = 44;
/** What fits beside the edges of a card, for the room to keep for its texts. */
const LETTERS = 30;
/** The same for a name in large letters. */
const WIDE = 14;
/** Fields a card lists before it offers the rest. */
const SOME = 6;
/** The smallest a graph is drawn unless all of it is asked for. Smaller is hard to read, and to hit. */
const LEGIBLE = 0.9;
/** Below this only the names are drawn, larger. */
const FAR = 0.65;
/** A long pipeline is shown whole at first, if its names can be read then. */
const LONG = 8;
const READABLE = 0.5;
/** How thick the line with the most records is, and the room for lines that meet at a card. */
const THICK = { near: { span: 18, room: 22 }, far: { span: 34, room: 36 } };
/** The least height of the frame. */
const LOW = 220;

type Line = { field: string; says: string; role?: "value" | "decides"; /** It makes the correlation group. */ key?: boolean; top: number; height: number };
/** What became of the records at a step, or a branch whose records are not counted. */
type Row = { key: string; port?: string; outcome?: Outcome; n?: string; says: string; rest: string; bad: boolean; held?: boolean; top: number; height: number };
type Card = { stage: Stage; head: number; about: string; said: { text: string; bad: boolean; held?: boolean; height: number }[]; rows: Row[]; lines: Line[]; notes: string[]; more: number; height: number };

/** The lines a name takes in large letters, broken after its underscores. */
const nameLines = (name: string) => {
  let [n, left] = [1, WIDE];
  for (const { length } of name.split(/(?<=_)/)) {
    if (length > left && left < WIDE) [n, left] = [n + 1, WIDE];
    n += Math.ceil(length / WIDE) - 1;
    left -= length > WIDE ? length % WIDE : length;
  }
  return n;
};

/** The room for a text that may go on over some lines. */
const room = (text: string, most: number) => 10 + 18 * Math.min(most, Math.ceil(text.length / LETTERS));

/** A long name may go on a second line after an underscore. */
const breaks = (name: string) =>
  name.split(/(?<=_)/).map((part, i) => (
    <Fragment key={i}>
      {i > 0 && <wbr />}
      {part}
    </Fragment>
  ));

const SIDES = [
  ["left", "to the left", -1, 0],
  ["above", "above", 0, -1],
  ["below", "below", 0, 1],
  ["right", "to the right", 1, 0],
] as const;

/** The mark of a problem, beside its words. */
const Cross = () => (
  <svg aria-hidden="true" className="cross" width="11" height="11" viewBox="0 0 12 12">
    <path d="M2 2l8 8M10 2l-8 8" />
  </svg>
);

export function Graph({
  pipeline,
  counted,
  correlation,
  filtered,
  stale,
  failure,
  copies,
  certain,
  selected,
  picked,
  marks,
  fieldsOf,
  pin,
  path,
  onSelect,
  onOutcome,
  onPin,
}: {
  pipeline: Pipeline;
  counted: Map<string, Counted>;
  correlation?: Correlation | null;
  /** Only some records are asked for. */
  filtered: boolean;
  stale: boolean;
  /** What stopped the run that the counts are from, if something did. */
  failure?: string | null;
  /** The steps where one record can be counted several times. */
  copies: Set<string>;
  /** No chosen record came to a step that counts none. */
  certain: boolean;
  selected: string;
  /** The number that was chosen, if one was. */
  picked?: { stage: string; outcome: string };
  marks: Map<string, Mark>;
  fieldsOf: (stage: string) => { name: string }[];
  pin?: Pin;
  path?: Path;
  onSelect: (stage: Stage) => void;
  onOutcome: (stage: Stage, key: string) => void;
  /** Absent where fields cannot be followed. */
  onPin?: (pin: Pin) => void;
}) {
  const [every, setEvery] = useState(false);
  const [full, setFull] = useState<string[]>([]);
  const [chosen, setWhole] = useState<boolean>();
  const [over, setOver] = useState<string>();

  const at = useMemo(() => (failure ? broke(failure, pipeline.stages.map((s) => s.name), counted) : undefined), [failure, pipeline, counted]);
  const measure = useCallback((far: boolean, whole = far) => {
    const cards = pipeline.stages.map((stage): Card => {
      const c = counted.get(stage.name);
      const mark = marks.get(stage.name);
      const lost = filtered && c?.followed === false;
      const about = `${typeOf(stage)} · ${mark?.idle ?? does(stage, pipeline)}`;
      const said: Card["said"] = [];
      const say = (text: string, bad: boolean, most: number, held = false) => said.push({ text, bad, held, height: far ? 0 : room(text, most) });
      if (mark?.problem) say(mark.problem, true, 4);
      const ended = failure ? (mark?.ended?.says ?? (stage.name === at ? "The run failed here." : "")) : "";
      if (ended && !mark?.idle) say(ended, stage.name === at, 3);
      if (lost) say(LOST, false, 3);
      const cost = c && !lost && !failure && costs(c, correlation?.causes, !filtered);
      if (cost) say(cost, false, 3, true);
      const values = path?.fields.get(stage.name) ?? [];
      const deciders = path?.deciders.get(stage.name) ?? [];
      const keys = (stage.kind === "source" && keyOf(correlation, stage.name)?.fields) || [];
      const on = [...values, ...deciders, ...(path ? [] : keys)];
      const open = every || full.includes(stage.name);
      // While a field is followed, or all of the graph is shown, a card opened
      // only by being selected would hide more than it tells.
      const all = open || (stage.name === selected && !(whole && !path)) ? [...new Set([...fieldsOf(stage.name).map((f) => f.name), ...on])] : on;
      const some = path ? 0 : SOME;
      const shown = open || (some && all.length <= some + 1) ? all : all.filter((f, i) => i < some || on.includes(f));
      const notes = path ? decided(path, stage) : [];
      // Far away, a card holds its name, a number and what went wrong.
      const troubled = !!mark?.problem || stage.name === at || !!c?.outcomes.some((o) => isProblem(o) && (!filtered || o.shown));
      const head = far ? 44 + 26 * nameLines(stage.name) + (troubled ? 28 : 0) : 36 + 18 * (`${mark?.changed ?? ""} ${about}`.length > LETTERS ? 2 : 1);
      let y = head + said.reduce((n, s) => n + s.height, 0);
      const rows: Row[] = [];
      const row = (key: string, more: Omit<Row, "key" | "top" | "height">) => {
        const text = [more.n, more.says].filter(Boolean).join(" ") + (more.rest && `, ${more.rest}`);
        const height = far ? 0 : room(text, 2);
        rows.push({ key, ...more, top: y, height });
        y += height;
      };
      if (!lost) for (const o of c?.outcomes ?? []) row(o.key, { port: o.port, outcome: o, ...tally(o, c!, filtered, doubled(c!, copies)), bad: isProblem(o) && (!filtered || o.shown > 0), held: o.kind === "held" && (!filtered || o.shown > 0) });
      // A branch is named also where nothing is counted, for its line to begin at.
      for (const port of stage.ports) if (!rows.some((r) => r.port === port)) row(`port ${port}`, { port, says: `to ${port}`, rest: "", bad: false });
      y += notes.length * ROW;
      const lines = shown.map((field): Line => {
        const role = values.includes(field) ? "value" : deciders.includes(field) ? "decides" : undefined;
        const says = role === "value" ? how(path!, stage, field) : "";
        const line = { field, says, role, key: keys.includes(field), top: y, height: says ? TALL : ROW } as const;
        y += line.height;
        return line;
      });
      const more = all.length - shown.length;
      return { stage, head, about, said, rows, lines, notes, more, height: y + (more ? ROW : 0) + (lines.length || notes.length || rows.length || said.length ? 6 : 0) };
    });
    const drawing = arrange(pipeline, new Map(cards.map((c) => [c.stage.name, c.height])));
    // Branches are listed from top to bottom as the steps that read them are.
    for (const c of cards) {
      const to = (r: Row) => Math.min(...pipeline.stages.filter((s) => s.inputs.some((n) => n.stage === c.stage.name && n.port === r.port)).map((s) => drawing.boxes.get(s.name)!.y));
      const branches = c.rows.filter((r) => r.port).sort((a, b) => to(a) - to(b) || 0);
      let top = c.rows[0]?.top;
      c.rows = [...c.rows.filter((r) => !r.port), ...branches].map((r) => {
        const placed = { ...r, top };
        top += r.height;
        return placed;
      });
    }
    return { cards, drawing };
  }, [pipeline, counted, correlation, copies, marks, filtered, failure, at, path, every, full, selected, fieldsOf]);

  const frame = useRef<HTMLDivElement>(null);
  const [size, setSize] = useState({ width: 0, most: 0 });
  useLayoutEffect(() => {
    const at = frame.current;
    if (!at) return;
    const look = () => setSize({ width: at.offsetWidth, most: Math.round(innerHeight * 0.7) });
    const watch = new ResizeObserver(look);
    watch.observe(at);
    addEventListener("resize", look);
    return () => {
      watch.disconnect();
      removeEventListener("resize", look);
    };
  }, []);
  const fits = (d: { width: number; height: number }) => (size.width ? Math.min(1, size.width / d.width, size.most / d.height) : 1);
  const long = pipeline.stages.length > LONG;
  const away = useMemo(() => (chosen ?? long ? measure(true) : undefined), [measure, chosen, long]);
  const whole = chosen ?? (!!away && size.width > 0 && fits(away.drawing) >= READABLE);
  const near = useMemo(() => measure(false, whole), [measure, whole]);
  // Names and numbers need larger cards to be read from further away.
  const far = whole && fits(near.drawing) < FAR;
  const { cards, drawing } = (far && away) || near;
  const fit = fits(drawing);
  const zoom = whole ? fit : Math.max(LEGIBLE, fit);
  // As high as the drawing, but never so high that the details are out of reach.
  const wide = drawing.width * zoom > size.width + 1;
  const height = size.width ? Math.max(LOW, Math.min(size.most, Math.ceil(drawing.height * zoom) + (wide ? 16 : 0))) : LOW;

  const [beyond, setBeyond] = useState({ left: 0, right: 0, above: 0, below: 0 });
  /** Count the steps that are out of view, by the side they are on. */
  const survey = useCallback(() => {
    const at = frame.current;
    if (!at) return;
    const now = { left: 0, right: 0, above: 0, below: 0 };
    const [l, t] = [at.scrollLeft / zoom, at.scrollTop / zoom];
    const [r, b] = [l + at.clientWidth / zoom, t + at.clientHeight / zoom];
    for (const box of drawing.boxes.values()) {
      const side = box.x + CARD / 2 > r ? "right" : box.x + CARD / 2 < l ? "left" : box.y + PORT > b ? "below" : box.y + PORT < t ? "above" : undefined;
      if (side) now[side]++;
    }
    setBeyond((was) => (JSON.stringify(was) === JSON.stringify(now) ? was : now));
  }, [drawing, zoom]);
  useLayoutEffect(survey, [survey, size, height]);
  useEffect(() => {
    frame.current?.querySelector("li[data-on] > .card-head")?.scrollIntoView({ block: "nearest", inline: "center" });
  }, [selected, size.width > 0]);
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

  // Those that will be held back can be told from the others once one failed.
  const late = useMemo(() => doomed([...counted.values()]), [counted]);

  /** One line for each branch that is read. None of the records asked for, or
   * of all of them, took an idle one. */
  const wires = pipeline.stages.flatMap((s) =>
    s.inputs.flatMap(({ stage: from, port }, i) => {
      const w = wire.get(`${from} ${s.name}`);
      if (!w || s.inputs.some((n, k) => k < i && n.stage === from && n.port === port)) return [];
      const [a, b] = [counted.get(from), counted.get(s.name)];
      const row = card.get(from)!.rows.find((r) => (port ? r.port === port : false));
      const none = (c?: Counted) => filtered && !!c && c.followed !== false && !c.outcomes.some((o) => o.shown);
      // What a step keeps goes on beside its branches.
      const way = port ? row?.outcome : a?.outcomes.some((o) => o.port) ? a.outcomes.find((o) => !o.port && !o.ends) : undefined;
      // A copy of a chosen record can have gone this way, which is not known here.
      const unsure = filtered && (copies.has(from) || copies.has(s.name));
      const passed = way ? (filtered && !unsure ? way.shown : way.total) : a?.out;
      const idle = failure ? !a || !passed : (!unsure && (none(a) || none(b))) || (!!a && !(filtered && a.followed === false) && passed === 0);
      const start = row && !far ? row.top + row.height / 2 : PORT;
      const known = a && !failure && !path && !a.supply;
      return [
        {
          key: `${from} ${port ?? ""} ${s.name}`,
          from,
          to: s.name,
          port,
          idle,
          all: known ? (way ? way.total : a.outcomes.reduce((n, o) => n + (o.ends ? 0 : o.total), 0)) : undefined,
          // Undefined where the chosen records cannot be told from the others.
          chosen: known && !unsure && a.followed !== false ? (passed ?? 0) : undefined,
          start: { x: box(from).x + CARD, y: box(from).y + start },
          by: w.by,
          end: { x: box(s.name).x, y: box(s.name).y + PORT },
          own: !!row && !far,
          held: known && !unsure && late.has(from) ? (way ? (way.held ?? 0) : waiting(a)) : 0,
        },
      ];
    }),
  );
  const most = Math.max(1, ...wires.map((w) => w.all ?? 0));
  const { span, room: free } = far ? THICK.far : THICK.near;
  const thick = (n: number) => girth(n, most, span);
  // The thinnest are drawn last, over the others.
  const lines = abreast(wires, thick, free, far)
    .map((w) => {
      const shifted = (by: number) => thread([w.start, ...w.by, w.end].map((p) => ({ x: p.x, y: p.y + by })));
      // Those that will be held back run beside the others.
      const [good, held] = [thick((w.chosen ?? 0) - w.held), Math.max(w.held && 2, thick(w.held))];
      const gap = good && held ? 2 : 0;
      return { ...w, d: shifted(0), good: { width: good, d: shifted(-(held + gap) / 2) }, kept: { width: held, d: shifted((good + gap) / 2) } };
    })
    .sort((a, b) => (b.all ?? 0) - (a.all ?? 0));

  // Everything before and after the step that the pointer or the focus is on.
  const kin = useMemo(() => {
    if (!over || path) return;
    const reach = (from: "from" | "to", to: "from" | "to") => {
      const found = new Set([over]);
      for (const at of found) for (const w of drawing.wires) if (w[from] === at) found.add(w[to]);
      return found;
    };
    return [reach("from", "to"), reach("to", "from")];
  }, [over, path, drawing]);
  const aside = (w: { from: string; to: string }) => !!kin && !kin.some((k) => k.has(w.from) && k.has(w.to));

  const sheet = useRef<HTMLDivElement>(null);
  // Chosen records draw their way from the left to the right.
  const way = lines.map((w) => `${w.key} ${w.chosen}`).join();
  const drawn = useRef({ way, pipeline, far });
  useLayoutEffect(() => {
    const was = drawn.current;
    drawn.current = { way, pipeline, far };
    if (was.way === way || was.pipeline !== pipeline || was.far !== far || calm()) return;
    for (const line of sheet.current!.querySelectorAll<SVGPathElement>(".carried"))
      line.animate([{ strokeDasharray: "1 1", strokeDashoffset: 1 }, { strokeDasharray: "1 1", strokeDashoffset: 0 }], {
        duration: 280,
        delay: (Number(line.dataset.x) / drawing.width) * 420,
        easing: "cubic-bezier(.23, 1, .32, 1)",
        fill: "backwards",
      });
  }, [way, pipeline, far]);
  // A card that opens moves the others.
  const stood = useRef({ far, boxes: drawing.boxes });
  useLayoutEffect(() => {
    const was = stood.current;
    stood.current = { far, boxes: drawing.boxes };
    if (was.far !== far || was.boxes === drawing.boxes || calm()) return;
    let moved = false;
    sheet.current!.querySelectorAll<HTMLElement>(".card").forEach((el, i) => {
      const [a, b] = [was.boxes.get(cards[i].stage.name), box(cards[i].stage.name)];
      if (!a || (a.x === b.x && a.y === b.y)) return;
      moved = true;
      el.animate([{ transform: `translate(${a.x - b.x}px, ${a.y - b.y}px)` }, { transform: "none" }], { duration: 240, easing: "cubic-bezier(.23, 1, .32, 1)" });
    });
    if (moved) sheet.current!.querySelector("svg")!.animate([{ opacity: 0 }, { opacity: 1 }], { duration: 240, easing: "ease-in" });
  }, [drawing, far]);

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
          onPin && <span className="hint">Select a field to follow it from start to end.</span>
        )}
        {!path && lines.some((w) => w.all) && (
          <span className="legend hint">
            <svg aria-hidden="true" width="28" height="14">
              <path className="carried" d="M0 7H14" strokeWidth="12" />
              <path className="carried" d="M14 7H28" strokeWidth="3" />
            </svg>
            thicker lines carry more records
          </span>
        )}
        {!path && lines.some((w) => w.held) && (
          <span className="legend hint">
            <svg aria-hidden="true" width="28" height="14">
              <path className="held-back" d="M0 7H28" strokeWidth="6" />
            </svg>
            will be held back
          </span>
        )}
        {wires.some((w) => w.idle) && (
          <span className="legend hint">
            <svg aria-hidden="true" width="28" height="8">
              <line className="idle" x1="0" x2="28" y1="4" y2="4" />
            </svg>
            {failure ? "no records are known to have gone this way" : filtered ? "none of the chosen records went this way" : "no records went this way"}
          </span>
        )}
      </div>
      <div className={`graph ${path ? "tracing" : ""} ${whole ? "whole" : ""} ${far ? "far" : ""}`} style={{ height }} ref={frame} onPointerDown={drag} onScroll={survey}>
        <div ref={sheet} className={`sheet ${stale ? "stale" : ""}`} style={{ width: drawing.width, height: drawing.height, zoom }}>
          <svg aria-hidden="true" width={drawing.width} height={drawing.height}>
            <defs>
              <marker id="tip" viewBox="0 0 8 8" refX="7" refY="4" markerWidth="8" markerHeight="8" markerUnits="userSpaceOnUse" orient="auto">
                <path d="M0 0L8 4L0 8Z" />
              </marker>
            </defs>
            {/* All records in grey, and the chosen ones over them. */}
            {lines.map((w) => (
              <g key={w.key} className={aside(w) ? "aside" : ""}>
                <path className={`wire ${w.idle ? "idle" : w.all ? "bed" : ""}`} d={w.d} style={w.all && !w.idle ? { strokeWidth: thick(w.all) } : undefined} />
                {!w.idle && w.held > 0 && (
                  <path className="held-back" d={w.kept.d} style={{ strokeWidth: w.kept.width }}>
                    <title>{`${count(w.held)} from ${w.from} to ${w.to} will be held back`}</title>
                  </path>
                )}
                {!w.idle && !!w.chosen && w.chosen > w.held && (
                  <path className="carried" d={w.good.d} pathLength={1} data-x={w.start.x} style={{ strokeWidth: w.good.width }}>
                    <title>{`${count(w.chosen)} ${filtered && w.all ? `of ${count(w.all)} ` : ""}from ${w.from} to ${w.to}`}</title>
                  </path>
                )}
              </g>
            ))}
            {cables?.map((c) => <path key={c.key} className={`cable ${c.dashed ? "dashed" : ""}`} d={c.d} markerEnd="url(#tip)" />)}
          </svg>
          <ol aria-label="Steps and how they connect">
            {cards.map(({ stage, head, about, said, rows, lines, notes, more, height }, i) => {
              const { x, y } = box(stage.name);
              const c = counted.get(stage.name);
              const lost = filtered && c?.followed === false;
              const none = filtered && !lost && !!c && !c.outcomes.some((o) => o.shown);
              const blank = lost ? LOST : none ? absent(certain) : "";
              const mark = marks.get(stage.name);
              const on = stage.name === selected;
              const onPath = path?.fields.has(stage.name) || !!notes.length || path?.deciders.has(stage.name);
              const wrong = c?.outcomes.filter((o) => isProblem(o) && (!filtered || o.shown)) ?? [];
              // A step where records cannot be followed has no counts to name.
              const ill = rows.find((r) => r.bad);
              const trouble = stage.name === at ? "failed here" : mark?.problem ? "has a mistake" : wrong.length && ill ? `${ill.n} ${ill.says}` : "";
              const before = [...new Set(stage.inputs.map((n) => n.stage))];
              return (
                <li
                  key={stage.name}
                  data-on={on || undefined}
                  onPointerEnter={(e) => e.pointerType === "mouse" && setOver(stage.name)}
                  onPointerLeave={() => setOver(undefined)}
                  onFocus={(e) => e.target.matches(":focus-visible") && setOver(stage.name)}
                  onBlur={() => setOver(undefined)}
                  className={`card ${stage.kind === "composition" ? "shared" : ""} ${onPath ? "on-path" : ""} ${none ? "none" : ""}`}
                  style={{ left: x, top: y, width: CARD, height }}
                >
                  <button className="card-head" style={{ height: head }} aria-pressed={on} title={`${stage.name}. ${about}`} onClick={() => onSelect(stage)} onKeyDown={(e) => move(e, i)}>
                    <strong>{breaks(stage.name)}</strong>
                    {far ? (
                      <>
                        {blank ? (
                          <span className="number">
                            <span aria-hidden="true">–</span>
                            <span className="visually-hidden">. {blank}</span>
                          </span>
                        ) : (
                          c && (
                            <span className={`number ${stale ? "stale" : ""}`}>
                              {doubt(c) && <span aria-hidden="true">≈ </span>}
                              {count(c.out)} out<span className="visually-hidden">{doubt(c) && `. ${doubt(c)}`}</span>
                            </span>
                          )
                        )}
                        {trouble && (
                          <span className="wrong">
                            <Cross /> {trouble}
                          </span>
                        )}
                      </>
                    ) : (
                      <small>
                        {mark?.changed && <em>{mark.changed} </em>}
                        {about}
                      </small>
                    )}
                    {(mark?.problem || hasProblem(c)) && <span className="visually-hidden">. Has a problem</span>}
                    {before.length > 0 && <span className="visually-hidden">. After {list(before)}</span>}
                  </button>
                  {!far && said.map((s) => (
                    <p key={s.text} className={`said-here ${s.bad ? "wrong" : s.held ? "held" : ""}`} title={s.text} style={{ height: s.height }}>
                      {s.bad ? <Cross /> : s.held && <HeldMark />} {s.text}
                    </p>
                  ))}
                  {!far && rows.length > 0 && (
                    <div className={`tallies ${stale ? "stale" : ""}`}>
                      {rows.map((r) => {
                        const came = c && c.kind !== "aggregate" ? c.outcomes.reduce((n, o) => n + o.total, 0) : 0;
                        const part = r.outcome && came ? (r.outcome.shown / came) * 100 : 0;
                        const text = `${r.n ? `${r.n} ` : ""}${r.says}${r.rest && `, ${r.rest}`}`;
                        const look = `tally ${r.height > ROW ? "long" : ""} ${r.bad ? "wrong" : r.held ? "held" : ""} ${filtered && r.outcome && !r.outcome.shown ? "none" : ""}`;
                        const inside = (
                          <span>
                            {r.bad ? <Cross /> : r.held && <HeldMark />} {c && doubt(c) && <span aria-hidden="true">≈ </span>}
                            {r.n && <strong>{r.n}</strong>} {r.says}
                            {r.rest && <span className="rest">, {r.rest}</span>}
                          </span>
                        );
                        return r.outcome ? (
                          <button key={r.key} className={look} style={{ height: r.height, "--part": part ? `max(3px, ${part}%)` : "0px" } as CSSProperties} title={[text, c && doubt(c)].filter(Boolean).join(". ")} aria-pressed={picked?.stage === stage.name && picked.outcome === r.key} aria-label={`${stage.name}: show ${text}${c && doubt(c) ? `. ${doubt(c)}` : ""}`} onClick={() => onOutcome(stage, r.key)}>
                            {inside}
                          </button>
                        ) : (
                          <p key={r.key} className={look} style={{ height: r.height }} title={text}>
                            {inside}
                          </p>
                        );
                      })}
                    </div>
                  )}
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
                            className={`field ${l.role ?? ""} ${l.key ? "ties" : ""}`}
                            style={{ height: l.height }}
                            aria-pressed={pin?.stage === stage.name && pin.field === l.field}
                            title={l.says ? `${l.field}: ${l.says}` : l.field}
                            disabled={!onPin}
                            onClick={() => onPin?.({ stage: stage.name, field: l.field })}
                          >
                            <span>
                              {l.key && <KeyMark />}
                              {l.field}
                              {l.key && <span className="visually-hidden">, makes the correlation group</span>}
                            </span>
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
      {!whole && (beyond.left || beyond.right || beyond.above || beyond.below) > 0 && (
        <div className="beyond">
          {SIDES.map(([side, says, x, y]) =>
            beyond[side] ? (
              <button key={side} className="link" onClick={() => frame.current?.scrollBy({ left: x * frame.current.clientWidth * 0.8, top: y * frame.current.clientHeight * 0.8 })}>
                {count(beyond[side])} more {beyond[side] === 1 ? "step" : "steps"} {says}
              </button>
            ) : null,
          )}
        </div>
      )}
    </>
  );
}
