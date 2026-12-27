// The pipeline as solids of light. The height of a block is its number of
// records, so that it can be seen how many went which way. This is the whole
// layout: it draws nothing, and `scene.ts` knows nothing about pipelines.
import type { Counted, Journey, Journeys, Outcome } from "./api";
import { doomed } from "./correlation";
import { CARD, PORT, arrange } from "./layout";
import { driver } from "./pipeline";
import type { Pipeline } from "./pipeline";
import type { Flight, Ledge } from "./scene";
import { answered } from "./words";

/** What a layer is about. The scene has one colour for each. */
export const TONE = { plain: 0, branch: 1, side: 6, out: 7, unmatched: 8, stopped: 9, held: 10 } as const;
/** Branches after these get the first colours again. */
export const BRANCHES = 5;
/** Layers from the floor up. Trouble stands lowest, where it can be told from all sides. */
const STACK = [9, 10, 7, 8, 0, 1, 2, 3, 4, 5, 6];

/** Some records, of which `shown` are among those that were chosen. */
export type Amount = { total: number; shown: number };
/** Records by tone. */
export type Pile = Map<number, Amount>;
export type Station = {
  name: string;
  /** False where the run says nothing about this step. */
  known: boolean;
  arrives: Pile;
  leaves: Pile;
  /** Records that end here without having been written. */
  ended: (Amount & { outcome: Outcome; tone: number })[];
};
export type Stream = { from: string; to: string; port?: string; lookup: boolean; /** Undefined where it is not known. */ pile?: Pile };
export type Survey = { stations: Map<string, Station>; streams: Stream[] };

const put = (pile: Pile, tone: number, { total, shown }: Amount) => {
  const had = pile.get(tone);
  if (total) pile.set(tone, { total: (had?.total ?? 0) + total, shown: (had?.shown ?? 0) + shown });
};
export const sum = (pile: Pile): Amount => [...pile.values()].reduce((a, b) => ({ total: a.total + b.total, shown: a.shown + b.shown }), { total: 0, shown: 0 });

/** Tells the tone of a record at each step of its way: that of the branch it took last, unless something went wrong. */
export function tones(pipeline: Pipeline, counted: Map<string, Counted>) {
  const branch = new Map<string, number>();
  for (const s of pipeline.stages) for (const port of s.ports) branch.set(`${s.name}\n${port}`, TONE.branch + (branch.size % BRANCHES));
  const own = (stage: string, o?: Outcome) => {
    if (o?.kind === "stopped") return TONE.stopped;
    if (o?.kind === "held") return TONE.held;
    if (o?.kind === "left_out") return TONE.out;
    if (o?.kind === "unmatched") return TONE.unmatched;
    return o?.port ? branch.get(`${stage}\n${o.port}`) : undefined;
  };
  const known = new Map([...counted.values()].flatMap((c) => c.outcomes.map((o) => [`${c.name}\n${o.key}`, own(c.name, o)] as const)));
  const late = doomed([...counted.values()]);
  return {
    own: (c: Counted, o: Outcome) => (c.supply ? TONE.side : (own(c.name, o) ?? TONE.plain)),
    along: (way: Journey["way"]) => {
      let tone: number = TONE.plain;
      const held = way.some(([stage, key]) => known.get(`${stage}\n${key}`) === TONE.held);
      return way.map(([stage, key]) => {
        if (held && late.has(stage)) return TONE.held;
        const next = key === null ? undefined : known.get(`${stage}\n${key}`);
        // A record without a match stays one, whichever branch it takes.
        if (next !== undefined && (tone !== TONE.unmatched || next === TONE.stopped || next === TONE.held || next === TONE.out)) tone = next;
        return tone;
      });
    },
  };
}

/** A failed run has no numbers for the steps it did not finish. */
export const finished = (c: Counted | undefined, failed: boolean) => !!c && (!failed || answered(c));

