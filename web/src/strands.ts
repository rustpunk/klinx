// The lines beside the steps. Each line stands for up to so many records that
// went the same way, so a line can be followed from its input to its end.
import type { Counted, Journey } from "./api";
import { doomed } from "./correlation";

/** One line between two steps, given by their rows. */
export type Segment = { journey: number; from: number; to: number; x: number; end: number; hot: boolean; /** On their way to be held back. */ held?: boolean };
export type Station = { row: number; from: number; to: number; ends: boolean; /** No record came here. */ empty: boolean };
/** Lines that go no further than this row. */
export type Stub = { row: number; x: number; journey: number; stopped: boolean; held: boolean };
/** Records that are only looked up, from their source to the step that does. */
export type Supply = { from: number; to: number; x: number; end: number };
export type Drawing = {
  /** The most records that one line stands for. */
  unit: number;
  width: number;
  segments: Segment[];
  stations: Station[];
  stubs: Stub[];
  supplies: Supply[];
};

type Line = { journey: number; at: number; x: number; hot: boolean };

const SPACE = 8;
const LINES = 24;
/** Room for the lines, without that for looked-up records. */
const ROOM = { wide: 200, narrow: 46 };

/** The smallest round number that leaves few enough lines. */
export function unitFor(counts: number[]) {
  for (let ten = 1; ; ten *= 10)
    for (const unit of [ten, 2 * ten, 5 * ten]) if (counts.reduce((n, c) => n + Math.ceil(c / unit), 0) <= Math.max(LINES, counts.length)) return unit;
}

