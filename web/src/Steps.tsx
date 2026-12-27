import { useEffect, useMemo, useRef, useState, useSyncExternalStore } from "react";
import type { CSSProperties, KeyboardEvent, ReactNode } from "react";
import type { Correlation, Counted, Followed, Journeys } from "./api";
import { costs, keyOf, origins } from "./correlation";
import type { TheGroup } from "./correlation";
import { BadMark, HeldMark, KeyFields } from "./Correlation";
import { lanes } from "./lanes";
import type { Rail } from "./lanes";
import { decided, how } from "./lineage";
import type { Path } from "./lineage";
import type { Run } from "./Flow";
import { stride } from "./Flow";
import { Counting, light, useSlide } from "./motion";
import type { Pipeline, Stage } from "./pipeline";
import { pointing } from "./pointed";
import { Original } from "./parts";
import { Strands } from "./Strands";
import { draw } from "./strands";
import { typeOf, LOST, absent, answered, became, count, does, doubled, doubt, isProblem, isQuiet, show, repeated, tally } from "./words";

const LANE = 18;
const x = (lane: number) => 17 + lane * LANE;

/** How the steps are connected, where the way of the records is not known. */
function RailView({ rail, on }: { rail: Rail; on: boolean }) {
  return (
    <svg aria-hidden="true" className="rail">
      {rail.above.map((l) => (
        <line key={`a${l}`} x1={x(l)} x2={x(l)} y1="0" y2="24" />
      ))}
      {rail.below.map((l) => (
        <line key={`b${l}`} x1={x(l)} x2={x(l)} y1="24" y2="100%" />
      ))}
      {rail.joins.map((l) => (
        <line key={`j${l}`} x1={x(l)} x2={x(rail.lane)} y1="24" y2="24" />
      ))}
      <circle cx={x(rail.lane)} cy="24" r="5" className={on ? "on" : ""} />
    </svg>
  );
}

function Outcomes({ stage, filtered, copies, picked, onPick }: { stage: Counted; filtered: boolean; copies: boolean; picked?: string; onPick: (key: string) => void }) {
  const alone = stage.outcomes.length === 1;
  return (
    <div className="outcomes counts">
      {stage.outcomes.map((o) => {
        const { n, says, rest } = tally(o, stage, filtered, copies);
        const bad = isProblem(o) && (!filtered || o.shown);
        const held = o.kind === "held" && (!filtered || o.shown);
        return (
          <button
            key={o.key}
            {...pointing({ stage: stage.name, outcome: o.key })}
            onClick={() => onPick(o.key)}
            aria-pressed={o.key === picked}
            aria-label={`${stage.name}: show ${n} ${says}${rest && `, ${rest}`}`}
            className={`${bad ? "bad" : held ? "held" : ""} ${alone && !filtered ? "" : "linked"} ${filtered && !o.shown ? "none" : ""}`}
          >
            {bad ? <BadMark /> : !!held && <HeldMark />}
            <strong>
              <Counting>{n}</Counting>
            </strong>{" "}
            {says}
            {rest && (
              <span className="rest">
                , <Counting>{rest}</Counting>
              </span>
            )}
          </button>
        );
      })}
    </div>
  );
}

const volume = (stage: Counted) => stage.outcomes.reduce((n, o) => n + o.total, 0);
/** Groups are not records, and what is only looked up does not go through the steps. */
const measured = (stage: Counted) => stage.kind !== "aggregate" && !stage.supply;

/** How many records came to a step, how it split them, and what part of each is chosen. */
function Strip({ stage, most }: { stage: Counted; /** The records of the largest step, so that equal lengths are equal numbers. */ most: number }) {
  const all = volume(stage);
  if (!all || !measured(stage)) return null;
  return (
    <div className="strip-track" aria-hidden="true">
      <div className="strip" style={{ width: `max(6px, ${(all / most) * 100}%)` }}>
        {stage.outcomes
          .filter((o) => o.total)
          .map((o) => (
            <span key={o.key} className={isProblem(o) ? "bad" : o.kind === "held" ? "held" : o.ends ? "ended" : ""} style={{ flexGrow: o.total }} {...pointing({ stage: stage.name, outcome: o.key })}>
              <i style={{ width: o.shown ? `max(3px, ${(o.shown / o.total) * 100}%)` : 0 }} />
            </span>
          ))}
      </div>
    </div>
  );
}