/** What came to each step and what went on, as far as the run tells. */
export function survey(pipeline: Pipeline, counted: Map<string, Counted>, journeys: Journeys | undefined, { failed = false, filtered = false } = {}): Survey {
  const { own, along } = tones(pipeline, counted);
  // Only a complete list of journeys adds up to the numbers of the steps.
  const parts = new Map<string, Pile>();
  if (journeys && journeys.all === journeys.list.length)
    for (const j of journeys.list) {
      const tone = along(j.way);
      j.way.forEach(([stage, key], i) => {
        const at = `${stage}\n${key}`;
        if (!parts.has(at)) parts.set(at, new Map());
        put(parts.get(at)!, tone[i], { total: j.count, shown: filtered ? (j.shown ?? NaN) : j.count });
      });
    }
  const pileOf = (c: Counted, o: Outcome): Pile => {
    const shown = filtered ? o.shown : o.total;
    const split = c.supply ? undefined : parts.get(`${c.name}\n${o.key}`);
    if (split) {
      const all = sum(split);
      if (all.total === o.total && all.shown === shown) return split;
    }
    return o.total ? new Map([[own(c, o), { total: o.total, shown }]]) : new Map();
  };
  const join = (piles: Pile[]) => {
    const all: Pile = new Map();
    for (const p of piles) for (const [tone, n] of p) put(all, tone, n);
    return all;
  };

  const names = new Set(pipeline.stages.map((s) => s.name));
  const streams = pipeline.stages.flatMap((s) =>
    s.inputs.flatMap(({ stage: from, port }, i): Stream[] => {
      if (!names.has(from) || s.inputs.some((n, k) => k < i && n.stage === from && n.port === port)) return [];
      const [a, b] = [counted.get(from), counted.get(s.name)];
      const lookup = b?.inputs.find((n) => n.stage === from)?.lookup ?? (s.kind === "combine" && s.inputs[i] !== driver(s));
      if (!a || !finished(a, failed)) return [{ from, to: s.name, port, lookup }];
      const on = a.outcomes.filter((o) => !o.ends);
      const some = port ? on.filter((o) => o.port === port) : on.filter((o) => !o.port);
      const way = some.length || port ? some : on;
      return [{ from, to: s.name, port, lookup, pile: join(way.map((o) => pileOf(a, o))) }];
    }),
  );
  const stations = new Map(
    pipeline.stages.map(({ name }): [string, Station] => {
      const c = counted.get(name);
      if (!c || !finished(c, failed)) return [name, { name, known: false, arrives: new Map(), leaves: new Map(), ended: [] }];
      const came = streams.filter((w) => w.to === name && !w.lookup && w.pile).map((w) => w.pile!);
      const on = c.outcomes.filter((o) => !o.ends || o.kind === "written");
      const leaves = join(on.map((o) => pileOf(c, o)));
      const ended = c.outcomes.filter((o) => o.ends && o.kind !== "written" && o.total).map((o) => ({ outcome: o, tone: own(c, o), total: o.total, shown: filtered ? o.shown : o.total }));
      let arrives = c.kind === "source" ? join(c.outcomes.map((o) => pileOf(c, o))) : join(came);
      // The step before can have been counted in another way. What this one received is what came.
      if (c.kind !== "source" && sum(arrives).total !== c.received) arrives = c.received ? new Map([[TONE.plain, { total: c.received, shown: filtered ? sum(join(c.outcomes.map((o) => pileOf(c, o)))).shown : c.received }]]) : new Map();
      return [name, { name, known: true, arrives, leaves, ended }];
    }),
  );
  return { stations, streams };
}

/** A block, a stream or a frame. It runs along x, and its two ends can differ in place and height. */
export type Solid = {
  key: string;
  step: string;
  /** The step a stream goes to, and the branch it takes. */
  to?: string;
  port?: string;
  records?: Amount;
  /** What ended here, for a block of such records. */
  outcome?: string;
  tone: number;
  look: "block" | "stream" | "frame" | "broken" | "failed" | "held";
  x0: number;
  x1: number;
  z0: number;
  z1: number;
  y0: number;
  y1: number;
  h0: number;
  h1: number;
  width: number;
  /** The height of the whole step. */
  tall: number;
  /** Not among the chosen records. */
  faint?: boolean;
};
type Layer = { y: number; height: number };
export type Place = { x: number; z: number; long: number; wide: number; top: number; known: boolean; into: Map<number, Layer>; out: Map<number, Layer> };
export type Plan = { solids: Solid[]; places: Map<string, Place>; /** The height of one record, and the records in one row of dots. */ record: number; row: number };

