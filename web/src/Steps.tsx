import { useEffect, useMemo, useRef } from "react";
import type { KeyboardEvent, ReactNode } from "react";
import type { Counted } from "./api";
import { lanes } from "./lanes";
import type { Rail } from "./lanes";
import { decided, how } from "./lineage";
import type { Path } from "./lineage";
import type { Pipeline, Stage } from "./pipeline";
import { LOST, became, count, does, doubt, isProblem, outcome } from "./words";

const LANE = 18;
const x = (lane: number) => 17 + lane * LANE;

function RailView({ rail, width, on, reached }: { rail: Rail; width: number; on: boolean; reached: boolean }) {
  return (
    <div className="rail-box" style={{ width: x(width - 1) + 17 }}>
    <svg aria-hidden="true" className="rail" width="100%">
      {rail.above.map((l) => (
        <line key={`a${l}`} x1={x(l)} x2={x(l)} y1="0" y2="22" />
      ))}
      {rail.below.map((l) => (
        <line key={`b${l}`} x1={x(l)} x2={x(l)} y1="22" y2="100%" />
      ))}
      {rail.joins.map((l) => (
        <line key={`j${l}`} x1={x(l)} x2={x(rail.lane)} y1="22" y2="22" />
      ))}
      <circle cx={x(rail.lane)} cy="22" r="5" className={on ? "on" : reached ? "reached" : ""} />
    </svg>
    </div>
  );
}

export function Outcomes({
  stage,
  most,
  filtered,
  onPick,
}: {
  stage: Counted;
  most: number;
  filtered: boolean;
  onPick: (key: string, alone: boolean) => void;
}) {
  const alone = stage.outcomes.length === 1;
  return (
    <div className="outcomes">
      <div aria-hidden="true" className="bars">
        {stage.outcomes.map((o) => (
          <div
            key={o.key}
            className="bar"
            style={{ width: `max(${o.total ? 4 : 0}px, ${((o.total / Math.max(most, 1)) * 96).toFixed(2)}%)` }}
          >
            <div
              className={`fill ${isProblem(o) ? "bad" : o.kind === "left_out" ? "left" : "good"}`}
              style={{ width: o.shown ? `max(3px, ${((o.shown / o.total) * 100).toFixed(1)}%)` : 0 }}
            />
          </div>
        ))}
      </div>
      <div className="counts">
        {stage.outcomes.map((o) => {
          const says = outcome(o, stage.kind);
          const n = filtered ? `${count(o.shown)} of ${count(o.total)}` : count(o.total);
          return (
            <button
              key={o.key}
              onClick={() => onPick(o.key, alone)}
              aria-label={`${stage.name}: show ${n} ${says}`}
              className={`${isProblem(o) && o.shown ? "bad" : ""} ${alone ? "" : "linked"} ${
                filtered && !o.shown ? "none" : ""
              }`}
            >
              <strong>{n}</strong> {says}
            </button>
          );
        })}
      </div>
    </div>
  );
}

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

export type Mark = { changed?: "changed" | "new"; problem?: string; /** Why it has no records. */ idle?: string };

export function Steps({
  pipeline,
  counted,
  filtered,
  stale,
  failed,
  selected,
  marks,
  onSelect,
  onOutcome,
  compact,
  path,
  children,
}: {
  pipeline: Pipeline;
  counted: Map<string, Counted>;
  filtered: boolean;
  stale: boolean;
  failed: boolean;
  selected: string;
  marks: Map<string, Mark>;
  onSelect: (stage: Stage) => void;
  onOutcome: (stage: Stage, key: string, alone: boolean) => void;
  compact: boolean;
  /** The way of the field being followed. */
  path?: Path;
  /** The opened form of the selected stage. */
  children?: ReactNode;
}) {
  const { rails, width } = useMemo(() => lanes(pipeline), [pipeline]);
  const most = Math.max(...[...counted.values()].map((s) => s.outcomes.reduce((n, o) => n + o.total, 0)), 1);
  const list = useRef<HTMLOListElement>(null);
  useEffect(() => {
    const row = list.current?.querySelector<HTMLElement>("li[data-on]");
    row?.scrollIntoView({ block: "nearest" });
  }, [selected]);
  const move = (event: KeyboardEvent, index: number) => {
    const step = event.key === "ArrowDown" ? 1 : event.key === "ArrowUp" ? -1 : 0;
    const next = pipeline.stages[index + step];
    if (!step || !next) return;
    event.preventDefault();
    onSelect(next);
    list.current?.querySelectorAll<HTMLElement>(".stage-name")[index + step]?.focus();
  };
  return (
    <ol ref={list} className={`steps ${compact ? "compact" : ""} ${stale ? "stale" : ""}`}>
      {pipeline.stages.map((s, i) => {
        const on = s.name === selected;
        const c = counted.get(s.name);
        const mark = marks.get(s.name);
        const reached = !c || c.outcomes.some((o) => o.shown > 0) || c.followed === false;
        const empty = failed && c && !c.outcomes.some((o) => o.total);
        return (
          <li key={s.name} data-on={on || undefined}>
            <RailView rail={rails[i]} width={width} on={on} reached={reached} />
            <div className="stage-body">
              <div className="stage-head">
                <button
                  className="stage-name"
                  aria-pressed={on}
                  onClick={() => onSelect(s)}
                  onKeyDown={(e) => move(e, i)}
                >
                  <span>
                    <strong>{s.name}</strong>
                    {mark?.changed && <em>{mark.changed}</em>}
                  </span>
                  {!compact && <small>{does(s, pipeline)}</small>}
                </button>
                {!compact &&
                  (c && filtered && c.followed === false ? (
                    <div className="outcomes quiet">{LOST}</div>
                  ) : c && !empty ? (
                    <Outcomes stage={c} most={most} filtered={filtered} onPick={(k, alone) => onOutcome(s, k, alone)} />
                  ) : (
                    <div className="outcomes quiet">{mark?.idle ?? (empty ? "The run failed before this was finished." : "")}</div>
                  ))}
                <span className={`out ${compact && c?.outcomes.some((o) => isProblem(o) && o.shown) ? "bad" : ""}`}>
                  {!c || empty || (filtered && c.followed === false) ? "" : `${count(c.out)} out`}
                </span>
              </div>
              {c && s.kind === "aggregate" && !!c.out && !filtered && !failed && !compact && <p className="hint">{became(c)}</p>}
              {path && passes(path, s) && <Passing path={path} stage={s} />}
              {c && doubt(c) && !empty && !compact && <p className="hint">{doubt(c)}</p>}
              {mark?.problem && <p className="stage-problem">{mark.problem}</p>}
              {on && !compact && children}
            </div>
          </li>
        );
      })}
    </ol>
  );
}