const MOST_FIELDS = 6;

/** What a step made of the one record that is followed. */
function Made({ stage, record, reached }: { stage: Counted; record: Followed; /** When the record gets here, in milliseconds. */ reached: number }) {
  if (record.members !== undefined) return <p className="hint">The group has {count(record.members)} {record.members === 1 ? "record" : "records"}.</p>;
  const before = new Map(record.before_fields?.map((f, i) => [f, record.before!.cells[i]]) ?? []);
  const ended = stage.outcomes.some((o) => o.key === record.after.outcome && o.ends);
  if (record.before && ended) return null;
  const fields = record.fields
    .map((name, i) => ({ name, value: record.after.cells[i] }))
    .filter((f) => !record.before || !before.has(f.name) || show(before.get(f.name)!) !== show(f.value));
  if (!fields.length) return null;
  return (
    <dl key={record.after.id} className="made" style={{ "--reached": `${reached}ms` } as CSSProperties}>
      {fields.slice(0, MOST_FIELDS).map((f) => (
        <div key={f.name}>
          <dt>{f.name}</dt>
          <dd className={isQuiet(f.value) ? "quiet" : ""}>{show(f.value)}</dd>
        </div>
      ))}
      {fields.length > MOST_FIELDS && (
        <div>
          <dt>and {count(fields.length - MOST_FIELDS)} more</dt>
        </div>
      )}
    </dl>
  );
}

const small = typeof matchMedia === "undefined" ? undefined : matchMedia("(max-width: 620px)");
const useNarrow = () =>
  useSyncExternalStore(
    (changed) => {
      small?.addEventListener("change", changed);
      return () => small?.removeEventListener("change", changed);
    },
    () => !!small?.matches,
  );

/** The field being followed is part of this stage. */
export const passes = (path: Path, stage: Stage) => path.fields.has(stage.name) || decided(path, stage).length > 0;

/** What the field being followed is, and does, at one stage. */
export function Passing({ path, stage }: { path: Path; stage: Stage }) {
  return (
    <ul className="passing" aria-label={`The followed field at ${stage.name}`}>
      {path.fields.get(stage.name)?.map((f) => (
        <li key={f}>
          <strong className="code">{f}</strong> <span>{how(path, stage, f) || "unchanged"}</span>
        </li>
      ))}
      {decided(path, stage).map((n) => (
        <li key={n}>{n}</li>
      ))}
    </ul>
  );
}

export type Mark = { changed?: "changed" | "new"; problem?: string; /** The words of the engine, where those above are others. */ raw?: string; /** Why it has no records. */ idle?: string; /** What became of it in a run that failed, where that leaves something out. */ ended?: { says: string; short: string } };