const HIGH = 2.3;
/** Fewer records than this height tells are still to be seen. */
const LEAST = 0.05;
const HOLLOW = 0.45;
const LONG = 0.8;
const [ACROSS, ASIDE] = [1.75, 1.7];
/** Between a step and its streams, so that each step stands on its own. */
const AIR = 0.13;
const THIN = 0.26;
const SPUR = { x: 0.95, z: 0.78, size: 0.42 };
/** The ends of the records of one outcome have a name of their own. */
export const spur = (step: string, outcome: string) => `${step}\n${outcome}`;

/** A round number of records for each row of dots, about forty rows for the highest block. */
export function rowOf(most: number) {
  const ten = 10 ** Math.floor(Math.log10(Math.max(1, most / 40)));
  return Math.max(1, ([1, 2, 5, 10].find((n) => n * ten >= most / 40) ?? 10) * ten);
}

export function plan(pipeline: Pipeline, { stations, streams }: Survey, failedAt?: string): Plan {
  const { boxes, wires } = arrange(pipeline, new Map(pipeline.stages.map((s) => [s.name, 100])));
  const most = Math.max(1, ...[...stations.values()].flatMap((s) => [sum(s.arrives).total, sum(s.leaves).total]));
  const record = HIGH / most;
  const tall = (n: number) => (n ? Math.max(LEAST, n * record) : 0);
  const layers = (pile: Pile) => {
    let y = 0;
    const at = new Map<number, Layer>();
    for (const tone of STACK) {
      const n = pile.get(tone);
      if (!n) continue;
      at.set(tone, { y, height: tall(n.total) });
      y += tall(n.total);
    }
    return { at, top: y };
  };
  // The layout of the graph, seen from above: a column is a step along x, a card a step along z.
  const across = (x: number) => ((x - 24) / 288) * ACROSS;
  const aside = (y: number) => ((y - 24) / 124) * ASIDE;

  const solids: Solid[] = [];
  const places = new Map<string, Place>();
  const add = (s: Omit<Solid, "tall" | "z1" | "y1" | "h1"> & Partial<Solid>) => solids.push({ z1: s.z0, y1: s.y0, h1: s.h0, tall: 1, ...s, ...(s.tone === TONE.held && { look: "held" as const }) });
  /** One layer, with the chosen records below the others. */
  const layer = (n: Amount, solid: Parameters<typeof add>[0]) => {
    const s = { ...solid, records: n };
    if (n.shown === n.total) return add(s);
    const share = n.shown ? Math.max(0.12, n.shown / n.total) : 0;
    const [low, low1] = [s.h0 * share, (s.h1 ?? s.h0) * share];
    if (share) add({ ...s, h0: low, h1: low1 });
    if (share < 1) add({ ...s, key: `${s.key} others`, y0: s.y0 + low, y1: (s.y1 ?? s.y0) + low1, h0: s.h0 - low, h1: (s.h1 ?? s.h0) - low1, faint: true });
  };

  for (const { name, known, arrives, leaves, ended } of stations.values()) {
    const box = boxes.get(name)!;
    const [x, z] = [across(box.x), aside(box.y)];
    const [a, b] = [layers(arrives), layers(leaves)];
    const top = Math.max(a.top, b.top);
    const failed = name === failedAt;
    places.set(name, { x, z, long: LONG, wide: LONG, top: known ? top : HOLLOW, known, into: a.at, out: b.at });
    const [x0, x1] = [x - LONG / 2, x + LONG / 2];
    // A step that no record came to has a flat frame. One that never ran is broken.
    if (!known) add({ key: `${name} hollow`, step: name, tone: failed ? TONE.stopped : TONE.plain, look: failed ? "failed" : "broken", x0, x1, z0: z, y0: 0, h0: HOLLOW, width: LONG });
    if (!known) continue;
    const same = JSON.stringify([...arrives]) === JSON.stringify([...leaves]);
    for (const [half, pile, at, from, to] of same ? ([["", arrives, a.at, x0, x1]] as const) : ([["in", arrives, a.at, x0, x], ["out", leaves, b.at, x, x1]] as const))
      for (const [tone, l] of at) layer(pile.get(tone)!, { key: `${name} ${tone} ${half}`, step: name, tone, look: "block", x0: from, x1: to, z0: z, y0: l.y, h0: l.height, width: LONG, tall: top });
    add({ key: `${name} frame`, step: name, tone: failed ? TONE.stopped : TONE.plain, look: failed ? "failed" : "frame", x0: x0 - 0.1, x1: x1 + 0.1, z0: z, y0: 0, h0: Math.max(top + 0.1, 0.16), width: LONG + 0.2 });
    ended.forEach((e, i) => {
      const id = spur(name, e.outcome.key);
      const [sx, sz, half, height] = [x + SPUR.x + i * 0.5, z + SPUR.z, SPUR.size / 2, tall(e.total)];
      places.set(id, { x: sx, z: sz, long: SPUR.size, wide: SPUR.size, top: height, known: true, into: new Map([[e.tone, { y: 0, height }]]), out: new Map() });
      layer(e, { key: `${id} way`, step: name, outcome: e.outcome.key, tone: e.tone, look: "stream", x0: x1 + AIR, x1: Math.max(x1 + AIR + 0.1, sx - half - 0.06), z0: z + LONG / 4, z1: sz, y0: 0, h0: height, width: THIN * 0.7 });
      layer(e, { key: id, step: name, outcome: e.outcome.key, tone: e.tone, look: "block", x0: sx - half, x1: sx + half, z0: sz, y0: 0, h0: height, width: SPUR.size, tall: height });
    });
  }
  const by = new Map(wires.map((w) => [`${w.from} ${w.to}`, w.by]));
  for (const s of streams) {
    const [f, t] = [places.get(s.from)!, places.get(s.to)!];
    // The places it passes between the two steps, in pairs that are level.
    const points = [{ x: f.x + f.long / 2 + AIR, z: f.z }, ...(by.get(`${s.from} ${s.to}`) ?? []).map((p) => ({ x: across(p.x % 288 > 100 ? p.x - CARD : p.x) + (p.x % 288 > 100 ? 0.4 : -0.4), z: aside(p.y - PORT) })), { x: t.x - t.long / 2 - AIR, z: t.z }];
    const pieces = points.slice(1).map((to, i) => ({ from: points[i], to, at: i / (points.length - 1), end: (i + 1) / (points.length - 1) }));
    const key = `${s.from}>${s.to} ${s.port ?? ""}`;
    const empty = !s.pile || !sum(s.pile).total || !t.known;
    pieces.forEach((p, i) => {
      const place = { step: s.from, to: s.to, port: s.port, x0: p.from.x, x1: Math.max(p.from.x + 0.05, p.to.x), z0: p.from.z, z1: p.to.z };
      if (empty) return add({ key: `${key} hollow ${i}`, ...place, tone: TONE.plain, look: "broken", y0: 0, h0: 0.03, width: THIN * 0.8 });
      const own = layers(s.pile!).at;
      for (const [tone, l] of own) {
        // It leaves and arrives at the height that these records have there.
        const [y0, y1] = [f.out.get(tone)?.y ?? l.y, s.lookup ? l.y : (t.into.get(tone)?.y ?? l.y)];
        const level = (at: number) => y0 + (y1 - y0) * at;
        layer(s.pile!.get(tone)!, { key: `${key} ${tone} ${i}`, ...place, tone, look: "stream", y0: level(p.at), y1: level(p.end), h0: l.height, width: s.lookup ? THIN * 0.8 : THIN });
      }
    });
  }
  return { solids, places, record, row: rowOf(most) };
}

