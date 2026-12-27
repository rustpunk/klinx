import { useState } from "react";
import type { Journeys } from "./api";
import { BadMark, HeldMark } from "./Correlation";
import { Counting } from "./motion";
import { fits, pointing, usePointed } from "./pointed";
import { count } from "./words";
import type { Told } from "./words";

const SHOWN = 6;

/** Every record, sorted by the way it went. Choosing one way shows only that. */
export function JourneyBar({
  journeys,
  records,
  told,
  filtered,
  copies,
  picked,
  onPick,
}: {
  journeys: Journeys;
  /** Of all sources together. */
  records: number;
  told: Told[];
  /** Some conditions apply. */
  filtered: boolean;
  /** Stages where one record can be counted several times. */
  copies: Set<string>;
  /** The key of the chosen journey. */
  picked?: string;
  onPick: (at?: number) => void;
}) {
  const [all, setAll] = useState(false);
  // Problems keep a place among the first, however few records they are.
  const order = told.map((_, i) => i);
  const bad = order.filter((i) => told[i].bad);
  const held = order.filter((i) => told[i].held);
  const good = order.filter((i) => !told[i].bad && !told[i].held);
  // What was lost keeps some of its own places from what failed.
  const lost = [...bad.slice(0, Math.max(2, SHOWN - 2 - held.length)), ...held, ...bad.slice(Math.max(2, SHOWN - 2 - held.length))];
  const room = Math.min(lost.length, SHOWN - Math.min(good.length, 2));
  const first = [...good.slice(0, SHOWN - room), ...lost.slice(0, room)];
  const visible = [...good, ...bad, ...held].filter((i) => all || first.includes(i) || journeys.list[i].key === picked);
  // Only two lines of it are shown, so what few of the others say comes first.
  const apart = (i: number) => {
    const parts = told[i].where.split(", ");
    const often = (part: string) => visible.filter((k) => told[k].where.split(", ").includes(part)).length;
    return parts.sort((a, b) => often(a) - often(b)).join(", ");
  };
  const hidden = journeys.list.length - visible.length;
  const rest = journeys.all - visible.length;
  const pointed = usePointed();
  const near = pointed && journeys.list.some((j) => fits(pointed, j));
  return (
    <section aria-label="Journeys" className="journeys">
      <ul>
        <li>
          <button aria-pressed={!filtered && !picked} onClick={() => onPick()}>
            <strong>
              <Counting>{count(records)}</Counting>
            </strong>
            <span>all records</span>
            <span>
              in {count(journeys.read)} {journeys.read === 1 ? "journey" : "journeys"}
            </span>
          </button>
        </li>
        {visible.map((i) => {
          const { key, start, count: n, shown, way } = journeys.list[i];
          const { what, bad, held } = told[i];
          const where = apart(i);
          const others = filtered && shown !== null ? n - shown : 0;
          // Only those that a source read are a part of all records. Rows of
          // groups are others, and copies are in several journeys.
          const read = !copies.has(start) && way.some(([s, o]) => s === start && (o === "read" || !!o?.startsWith("stopped:")));
          const width = (part: number) => (part ? `max(2px, ${(part / Math.max(records, 1)) * 100}%)` : 0);
          return (
            <li key={key} className={near && !fits(pointed, journeys.list[i]) ? "aside" : ""} {...pointing({ journey: key })}>
              <button aria-pressed={key === picked} className={`${bad ? "bad" : held ? "held" : ""} ${filtered && shown === 0 ? "none" : ""}`} onClick={() => onPick(key === picked ? undefined : i)}>
                <span className="many">
                  <strong>
                    <Counting>{count(filtered && shown ? shown : n)}</Counting>
                  </strong>
                  {others > 0 && ` ${shown ? `and ${count(others)} ` : ""}${copies.has(start) ? "not chosen" : others === 1 ? "other" : "others"}`}
                </span>
                <span className="what">
                  {bad ? <BadMark /> : held && <HeldMark />}
                  {what}
                </span>
                <span className="where" title={where}>
                  {where}
                </span>
                {filtered && shown === null && <span>It is not known which of these fit</span>}
                {read && (
                  <span className="part" aria-hidden="true">
                    <i style={{ width: width(n) }} />
                    <i style={{ width: width(filtered ? (shown ?? 0) : n) }} />
                  </span>
                )}
              </button>
            </li>
          );
        })}
      </ul>
      {(rest > 0 || all) && (
        <p className="hint">
          {rest > 0 && `${count(rest)} more ${rest === 1 ? "journey is" : "journeys are"} not listed. `}
          {(hidden > 0 || all) && (
            <button className="link" onClick={() => setAll(!all)}>
              {all ? "Show fewer" : `Show ${count(hidden)} more`}
            </button>
          )}
        </p>
      )}
    </section>
  );
}