export function Steps({
  pipeline,
  counted,
  journeys,
  correlation,
  group,
  filtered,
  stale,
  testing,
  failed,
  certain,
  selected,
  marks,
  before,
  single,
  trail,
  onSelect,
  onOutcome,
  picked,
  path,
  children,
}: {
  pipeline: Pipeline;
  counted: Map<string, Counted>;
  journeys?: Journeys;
  correlation?: Correlation | null;
  /** The one correlation group that is shown. */
  group?: TheGroup;
  filtered: boolean;
  stale: boolean;
  /** Newer numbers are on their way. */
  testing: boolean;
  failed: boolean;
  /** No chosen record came to a step that counts none. */
  certain: boolean;
  selected: string;
  marks: Map<string, Mark>;
  /** How many records each step of the saved version passes on. */
  before?: Map<string, number>;
  /** One record is followed. */
  single: boolean;
  /** The one record that is followed, at each step it came to. */
  trail?: Map<string, Followed>;
  onSelect: (stage: Stage) => void;
  onOutcome: (stage: Stage, key: string) => void;
  /** The number that was chosen, if one was. */
  picked?: { stage: string; outcome: string };
  /** The way of the field being followed. */
  path?: Path;
  /** The details of the selected stage. */
  children?: ReactNode;
}) {
  const narrow = useNarrow();
  const { rails, width } = useMemo(() => lanes(pipeline), [pipeline]);
  // The lines need every step to be in the test, connected as it is now.
  const drawing = useMemo(() => {
    const stages = pipeline.stages.flatMap((s) => counted.get(s.name) ?? []);
    const reads = (inputs: { stage: string; port?: string | null }[]) => JSON.stringify(inputs.map((n) => [n.stage, n.port ?? null]).sort());
    const alike = (s: Stage, i: number) => stages[i]?.name === s.name && reads(stages[i].inputs) === reads(s.inputs);
    return journeys?.list.length && counted.size === pipeline.stages.length && pipeline.stages.every(alike) ? draw(stages, journeys.list, narrow) : undefined;
  }, [pipeline, counted, journeys, narrow]);
  const copies = useMemo(() => repeated([...counted.values()], failed), [counted, failed]);
  const list = useRef<HTMLOListElement>(null);
  // Where the rows are is told to the lines, which move with them.
  const [away, setAway] = useState<number[]>([]);
  const { hold, settle, slide } = useSlide(() => [...(list.current?.children ?? [])] as HTMLElement[], setAway);
  useEffect(() => {
    settle();
    const row = list.current?.querySelector<HTMLElement>("li[data-on] .stage-head");
    row?.scrollIntoView({ block: "nearest" });
    slide();
  }, [selected]);
  const select = (stage: Stage) => {
    if (stage.name !== selected) hold();
    onSelect(stage);
  };
  const [run, setRun] = useState<Run>({ go: "off" });
  const [moving, setMoving] = useState(false);
  const cue = journeys?.list.map((j) => `${j.key} ${j.count} ${j.shown}`).join() ?? "";
  const move = (event: KeyboardEvent, index: number) => {
    const step = event.key === "ArrowDown" ? 1 : event.key === "ArrowUp" ? -1 : 0;
    const next = pipeline.stages[index + step];
    if (!step || !next) return;
    event.preventDefault();
    select(next);
    list.current?.querySelectorAll<HTMLElement>(".stage-name")[index + step]?.focus();
  };
  const most = Math.max(1, ...[...counted.values()].filter(measured).map(volume));
  // Another choice of records changes no totals. A test of an edit can.
  const totals = useRef<Map<string, string>>(undefined);
  useEffect(() => {
    const was = totals.current;
    totals.current = new Map([...counted].map(([name, c]) => [name, JSON.stringify(c.outcomes.map((o) => [o.key, o.total]))]));
    pipeline.stages.forEach((s, i) => {
      const [then, now] = [was?.get(s.name), totals.current!.get(s.name)];
      const head = list.current?.children[i]?.querySelector(".stage-head");
      if (then && now && then !== now && head) light(head);
    });
  }, [counted]);
  const rows = useMemo(() => trail && pipeline.stages.flatMap((s, i) => (trail.has(s.name) ? [i] : [])), [trail, pipeline]);
  const unit = drawing && (drawing.unit === 1 ? "Each line is one record" : `Each line is up to ${count(drawing.unit)} records`);
  const rail = drawing ? Math.max(drawing.width, narrow ? 0 : 196) : x(width - 1) + 17;
  return (
    <div className={`ledger ${stale ? "stale" : ""}`} style={{ "--rail": `${rail}px` } as CSSProperties}>
      <div className="columns">
        <span>
          {drawing && (
            <button className="play" aria-label={moving ? "Stop the moving records" : "Show records moving along the lines"} title={moving ? "Stop" : "Play"} onClick={() => setRun({ go: moving ? "off" : "loop" })}>
              <svg aria-hidden="true" width="10" height="10" viewBox="0 0 10 10">
                <path d={moving ? "M1 1h8v8H1z" : "M1.5 0l8 5-8 5z"} />
              </svg>
            </button>
          )}
          <span aria-hidden="true">{moving && !single ? "Dots show only the way" : unit}</span>
        </span>
        <span aria-hidden="true">Step</span>
        <span aria-hidden="true">What happened</span>
        <span aria-hidden="true">Went on</span>
      </div>
      <div className="band">
        {testing && <div className="on-its-way" aria-hidden="true" />}
        <ol ref={list} className={`steps ${away.length ? "sliding" : ""}`}>
          {pipeline.stages.map((s, i) => {
            const on = s.name === selected;
            const c = counted.get(s.name);
            const mark = marks.get(s.name);
            const empty = failed && !answered(c);
            const none = filtered && c && c.followed !== false && !c.outcomes.some((o) => o.shown);
            const lost = filtered && c?.followed === false;
            const was = before?.get(s.name);
            const record = trail?.get(s.name);
            const key = s.kind === "source" ? keyOf(correlation, s.name) : undefined;
            const cost = c && costs(c, correlation?.causes, !filtered);
            const elsewhere = group && none && s.kind === "source" && !origins(counted, s.name).has(group.source.source);
            return (
              <li key={s.name} data-on={on || undefined} className={none ? "none" : ""}>
                {!drawing && <RailView rail={rails[i]} on={on} />}
                <div className="stage-body">
                  <div className="stage-head">
                    <button className="stage-name" aria-pressed={on} onClick={() => select(s)} onKeyDown={(e) => move(e, i)}>
                      <span>
                        <strong>{s.name}</strong> <span className="step-type">{typeOf(s)}</span>
                        {mark?.changed && <em>{mark.changed}</em>}
                      </span>
                      <small>{does(s, pipeline)}</small>
                      {key && (
                        <small>
                          Correlation group by <KeyFields fields={key.fields} />
                        </small>
                      )}
                    </button>
                    <div className="happened">
                      {c && lost ? (
                        <div className="outcomes quiet">{LOST}</div>
                      ) : c && !empty ? (
                        <Outcomes stage={c} filtered={filtered} copies={doubled(c, copies)} picked={picked?.stage === s.name ? picked.outcome : undefined} onPick={(k) => {
                          if (!on) hold();
                          onOutcome(s, k);
                        }} />
                      ) : (
                        <div className="outcomes quiet">{mark?.idle ?? (empty ? mark?.ended?.says : "")}</div>
                      )}
                      {c && !lost && !empty && <Strip stage={c} most={most} />}
                      {elsewhere && <p className="hint">This correlation group is from {group.source.source}.</p>}
                      {c && !lost && !empty && cost && (
                        <p className="hint cost-here">
                          <HeldMark /> {cost}
                        </p>
                      )}
                      {c && record && !on && <Made stage={c} record={record} reached={[...trail!.keys()].indexOf(s.name) * stride(trail!.size)} />}
                      {c && s.kind === "aggregate" && c.kind === "aggregate" && !!c.out && !filtered && !failed && <p className="hint">{became(c)}</p>}
                      {c && !empty && mark?.ended && <p className="hint">{mark.ended.says}</p>}
                      {c && doubt(c) && !empty && <p className="hint">{doubt(c)}</p>}
                      {c?.unsaid && !empty && <p className="hint">Records go on from here with or without a match, and it is not known which found one.</p>}
                      {mark?.problem && (
                        <div className="stage-problem">
                          {mark.problem}
                          {mark.raw && <Original says={mark.problem} message={mark.raw} />}
                        </div>
                      )}
                      {path && passes(path, s) && <Passing path={path} stage={s} />}
                    </div>
                    <span className="out">
                      {!c || empty || lost ? "" : none ? <span><span aria-hidden="true">–</span><span className="visually-hidden">{absent(certain)}</span></span> : <span><Counting>{count(c.out)}</Counting><span className="visually-hidden"> went on</span></span>}
                      {c && was !== undefined && was !== c.out && <small>was {count(was)}</small>}
                    </span>
                  </div>
                  {on && children}
                </div>
              </li>
            );
          })}
        </ol>
        {drawing && <Strands drawing={drawing} journeys={journeys!.list} list={list} steps={pipeline.stages.length} picked={filtered} old={stale} narrow={narrow} away={away} single={single} trail={rows} cue={cue} run={run} onMoving={setMoving} />}
      </div>
      {drawing && journeys!.all > journeys!.list.length && <p className="hint more">Lines are drawn for the {count(journeys!.list.length)} listed journeys of {count(journeys!.all)}.</p>}
    </div>
  );
}