/** Records that another step, or another tone, awaits since a change. */
export type Move = { from: { step: string; tone: number }; /** Undefined where they come no further. */ to?: { step: string; tone: number }; records: number };

type Went = { way: Journey["way"]; tone: number[]; left: number };
/**
 * Which records took another way after a change. Only how many went each way is
 * known of both runs, so records that changed places are paired by how long
 * they went together.
 */
export function moves(pipeline: Pipeline, before: { counted: Map<string, Counted>; journeys?: Journeys }, after: { counted: Map<string, Counted>; journeys?: Journeys }): Move[] {
  if (!before.journeys || !after.journeys || [before.journeys, after.journeys].some((j) => j.all !== j.list.length)) return [];
  const [was, now] = [new Map(before.journeys.list.map((j) => [JSON.stringify(j.way), j])), new Map(after.journeys.list.map((j) => [JSON.stringify(j.way), j]))];
  const [old, next] = [tones(pipeline, before.counted), tones(pipeline, after.counted)];
  const less = (all: typeof was, other: typeof was, along: typeof old.along): Went[] => [...all].flatMap(([key, j]) => ((other.get(key)?.count ?? 0) < j.count ? [{ way: j.way, tone: along(j.way), left: j.count - (other.get(key)?.count ?? 0) }] : []));
  const [lost, gained] = [less(was, now, old.along), less(now, was, next.along)];
  const together = (a: Went, b: Went) => {
    let n = 0;
    while (n < a.way.length && n < b.way.length && a.way[n][0] === b.way[n][0] && a.way[n][1] === b.way[n][1]) n++;
    return a.way[0]?.[0] === b.way[0]?.[0] ? n + 1 : 0;
  };
  const found = new Map<string, Move>();
  const move = (from: Move["from"], to: Move["to"], records: number) => {
    const key = JSON.stringify([from, to]);
    const had = found.get(key);
    if (had) had.records += records;
    else found.set(key, { from, to, records });
  };
  const pairs = lost.flatMap((a) => gained.map((b) => ({ a, b, near: together(a, b) }))).filter((p) => p.near).sort((p, q) => q.near - p.near);
  for (const { a, b } of pairs) {
    const n = Math.min(a.left, b.left);
    if (!n) continue;
    a.left -= n;
    b.left -= n;
    const at = (w: Went, step: string) => ({ step, tone: w.tone[w.way.findIndex(([s]) => s === step)] });
    const [then, since] = [a.way.map(([s]) => s), b.way.map(([s]) => s)];
    const [went, came] = [then.filter((s) => !since.includes(s)), since.filter((s) => !then.includes(s))];
    for (const s of since) if (then.includes(s) && at(a, s).tone !== at(b, s).tone) move(at(a, s), at(b, s), n);
    for (let i = 0; i < Math.max(went.length, came.length); i++) {
      if (went[i]) move(at(a, went[i]), came[i] ? at(b, came[i]) : undefined, n);
      else {
        // Records that came no further than here go on now.
        const last = since[since.indexOf(came[i]) - 1];
        if (last) move(at(b, last), at(b, came[i]), n);
      }
    }
  }
  return [...found.values()];
}