/** Undefined if a step is listed before one that it reads. */
export function draw(stages: Counted[], journeys: Journey[], narrow = false): Drawing | undefined {
  const row = new Map(stages.map((s, i) => [s.name, i]));
  if (stages.some((s, i) => s.inputs.some((n) => (row.get(n.stage) ?? i) >= i))) return;
  const ways = journeys.map((j) => {
    const way = new Map<string, Set<string | null>>();
    for (const [stage, outcome] of j.way) way.set(stage, (way.get(stage) ?? new Set()).add(outcome));
    return way;
  });
  // What is only looked up has no lines, unless records with a journey come to it.
  const beside = stages.map((s) => s.supply && !ways.some((w) => w.has(s.name)));
  const rows = ways.map((w) => [...w.keys()].map((s) => row.get(s)!).sort((a, b) => a - b));
  const goes = (journey: number, from: Counted, to: Counted) =>
    to.inputs.some((n) => !n.lookup && n.stage === from.name && ways[journey].has(to.name) && [...(ways[journey].get(from.name) ?? [])].some((key) => from.outcomes.some((o) => o.key === key && !o.ends && (o.port ?? null) === n.port)));
  // Lines that leave first are on the right, so that they cross no others.
  // Those that end leave first of all.
  const right = (a: number, b: number) => {
    for (let i = 0; ; i++) {
      const [x, y] = [rows[a][i], rows[b][i]];
      if (x === undefined && y === undefined) return Number(journeys[a].trouble) - Number(journeys[b].trouble) || a - b;
      if (x === undefined) return 1;
      if (y === undefined) return -1;
      if (x !== y) return y - x;
    }
  };
  const rank = new Map(journeys.map((_, i) => i).sort(right).map((j, place) => [j, place]));
  const byRank = (a: Line, b: Line) => rank.get(a.journey)! - rank.get(b.journey)! || a.at - b.at;
  // A step can make many more records than were read, so its own count too.
  const sources = new Set(stages.filter((s) => s.kind === "source").map((s) => s.name));
  const begun = new Map<string, number[]>();
  for (const j of journeys) {
    const at = sources.has(j.start) ? "" : j.start;
    begun.set(at, [...(begun.get(at) ?? []), j.count]);
  }
  const unit = Math.max(1, ...[...begun.values()].map(unitFor));

  const out: Drawing = { unit, width: 0, segments: [], stations: [], stubs: [], supplies: [] };
  const live = new Map<number, Line[]>();
  const supplied = new Map<number, number>();
  const edge = () => Math.max(-3 * SPACE, ...[...live.values()].flat().map((l) => l.x));
  const place = (lines: Line[], from: number) => {
    let x = from;
    return lines.sort(byRank).map((line, i) => {
      if (i) x += line.journey === lines[i - 1].journey ? SPACE : SPACE * 1.5;
      return { ...line, x };
    });
  };

  for (const [at, stage] of stages.entries()) {
    if (beside[at]) {
      const main = stage.inputs.map((n) => row.get(n.stage)!).find((p) => beside[p]);
      supplied.set(at, main === undefined ? supplied.size : supplied.get(main)!);
      continue;
    }
    if (stages.some((s, to) => s.inputs.some((n) => (n.lookup || beside[to]) && n.stage === stage.name))) supplied.set(at, supplied.size);
    const later = stages.slice(at + 1);
    const arriving: (Line & { was: number; from: number })[] = [];
    let stays = false;
    const parents = [...new Set(stage.inputs.filter((n) => !n.lookup).map((n) => row.get(n.stage)!))];
    for (const from of parents) {
      const lines = live.get(from) ?? [];
      const rest = lines.filter((l) => later.some((s) => goes(l.journey, stages[from], s)));
      for (const line of lines)
        if (goes(line.journey, stages[from], stage)) {
          if (rest.includes(line)) stays = true;
          arriving.push({ ...line, was: line.x, from });
        }
      live.set(from, rest);
    }
    // One that was sent two ways and comes back together is one line again.
    const single = [...new Map(arriving.map((l) => [`${l.journey} ${l.at}`, l])).values()].sort(byRank);
    const [low, high] = [Math.min(...single.map((l) => l.x)), Math.max(...single.map((l) => l.x))];
    const between = [...live.values()].flat().some((l) => l.x > low - SPACE && l.x < high + SPACE);
    const free = edge() + 3 * SPACE;
    const apart = new Set(single.map((l) => l.from)).size > 1 || single.some((l, i) => i && l.x <= single[i - 1].x);
    const here = stays || between ? place(single, free) : apart ? place(single, low) : single;
    const spot = new Map(here.map((l) => [`${l.journey} ${l.at}`, l.x]));
    for (const l of arriving) out.segments.push({ journey: l.journey, from: l.from, to: at, x: l.was, end: spot.get(`${l.journey} ${l.at}`)!, hot: l.hot });

    const fresh = journeys.flatMap((j, journey) => (j.start === stage.name ? Array.from({ length: Math.ceil(j.count / unit) }, (_, i): Line => ({ journey, at: i, x: 0, hot: false })) : []));
    let made = place(fresh, here.length ? Math.min(...here.map((l) => l.x)) : free);
    if (here.length && made.some((l) => edge() > low && l.x > edge() - 2 * SPACE)) made = place(fresh, free);
    const all = [...here.map(({ journey, at, x, hot }) => ({ journey, at, x, hot })), ...made];
    const problem = (journey: number) => [...(ways[journey].get(stage.name) ?? [])].some((k) => stage.outcomes.some((o) => o.key === k && (o.kind === "unmatched" || o.kind === "stopped")));
    const next: Line[] = [];
    for (const line of all) {
      const told = [...(ways[line.journey].get(stage.name) ?? [])].map((k) => stage.outcomes.find((o) => o.key === k));
      const on = later.some((s) => goes(line.journey, stage, s)) && told.some((o) => o && !o.ends);
      if (on) next.push({ ...line, hot: line.hot || problem(line.journey) });
      const end = told.find((o) => o?.ends);
      if (end && !on) out.stubs.push({ row: at, x: line.x, journey: line.journey, stopped: end.kind === "stopped", held: end.kind === "held" });
    }
    live.set(at, next);
    const xs = all.map((l) => l.x);
    if (!xs.length) xs.push(free);
    out.stations.push({ row: at, from: Math.min(...xs), to: Math.max(...xs), ends: stage.kind === "source" || stage.kind === "sink", empty: !all.length });
  }

  // Nothing sets them apart before the first record failed. Where no step on
  // their way is known to be after that, the last line tells it.
  const lost = doomed(stages);
  for (const [journey, way] of ways.entries()) {
    if (![...way].some(([name, keys]) => [...keys].some((k) => stages[row.get(name) ?? -1]?.outcomes.some((o) => o.key === k && o.kind === "held")))) continue;
    const own = out.segments.filter((s) => s.journey === journey);
    const after = own.filter((s) => lost.has(stages[s.from].name));
    const last = Math.max(...own.map((s) => s.to));
    for (const s of after.length ? after : own.filter((s) => s.to === last)) s.held = true;
  }

  // Narrow everything alike when the lines would not fit.
  const most = Math.max(0, ...out.stations.map((s) => s.to));
  const scale = Math.min(1, ROOM[narrow ? "narrow" : "wide"] / Math.max(most, 1));
  const fit = (x: number) => (narrow ? 12 : 24) + x * scale;
  const track = new Map([...new Set(supplied.values())].map((lane, i) => [lane, fit(most) + (narrow ? 10 + i * 5 : 26 + i * 14)]));
  for (const [from, lane] of supplied)
    for (const [to, stage] of stages.entries())
      if (stage.inputs.some((n) => n.stage === stages[from].name && (n.lookup || beside[from] || beside[to]))) {
        const x = track.get(lane)!;
        const station = out.stations.find((s) => s.row === to);
        out.supplies.push({ from, to, x, end: beside[to] || !station ? track.get(supplied.get(to) ?? lane)! : fit(station.to) });
      }
  return {
    ...out,
    width: Math.max(fit(most), ...track.values()) + (narrow ? 12 : 26),
    segments: out.segments.map((s) => ({ ...s, x: fit(s.x), end: fit(s.end) })),
    stations: out.stations.map((s) => ({ ...s, from: fit(s.from), to: fit(s.to) })),
    stubs: out.stubs.map((s) => ({ ...s, x: fit(s.x) })),
  };
}
