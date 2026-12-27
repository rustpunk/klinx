import { useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState } from "react";
import type { KeyboardEvent, PointerEvent, ReactNode } from "react";
import type { Counted, Journeys } from "./api";
import type { Point } from "./layout";
import { Counting, calm } from "./motion";
import { ABOVE, frame, kept, turned, zoomed } from "./orbit";
import type { Camera, Side, Spot } from "./orbit";
import type { Pipeline, Stage } from "./pipeline";
import { scene } from "./scene";
import type { Scene } from "./scene";
import { BRANCHES, TONE, flights, moves, plan, spur, sum, survey } from "./solids";
import type { Solid } from "./solids";
import type { Mark } from "./Steps";
import { settle, shadow } from "./tags";
import type { Tag } from "./tags";
import { typeOf, broke, count, doubled, doubt, list, outcome, tally } from "./words";

const COLOURS = ["--light", "--light-1", "--light-2", "--light-3", "--light-4", "--light-5", "--light-side", "--light-out", "--light-unmatched", "--light-stopped", "--light-held"];
/** Below this width there is room for fewer names, and long pipelines may run downwards. */
const NARROW = 720;
const SIDES: { wide: Side; tall: Side } = { wide: { around: -0.3, tilt: 0.72 }, tall: { around: 1.42, tilt: 1.2 } };
const TURN = Math.PI / 8;
/** Ways the key lists before it only counts them. */
const WAYS = 8;
/** Sheets that a step sends to its details. */
const SHEETS = 9;

const colour = (name: string, at: Element) => {
  const c = Object.assign(document.createElement("canvas"), { width: 1, height: 1 }).getContext("2d")!;
  c.fillStyle = getComputedStyle(at).getPropertyValue(name);
  c.fillRect(0, 0, 1, 1);
  return [...c.getImageData(0, 0, 1, 1).data].slice(0, 3).map((v) => v / 255);
};

type Run = { stages: Counted[]; journeys?: Journeys | null };