/** Flights at once. More would hide what they show. */
const MANY = 24;
/** The moves as flights from the blocks of one plan to those of the next, and how long each solid waits for them. */
export function flights(all: Move[], before: Plan, after: Plan): { list: Flight[]; waits: (s: Solid) => number } {
  const ledge = ({ places }: Plan, { step, tone }: Move["from"]): Ledge | undefined => {
    // Records that ended have a block of their own beside the step.
    const own = [...places].find(([key, p]) => key.startsWith(`${step}\n`) && p.into.has(tone))?.[1] ?? places.get(step);
    if (!own?.known) return;
    const l = own.out.get(tone) ?? own.into.get(tone);
    return { x: own.x, z: own.z, y: l ? l.y + l.height : own.top, long: own.long, wide: own.wide };
  };
  const some = [...all].sort((a, b) => b.records - a.records).slice(0, MANY);
  const left = Math.min(...some.map((m) => after.places.get((m.to ?? m.from).step)?.x ?? 0));
  const list = some.flatMap(({ from, to, records }): Flight[] => {
    const [a, b] = [ledge(before, from) ?? ledge(after, from), to && ledge(after, to)];
    if (!a || (to && !b)) return [];
    const far = (after.places.get((to ?? from).step)?.x ?? left) - left;
    // From the start of the pipeline to its end, as the records go.
    return [{ from: a, to: b, into: to?.step, tone: from.tone, toTone: (to ?? from).tone, at: 0.2 + Math.min(1, far * 0.07), takes: 0.7, spread: 0.2, pieces: Math.min(4, Math.ceil(Math.log10(records + 1)) + 1), height: Math.max(0.03, Math.min(0.3, records * after.record)) }];
  });
  const wait = (step?: string) => Math.max(0, ...list.filter((f) => f.into === step).map((f) => f.at + f.takes * 0.8));
  return { list, waits: (s) => wait(s.to ?? s.step) };
}