export default function Holo({
  pipeline,
  counted,
  journeys,
  before,
  filtered,
  stale,
  failure,
  copies,
  selected,
  picked,
  marks,
  onSelect,
  onOutcome,
  onGraph,
}: {
  pipeline: Pipeline;
  counted: Map<string, Counted>;
  journeys?: Journeys;
  /** The saved version, where the draft can be compared with it. */
  before?: Run;
  /** Only some records are asked for. */
  filtered: boolean;
  stale: boolean;
  /** What stopped the run that the counts are from, if something did. */
  failure?: string | null;
  /** The steps where one record can be counted several times. */
  copies: Set<string>;
  selected: string;
  /** The number that was chosen, if one was. */
  picked?: { stage: string; outcome: string };
  marks: Map<string, Mark>;
  onSelect: (stage: Stage) => void;
  onOutcome: (stage: Stage, key: string) => void;
  onGraph: () => void;
}) {
  const stage = useRef<HTMLDivElement>(null);
  const canvas = useRef<HTMLCanvasElement>(null);
  const lines = useRef<SVGSVGElement>(null);
  const tip = useRef<HTMLParagraphElement>(null);
  const view = useRef<Scene>(undefined);
  /** A lost drawing surface cannot be used again, so it gets a new one. */
  const [turn, setTurn] = useState(0);
  const [none, setNone] = useState(false);
  const [named, setNamed] = useState(true);
  const [above, setAbove] = useState(false);
  const [stacked, setStacked] = useState(false);

  const at = useMemo(() => (failure ? broke(failure, pipeline.stages.map((s) => s.name), counted) : undefined), [failure, pipeline, counted]);
  const seen = useMemo(() => survey(pipeline, counted, journeys, { failed: !!failure, filtered }), [pipeline, counted, journeys, failure, filtered]);
  const now = useMemo(() => plan(pipeline, seen, at), [pipeline, seen, at]);
  const steps = useMemo(() => new Map(pipeline.stages.map((s) => [s.name, s])), [pipeline]);
  const was = useMemo(() => before && new Map(before.stages.map((s) => [s.name, sum(survey(pipeline, new Map(before.stages.map((c) => [c.name, c])), undefined).stations.get(s.name)?.leaves ?? new Map()).total])), [before, pipeline]);

  /** How many records leave a step, or are written by it. */
  const leaving = useMemo(() => new Map([...seen.stations].map(([id, s]) => [id, sum(s.leaves)])), [seen]);
  /** Ways that records took, for the key and the names. */
  const ways = useMemo(
    () =>
      pipeline.stages.flatMap((s) => {
        const c = counted.get(s.name);
        const ended = new Map(seen.stations.get(s.name)?.ended.map((e) => [e.outcome.key, e.tone]));
        return (c?.outcomes ?? []).flatMap((o) => {
          const port = o.port ? s.ports.indexOf(o.port) : -1;
          const first = pipeline.stages.slice(0, pipeline.stages.indexOf(s)).reduce((n, b) => n + b.ports.length, 0);
          const tone = ended.get(o.key) ?? (o.kind === "unmatched" ? TONE.unmatched : port >= 0 ? TONE.branch + ((first + port) % BRANCHES) : undefined);
          return tone === undefined || !o.total ? [] : [{ stage: s, outcome: o, tone, ends: ended.has(o.key), says: outcome(o, s.kind), text: tally(o, c!, filtered, doubled(c!, copies)) }];
        });
      }),
    [pipeline, counted, seen, filtered, copies],
  );

  // Everything below is about the picture, which moves without React. It reads
  // what is current here, and only names are elements.
  const live = { now, leaving, ways, selected, marks, named, was, filtered, at, stale, steps, onSelect, onOutcome };
  const ref = useRef(live);
  ref.current = live;
  const tags = useRef(new Map<string, HTMLButtonElement>());
  const put = useRef(new Map<string, { end: "up" | "down"; x: number; y: number }>());
  /** Someone moved the camera, so it stays where it is. */
  const roamed = useRef(false);
  const side = useRef<Side>(undefined);
  const busy = useRef(false);
  const hover = useRef<string>(undefined);

  const size = () => ({ width: stage.current?.clientWidth ?? 0, height: stage.current?.clientHeight ?? 0 });
  const spots = (): Spot[] =>
    [...ref.current.now.places.values()].flatMap((p) => [-1, 1].flatMap((a) => [-1, 1].flatMap((b) => [0, p.top].map((y) => ({ x: p.x + (a * p.long) / 2, z: p.z + (b * p.wide) / 2, y })))));
  /** The camera that shows all of the pipeline, from the side it is seen from. */
  const whole = useCallback((from = side.current): Camera => {
    const { width, height } = size();
    const small = width < NARROW;
    const room = small ? { left: 34, right: 34, top: 40, bottom: 34 } : { left: 44, right: 44, top: 60, bottom: 48 };
    const [wide, tall] = [SIDES.wide, SIDES.tall].map((s) => frame(spots(), from ?? s, width, height, room));
    return !from && small && tall.zoom > wide.zoom * 1.15 ? tall : wide;
  }, []);

  const ends = (id: string): { up: Point; down: Point } => {
    const p = ref.current.now.places.get(id)!;
    const v = view.current!;
    const down = v.place(p.x, 0, p.z);
    return { up: v.place(p.x, p.top, p.z), down: { x: down.x, y: down.y + (p.wide / 2) * v.camera.zoom * Math.sin(v.camera.tilt) } };
  };

  /** Finds a place for the names, once the picture rests. */
  const name = useCallback(() => {
    const v = view.current;
    const { width, height } = size();
    if (!v || !width || v.travelling) return;
    const { now, leaving, ways, steps, selected, marks, named, was, at, filtered } = ref.current;
    const inner = (s: Solid) => {
      const mid = [0, 1, 2, 3, 4].map((i) => i / 4);
      const half = s.width / 2;
      return [s.y0, s.y0 + Math.max(s.h0, s.h1)].map((y) => {
        const edge = (by: number) => mid.map((t) => v.place(s.x0 + (s.x1 - s.x0) * t, y, s.z0 + (s.z1 - s.z0) * t * t * (3 - 2 * t) + by));
        return [...edge(-half), ...edge(half).reverse()];
      });
    };
    const walls = (s: Solid) => {
      if (s.look === "stream") return [];
      const feet = [[s.x0, -1], [s.x1, -1], [s.x1, 1], [s.x0, 1]].map(([x, z]) => [v.place(x, s.y0, s.z0 + (z * s.width) / 2), v.place(x, s.y0 + s.h0, s.z0 + (z * s.width) / 2)]);
      return feet.map(([a, b], i) => [a, b, feet[(i + 1) % 4][1], feet[(i + 1) % 4][0]]);
    };
    const covered = shadow(now.solids.filter((s) => s.look !== "frame").flatMap((s) => [...inner(s), ...walls(s)]), width, height);
    const way = new Map(ways.filter((w) => w.ends).map((w) => [spur(w.stage.name, w.outcome.key), w]));
    const readers = new Map<string, number>();
    for (const s of steps.values()) for (const i of s.inputs) readers.set(i.stage, (readers.get(i.stage) ?? 0) + 1);
    /** What someone looks for first. */
    const weight = (id: string) => {
      const w = way.get(id);
      if (w) return w.tone >= TONE.unmatched ? 60 : 12;
      const s = steps.get(id)!;
      const mark = marks.get(id);
      if (id === selected || id === hover.current) return 100;
      if (id === at || mark?.problem) return 90;
      if (mark?.changed || (was && !filtered && was.get(id) !== undefined && was.get(id) !== leaving.get(id)?.total)) return 80;
      if (!now.places.get(id)!.known) return s.kind === "sink" ? 7 : 3;
      return s.kind === "composition" ? 20 : s.kind === "route" || !readers.has(id) ? 15 : s.kind === "source" ? 14 : s.kind === "combine" || s.kind === "merge" || s.kind === "aggregate" ? 8 : 5;
    };
    const most = named ? Math.round((width < NARROW ? 7 : 12) * Math.max(1, v.camera.zoom / whole().zoom) ** 1.6) : 0;
    const all = [...tags.current].flatMap(([id, el]): Tag[] => (now.places.has(id) ? [{ id, width: el.offsetWidth, height: el.offsetHeight, weight: weight(id), must: id === selected || id === hover.current, ...ends(id) }] : []));
    const placed = new Map(settle(all, width, height, most, covered).map((p) => [p.id, p]));
    put.current = new Map();
    let drawn = "";
    for (const t of all) {
      const el = tags.current.get(t.id)!;
      const p = placed.get(t.id);
      el.toggleAttribute("data-away", !p);
      if (!p) continue;
      const to = t[p.end];
      put.current.set(t.id, { end: p.end, x: p.x - to.x, y: p.y - to.y });
      el.style.transform = `translate(${Math.round(p.x)}px, ${Math.round(p.y)}px)`;
      const x = Math.max(p.x + 2, Math.min(p.x + p.width - 2, to.x));
      drawn += `M${x} ${p.y > to.y ? p.y : p.y + p.height}L${to.x} ${to.y}`;
    }
    lines.current?.firstElementChild?.setAttribute("d", drawn);
    stage.current?.removeAttribute("data-moving");
    setAbove(v.camera.tilt > ABOVE - 0.15);
  }, [whole]);
  /** Names stay beside their blocks while a hand moves the picture. */
  const carry = useCallback(() => {
    for (const [id, p] of put.current) {
      const el = tags.current.get(id);
      if (!el || !ref.current.now.places.has(id)) continue;
      const to = ends(id)[p.end];
      el.style.transform = `translate(${Math.round(to.x + p.x)}px, ${Math.round(to.y + p.y)}px)`;
    }
  }, []);
  const rest = useRef(0);
  /** Names wait until nothing moves any more. */
  const later = useCallback((ms: number) => {
    clearTimeout(rest.current);
    rest.current = window.setTimeout(name, ms);
  }, [name]);

  useLayoutEffect(() => {
    const el = canvas.current;
    if (!el) return;
    let made: Scene | undefined;
    try {
      const at = stage.current!;
      made = scene(el, { ground: colour("--night", at), hot: colour("--light-1", at), tones: COLOURS.map((c) => colour(c, at)) }, calm, (trip) => {
        if (busy.current || trip !== "none") carry();
        if (trip === "over") later(0);
      });
    } catch (e) {
      console.warn(e);
    }
    if (!made) return setNone(true);
    const v = made;
    view.current = v;
    const lost = (e: Event) => {
      e.preventDefault();
      setTurn((n) => n + 1);
    };
    el.addEventListener("webglcontextlost", lost);
    const fit = () => {
      const { width, height } = size();
      setStacked(width > innerWidth * 0.9);
      v.resize(width, height);
      if (!roamed.current) v.camera = whole();
      later(0);
    };
    const watch = new ResizeObserver(fit);
    watch.observe(stage.current!);
    return () => {
      watch.disconnect();
      clearTimeout(rest.current);
      el.removeEventListener("webglcontextlost", lost);
      v.close();
      view.current = undefined;
      last.current = undefined;
    };
  }, [turn, carry, later, whole]);

  const last = useRef<{ counted: Map<string, Counted>; journeys?: Journeys; plan: typeof now; filtered: boolean }>(undefined);
  /** Where the picture stands once the records have moved. */
  const show = useCallback((from: typeof last.current) => {
    const v = view.current;
    if (!v) return;
    const { now } = ref.current;
    const moved = from && !from.filtered && !filtered && from.counted !== counted && from.counted.size && counted.size && !failure ? moves(pipeline, from, { counted, journeys }) : [];
    const { list: all, waits } = flights(moved, from?.plan ?? now, now);
    v.set(now.solids, now.record * now.row, all, waits);
    if (!roamed.current && size().width) {
      const to = whole();
      if (from) v.travel(to);
      else v.camera = to;
    }
    later(from && !calm() ? 420 : 0);
  }, [now, pipeline, counted, journeys, filtered, failure, later, whole]);
  useLayoutEffect(() => {
    show(last.current);
    last.current = { counted, journeys, plan: now, filtered };
  }, [show, turn]);

  const lights = useCallback((id?: string, solid?: Solid) => {
    const { selected } = ref.current;
    view.current?.light((s) => (solid ? s.step === solid.step && s.to === solid.to && s.port === solid.port && s.outcome === solid.outcome : id !== undefined && (id === s.step ? !s.to && !s.outcome : id === spur(s.step, s.outcome ?? ""))) || (s.step === selected && !s.to && !s.outcome));
  }, []);
  // The chosen step comes into sight, and has its name.
  useLayoutEffect(() => {
    const v = view.current;
    if (!v) return;
    lights();
    const { width, height } = size();
    const place = now.places.get(selected);
    if (place && roamed.current && width) {
      const p = v.place(place.x, place.top / 2, place.z);
      const edge = 70;
      const by = (at: number, most: number) => Math.max(0, edge - at) - Math.max(0, at - most + edge);
      const [x, y] = [by(p.x, width), by(p.y, height)];
      if (x || y) {
        v.travel({ ...v.camera, left: v.camera.left + x, top: v.camera.top + y }, 0.3);
        return;
      }
    }
    later(0);
  }, [selected, named, marks, lights, later, turn]);
  useLayoutEffect(() => view.current?.fade(stale), [stale, turn]);

  /** The camera goes there by itself, for a button or a key. */
  const go = (to: Camera, takes = 0.3) => {
    stage.current!.dataset.moving = "";
    view.current!.travel(to, takes);
  };
  const middle = () => ({ x: size().width / 2, y: size().height / 2 });
  const step = (change: (c: Camera) => Camera) => {
    const v = view.current;
    if (!v) return;
    roamed.current = true;
    const to = change(v.aim);
    side.current = { around: to.around, tilt: to.tilt };
    go(to);
  };
  const nearer = (by: number) => step((c) => zoomed(c, by, middle(), whole().zoom * 0.6));
  const round = (by: number) => step((c) => turned(c, by, 0, middle()));
  const all = () => {
    roamed.current = false;
    side.current = undefined;
    if (view.current) go(whole(), 0.45);
  };
  const over = () => {
    const v = view.current;
    if (!v) return;
    const to = above ? SIDES.wide.tilt : ABOVE;
    if (roamed.current) return step((c) => turned(c, 0, to - c.tilt, middle()));
    side.current = { around: v.aim.around, tilt: to };
    go(whole(), 0.45);
  };

  /** Its records leave a step as sheets, and become the rows beside it. */
  const pour = (id: string, tone: number) => {
    const details = stage.current!.closest(".split")?.querySelector(":scope > .details")?.getBoundingClientRect();
    const box = stage.current!.getBoundingClientRect();
    if (calm() || !details || details.left < box.right - 2) return;
    const p = ref.current.now.places.get(id)!;
    const { up, down } = ends(id);
    const wide = p.long * view.current!.camera.zoom;
    const sheet = document.createElement("div");
    sheet.className = "sheets night";
    sheet.setAttribute("aria-hidden", "true");
    document.body.append(sheet);
    const flown = Array.from({ length: SHEETS }, (_, i) => {
      const el = sheet.appendChild(document.createElement("i"));
      el.style.background = `var(${COLOURS[tone]})`;
      const row = { x: details.left + 20, y: Math.max(details.top, 0) + 130 + i * 32, width: details.width - 40, height: 28 };
      Object.assign(el.style, { left: `${row.x}px`, top: `${row.y}px`, width: `${row.width}px`, height: `${row.height}px` });
      const y = box.top + up.y + ((down.y - up.y) * (i + 0.5)) / SHEETS;
      const from = `translate(${box.left + up.x - wide / 2 - row.x}px, ${y - row.y}px) scale(${wide / row.width}, ${Math.max(0.08, (down.y - up.y) / SHEETS / row.height)})`;
      return el.animate([{ transform: from, opacity: 0.85 }, { opacity: 0.55, offset: 0.7 }, { transform: "none", opacity: 0 }], { duration: 380, delay: i * 14, easing: "cubic-bezier(.23, 1, .32, 1)", fill: "both" }).finished;
    });
    void Promise.allSettled(flown).then(() => sheet.remove());
  };

  const press = (id: string) => {
    const { ways, steps, onOutcome, onSelect } = ref.current;
    const way = ways.find((w) => w.ends && spur(w.stage.name, w.outcome.key) === id);
    if (way) return onOutcome(way.stage, way.outcome.key);
    const s = steps.get(id);
    if (!s) return;
    pour(id, [...(now.places.get(id)?.out.keys() ?? [])].at(-1) ?? TONE.plain);
    onSelect(s);
  };
  const pressed = (s: Solid) => {
    if (s.outcome) return press(spur(s.step, s.outcome));
    // A branch is chosen by the light that leaves for it.
    const way = s.to && s.port ? ways.find((w) => w.stage.name === s.step && w.outcome.port === s.port) : undefined;
    if (way) return onOutcome(way.stage, way.outcome.key);
    press(s.to && !now.places.get(s.to)?.known ? s.to : s.step);
  };

  const hands = useRef(new Map<number, Point>());
  const grip = useRef<{ start: Point; far: boolean; turn: boolean; pair?: ReturnType<typeof pair>; first?: ReturnType<typeof pair>; tilt?: boolean }>(undefined);
  const spot = (e: { clientX: number; clientY: number }, box = stage.current!.getBoundingClientRect()): Point => ({ x: e.clientX - box.left, y: e.clientY - box.top });
  const pair = () => {
    const [a, b] = [...hands.current.values()];
    return { x: (a.x + b.x) / 2, y: (a.y + b.y) / 2, apart: Math.hypot(a.x - b.x, a.y - b.y), angle: Math.atan2(b.y - a.y, b.x - a.x), a, b };
  };
  const box = useRef<DOMRect>(undefined);
  const roam = (to: Camera) => {
    const v = view.current!;
    const { width, height } = size();
    roamed.current = busy.current = true;
    stage.current!.dataset.held = "";
    v.camera = kept(to, [...now.places.values()].map((p) => ({ x: p.x, y: 0, z: p.z })), width, height);
    side.current = { around: to.around, tilt: to.tilt };
    clearTimeout(rest.current);
    rest.current = window.setTimeout(() => {
      busy.current = false;
      stage.current?.removeAttribute("data-held");
      name();
    }, 140);
  };
  const down = (e: PointerEvent<HTMLDivElement>) => {
    if (!view.current || (e.pointerType === "mouse" && e.button === 1)) return;
    if (!hands.current.size) box.current = stage.current!.getBoundingClientRect();
    hands.current.set(e.pointerId, spot(e, box.current));
    if (tip.current) tip.current.hidden = true;
    if (hands.current.size === 1) grip.current = { start: spot(e, box.current), far: false, turn: e.button === 2 || e.shiftKey || e.ctrlKey };
    else if (hands.current.size === 2) grip.current = { start: spot(e, box.current), far: true, turn: false, pair: pair(), first: pair() };
  };
  const move = (e: PointerEvent<HTMLDivElement>) => {
    const from = hands.current.get(e.pointerId);
    const v = view.current;
    if (!v) return;
    if (!from) return e.pointerType === "mouse" ? point(e) : undefined;
    const to = spot(e, box.current);
    hands.current.set(e.pointerId, to);
    const g = grip.current;
    if (!g) return;
    if (g.pair && g.first && hands.current.size === 2) {
      // Like a map: a pinch zooms, a twist turns, and two fingers up or down together tilt it.
      const [q, o, s] = [pair(), g.pair, g.first];
      let twist = q.angle - o.angle;
      twist -= Math.round(twist / (Math.PI * 2)) * Math.PI * 2;
      g.pair = q;
      if (g.tilt === undefined) {
        const [a, b] = [q.a.y - s.a.y, q.b.y - s.b.y];
        const grown = Math.abs(Math.log(q.apart / s.apart));
        if (Math.sign(a) === Math.sign(b) && Math.min(Math.abs(a), Math.abs(b)) > 12 && grown < 0.08 && Math.abs(q.x - s.x) < 14) g.tilt = true;
        else if (grown > 0.06 || Math.abs(q.angle - s.angle) > 0.1 || Math.hypot(q.x - s.x, q.y - s.y) > 18) g.tilt = false;
        else return;
      }
      const c = v.camera;
      if (g.tilt) return roam(turned(c, 0, (q.y - o.y) * 0.006, q));
      return roam(turned(zoomed({ ...c, left: c.left + q.x - o.x, top: c.top + q.y - o.y }, q.apart / o.apart, q, whole().zoom * 0.6), -twist, 0, q));
    }
    if (!g.far && Math.hypot(to.x - g.start.x, to.y - g.start.y) < 7) return;
    if (!g.far) e.currentTarget.setPointerCapture(e.pointerId);
    g.far = true;
    const c = v.camera;
    roam(g.turn ? turned(c, -(to.x - from.x) * 0.006, (to.y - from.y) * 0.006, middle()) : { ...c, left: c.left + to.x - from.x, top: c.top + to.y - from.y });
  };
  /** A drag that ends on a name does not press it. */
  const dragged = useRef(0);
  const up = (e: PointerEvent<HTMLDivElement>) => {
    if (!hands.current.delete(e.pointerId)) return;
    const g = grip.current;
    if (g?.far) dragged.current = e.timeStamp;
    if (hands.current.size) return void (grip.current = { start: [...hands.current.values()][0], far: true, turn: false });
    grip.current = undefined;
    if (!g || g.far || g.turn || e.type !== "pointerup" || e.target !== canvas.current) return;
    const hit = view.current?.pick(spot(e, box.current), e.pointerType === "mouse" ? 3 : 9);
    if (hit) pressed(hit);
  };
  /** Says what is under the mouse. */
  const point = (e: PointerEvent<HTMLDivElement>) => {
    const t = tip.current;
    const on = e.target === canvas.current ? view.current?.pick(spot(e)) : undefined;
    canvas.current!.style.cursor = on ? "pointer" : "";
    if (!t) return;
    t.hidden = !on;
    if (!on) return lights(hover.current);
    lights(undefined, on);
    t.textContent = tells(on);
    const { x, y } = spot(e);
    t.style.transform = `translate(${Math.min(x + 14, size().width - t.offsetWidth - 6)}px, ${y > 60 ? y - t.offsetHeight - 12 : y + 20}px)`;
  };
  const tells = (s: Solid) => {
    const r = s.records;
    const place = s.to ? `from ${s.step} to ${s.to}` : `at ${s.step}`;
    if (!r) return s.to ? `${s.step} to ${s.to}` : s.step;
    const n = filtered && r.shown !== r.total ? `${count(r.shown)} of ${count(r.total)}` : count(r.total);
    const kind = s.outcome ? ways.find((w) => w.stage.name === s.step && w.outcome.key === s.outcome)?.says : s.tone === TONE.unmatched ? "without a match" : s.tone >= TONE.branch && s.tone < TONE.branch + BRANCHES ? list([...new Set(ways.filter((w) => w.tone === s.tone && w.outcome.port).map((w) => w.outcome.port!))].slice(0, 3), "or") : "";
    return `${n} ${kind || (r.total === 1 ? "record" : "records")} ${place}`;
  };
  // React listens to the wheel in a way that cannot stop the page.
  useEffect(() => {
    const el = stage.current;
    if (!el || none) return;
    const wheel = (e: WheelEvent) => {
      const v = view.current;
      // Where the page goes on below, the wheel moves the page.
      if (!v || (stacked && !e.ctrlKey)) return;
      e.preventDefault();
      const by = Math.max(-80, Math.min(80, e.deltaY * (e.deltaMode ? 24 : 1)));
      roam(zoomed(v.camera, Math.exp(-by * (e.ctrlKey ? 0.012 : 0.0024)), spot(e), whole().zoom * 0.6));
    };
    el.addEventListener("wheel", wheel, { passive: false });
    return () => el.removeEventListener("wheel", wheel);
  });

  const keys = (event: KeyboardEvent<HTMLElement>, id: string) => {
    const all = pipeline.stages;
    const own = all.findIndex((s) => s.name === id.split("\n")[0]);
    const to: Record<string, () => number> = {
      ArrowDown: () => own + 1,
      ArrowUp: () => own - 1,
      ArrowLeft: () => all.findIndex((s) => s.name === all[own].inputs[0]?.stage),
      ArrowRight: () => all.findIndex((s) => s.inputs.some((n) => n.stage === all[own].name)),
    };
    const next = to[event.key] && all[to[event.key]()];
    if (to[event.key]) event.preventDefault();
    if (!next) return;
    onSelect(next);
    tags.current.get(next.name)?.focus({ preventScroll: true });
  };

  if (none)
    return (
      <div className="message">
        <p>This browser cannot draw in 3D here. The graph shows the same steps and numbers.</p>
        <button onClick={onGraph}>Open the graph</button>
      </div>
    );
  const chosen = counted.get(selected);
  const key = ways.slice(0, WAYS);
  const changed = !!before && !!was && !filtered && !failure && !stale && pipeline.stages.some((s) => was.get(s.name) !== leaving.get(s.name)?.total);
  return (
    <>
      <div className="graph-tools">
        <label>
          <input type="checkbox" checked={named} onChange={(e) => setNamed(e.target.checked)} /> Names
        </label>
        <div role="group" aria-label="Camera" className="camera">
          <button aria-label="Closer" title="Closer" onClick={() => nearer(1.5)}>+</button>
          <button aria-label="Further away" title="Further away" onClick={() => nearer(1 / 1.5)}>−</button>
          <button aria-label="Turn left" title="Turn left" onClick={() => round(-TURN)}>↺</button>
          <button aria-label="Turn right" title="Turn right" onClick={() => round(TURN)}>↻</button>
          <button aria-pressed={above} onClick={over}>From above</button>
          <button onClick={all}>Show all</button>
        </div>
        {changed && (
          <button
            className="link"
            onClick={() => {
              const old = new Map(before.stages.map((s) => [s.name, s]));
              const then = plan(pipeline, survey(pipeline, old, before.journeys ?? undefined));
              view.current?.set(then.solids, then.record * then.row);
              view.current?.finish();
              show({ counted: old, journeys: before.journeys ?? undefined, plan: then, filtered: false });
            }}
          >
            Replay your change
          </button>
        )}
        {counted.size > 0 && <span className="hint">The higher a block, the more records. {now.row === 1 ? "Each layer is one record." : `Each row of dots is ${count(now.row)} records.`}</span>}
      </div>
      <div
        ref={stage}
        className="stage night"
        onPointerDown={down}
        onPointerMove={move}
        onPointerUp={up}
        onPointerCancel={up}
        onPointerLeave={() => {
          if (tip.current) tip.current.hidden = true;
          lights(hover.current);
        }}
        onContextMenu={(e) => e.preventDefault()}
        onClickCapture={(e) => {
          if (e.timeStamp - dragged.current > 80) return;
          e.stopPropagation();
          e.preventDefault();
        }}
      >
        <canvas key={turn} ref={canvas} aria-hidden="true" />
        <svg ref={lines} aria-hidden="true">
          <path />
        </svg>
        <ol aria-label="Steps and how many records leave them">
          {pipeline.stages.flatMap((s) => {
            const c = counted.get(s.name);
            const known = !!now.places.get(s.name)?.known;
            const mark = marks.get(s.name);
            const { total: n, shown } = leaving.get(s.name)!;
            const by = was && !filtered && !failure && known && was.has(s.name) ? n - was.get(s.name)! : 0;
            const state = s.name === at ? "The run failed here" : mark?.problem ? "has a mistake" : (mark?.idle ?? (failure ? (mark?.ended?.short ?? "") : ""));
            const from = [...new Set(s.inputs.map((i) => i.stage))];
            const tag = (id: string, inside: ReactNode, look: string, on: boolean) => (
              <li key={id}>
                <button
                  ref={(el) => {
                    if (el) tags.current.set(id, el);
                    else tags.current.delete(id);
                  }}
                  className={`tag ${look}`}
                  data-away
                  aria-pressed={on}
                  tabIndex={id === selected ? 0 : -1}
                  onClick={() => press(id)}
                  onKeyDown={(e) => keys(e, id)}
                  onPointerEnter={(e) => e.pointerType === "mouse" && !hands.current.size && lights(id)}
                  onPointerLeave={() => lights()}
                  onFocus={(e) => {
                    if (!e.target.matches(":focus-visible")) return;
                    hover.current = id;
                    lights(id);
                    later(0);
                  }}
                  onBlur={() => {
                    hover.current = undefined;
                    lights();
                  }}
                >
                  {inside}
                </button>
              </li>
            );
            return [
              tag(
                s.name,
                <>
                  <span>{s.name}</span>
                  {known && c && (
                    <strong>
                      {doubt(c) && <span aria-hidden="true">≈ </span>}
                      <Counting>{filtered && c.followed !== false && shown !== n ? `${count(shown)} of ${count(n)}` : count(n)}</Counting>
                    </strong>
                  )}
                  {by !== 0 && <em>{by > 0 ? "+" : "−"}{count(Math.abs(by))}</em>}
                  {s.name === selected && <small>{typeOf(s)}</small>}
                  {state && <small>{state}</small>}
                  {from.length > 0 && <span className="visually-hidden">. After {list(from)}</span>}
                </>,
                s.name === at || mark?.problem ? "wrong" : known ? "" : "idle",
                s.name === selected,
              ),
              ...ways.filter((w) => w.stage === s && w.ends).map((w) =>
                tag(
                  spur(s.name, w.outcome.key),
                  <>
                    <strong>{w.text.n}</strong> <span>{w.says}</span>
                    <span className="visually-hidden"> at {s.name}</span>
                  </>,
                  w.tone === TONE.held ? "held" : w.tone === TONE.stopped ? "wrong" : w.tone === TONE.unmatched ? "unmatched" : "",
                  picked?.stage === s.name && picked.outcome === w.outcome.key,
                ),
              ),
            ];
          })}
        </ol>
        <p ref={tip} className="stage-tip" aria-hidden="true" hidden />
      </div>
      {stacked && (
        <div className="stage-step">
          <p>
            <strong>{selected}</strong> <span>{chosen ? list(chosen.outcomes.map((o) => tally(o, chosen, filtered, doubled(chosen, copies))).map(({ n, says }) => `${n} ${says}`.trim())) : failure ? marks.get(selected)?.ended?.says : "No records yet."}</span>
          </p>
          <button onClick={() => stage.current!.closest(".split")?.querySelector(":scope > .details")?.scrollIntoView({ behavior: calm() ? "auto" : "smooth", block: "start" })}>See its details</button>
        </div>
      )}
      {key.length > 0 && (
        <div role="group" aria-label="Where records went" className="ways">
          {key.map((w) => (
            <button key={`${w.stage.name} ${w.outcome.key}`} aria-pressed={picked?.stage === w.stage.name && picked.outcome === w.outcome.key} onClick={() => onOutcome(w.stage, w.outcome.key)}>
              <i className={w.tone === TONE.held ? "held" : ""} style={w.tone === TONE.held ? undefined : { background: `var(${COLOURS[w.tone]})` }} />
              <span>
                <strong>{w.text.n}</strong> {w.says} <small>at {w.stage.name}</small>
              </span>
            </button>
          ))}
          {ways.length > WAYS && <span className="hint">and {count(ways.length - WAYS)} more</span>}
        </div>
      )}
    </>
  );
}
