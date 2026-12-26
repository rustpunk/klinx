// What a change does to the records: how many each step passes on before and
// after it, and some of the records themselves.
import { useMemo, useState } from "react";
import type { Cell, Effect, Example } from "./api";
import { Value } from "./Grid";
import { Counting } from "./motion";
import { count, isDigits, kindOfCell, list, outcome, show } from "./words";

/** The most fields shown of a record. */
const FIELDS = 6;

const WHY: Partial<Record<Effect["change"], string>> = {
  added: "New step",
  removed: "Removed",
  unknown: "Cannot be compared, because it can differ between runs of the same draft",
  failed: "Cannot be compared, because a version that fails does not finish its steps",
  uncounted: "Cannot be compared, because some of its records could not be counted",
  time: "No other difference",
};

const difference = (before: number, after: number) => (after === before ? "same" : after > before ? `+${count(after - before)}` : `−${count(before - after)}`);

/** Both numbers on one scale: what stayed, and what came or went. */
function Pair({ before, after, most }: { before: number; after: number; most: number }) {
  const width = (n: number) => `${(n / most) * 100}%`;
  return (
    <span className="pair" aria-hidden="true">
      <i style={{ width: width(Math.min(before, after)) }} />
      {before !== after && <i className={after > before ? "came" : "went"} style={{ width: `max(3px, ${width(Math.abs(after - before))})` }} />}
    </span>
  );
}

function Numbers({ before, after, most }: { before: number; after: number; most: number }) {
  return (
    <>
      <td className="digits">{count(before)}</td>
      <td className="digits now">
        <Counting>{count(after)}</Counting>
      </td>
      <td className={`digits by ${before === after ? "quiet" : ""}`}>{difference(before, after)}</td>
      <td className="wide">
        <Pair before={before} after={after} most={most} />
      </td>
    </>
  );
}

const named = (x: Example) => (x.group ? (x.group.length ? x.group.map(([field, v]) => `${field} ${show(v)}`).join(", ") : "The group") : `${count(x.row!)} of ${x.of}`);

/** The two values of a field, with their kinds if they read the same. */
function Became({ was, now }: { was: Cell; now: Cell }) {
  const alike = show(was) === show(now);
  const says = (c: Cell) => `${show(c)}${alike ? ` (${kindOfCell(c)})` : ""}`;
  return (
    <>
      <del>{says(was)}</del> → <ins>{says(now)}</ins>
    </>
  );
}

/** Some of the records, with the fields that differ and those that the step goes by. */
function Examples({ stage, examples, reads }: { stage: string; examples: Example[]; reads: string[] }) {
  const has = (field: string) => examples.some((x) => x.record.some(([f]) => f === field));
  // A record that goes no further has no values for what the step would set.
  const differ = (x: Example) => (x.now?.ends ? [] : (x.cells ?? []));
  const changed = examples.flatMap((x) => differ(x).map(([f]) => f));
  const fields = [...new Set([...(examples[0].record[0] ?? []).slice(0, 1), ...changed, ...reads.filter(has)] as string[])].slice(0, FIELDS);
  const ways = examples.some((x) => x.was?.key !== x.now?.key);
  const hidden = (x: Example) => (x.now?.ends ? 0 : (x.more ?? 0)) + differ(x).filter(([f]) => !fields.includes(f)).length;
  const more = examples.some(hidden);
  const digits = (field: string) => examples.some((x) => x.record.some(([f, v]) => f === field && isDigits(v)));
  return (
    <div className="table examples" tabIndex={0} role="region" aria-label={`Some of the records that differ at ${stage}`}>
      <table>
        <thead>
          <tr>
            <th scope="col">{examples.some((x) => x.group) ? "group" : "record"}</th>
            {ways && <th scope="col">what happens</th>}
            {fields.map((f) => (
              <th key={f} scope="col" className={digits(f) ? "digits" : ""}>
                {f}
              </th>
            ))}
            {more && <th scope="col">also differ</th>}
          </tr>
        </thead>
        <tbody>
          {examples.map((x, i) => (
            <tr key={i}>
              <th scope="row">{named(x)}</th>
              {ways && (
                <td className="goes">
                  {!x.was ? (
                    <>
                      <ins>comes here now</ins>
                      {!x.group && `, ${outcome(x.now!, "")}`}
                    </>
                  ) : !x.now ? (
                    <del>no longer comes here</del>
                  ) : x.was.key === x.now.key ? (
                    outcome(x.now, "")
                  ) : (
                    <>
                      <del>{outcome(x.was, "")}</del> → <ins>{outcome(x.now, "")}</ins>
                    </>
                  )}
                </td>
              )}
              {fields.map((f) => {
                const both = differ(x).find(([name]) => name === f);
                const value = x.record.find(([name]) => name === f);
                return (
                  <td key={f} className={digits(f) ? "digits" : ""}>
                    {both ? <Became was={both[1]} now={both[2]} /> : value ? <Value cell={value[1]} /> : "–"}
                  </td>
                );
              })}
              {more && <td className="quiet">{hidden(x) ? `${count(hidden(x))} more ${hidden(x) === 1 ? "field" : "fields"}` : ""}</td>}
            </tr>
          ))}
        </tbody>
      </table>
    </div>
  );
}

export function Effects({ effects, edited, readAt, onSelect }: { effects: Effect[]; edited: Set<string>; readAt: (stage: string) => string[]; onSelect: (stage: string) => void }) {
  // The same change goes on through later steps, so those only tell when asked.
  const first = effects.find((e) => edited.has(e.stage) && e.examples?.length) ?? effects.find((e) => e.examples?.length);
  const [open, setOpen] = useState<Record<string, boolean>>({});
  const most = useMemo(() => Math.max(1, ...effects.flatMap((e) => [e.before ?? 0, e.after ?? 0, ...(e.ways?.flatMap((w) => [w.before, w.after]) ?? [])])), [effects]);
  return (
    <table className="compared">
      <thead>
        <tr>
          <th scope="col">step</th>
          <th scope="col" className="digits">before</th>
          <th scope="col" className="digits">after</th>
          <th scope="col" className="digits by">difference</th>
          <td className="wide" />
          <th scope="col" className="digits">new or changed</th>
        </tr>
      </thead>
      {effects.map((e) => {
        const on = open[e.stage] ?? e === first;
        const known = e.before !== undefined && e.after !== undefined;
        return (
          <tbody key={e.stage}>
            <tr>
              <th scope="row">
                {e.change === "removed" ? <strong>{e.stage}</strong> : <button className="link" onClick={() => onSelect(e.stage)}>{e.stage}</button>}
                {edited.has(e.stage) && <em>you changed this</em>}
              </th>
              {known ? (
                <>
                  <Numbers before={e.before!} after={e.after!} most={most} />
                  <td className="digits">
                    {e.examples?.length ? (
                      <button className="link" aria-expanded={on} aria-label={`${e.differ ? `${count(e.differ)}, show` : "Show"} some of the records that differ at ${e.stage}`} onClick={() => setOpen({ ...open, [e.stage]: !on })}>
                        <svg aria-hidden="true" width="8" height="8" viewBox="0 0 10 10">
                          <path d="M2 0l7 5-7 5z" />
                        </svg>
                        {e.differ ? count(e.differ) : "Show"}
                      </button>
                    ) : (
                      count(e.differ!)
                    )}
                  </td>
                </>
              ) : (
                <td colSpan={5} className="says">{WHY[e.change]}</td>
              )}
            </tr>
            {/* What went one way only is told by the step itself. */}
            {e.ways?.filter((w) => e.ways!.length > 1 || w.before !== e.before || w.after !== e.after).map((w) => (
              <tr key={w.outcome.key} className="way">
                <th scope="row">{outcome({ ...w.outcome, total: w.after }, "")}</th>
                <Numbers before={w.before} after={w.after} most={most} />
                <td />
              </tr>
            ))}
            {e.timed && (
              <tr>
                <td colSpan={6} className="says hint">Not compared, because it is new in every run, such as the time: {list(e.timed)}.</td>
              </tr>
            )}
            {on && !!e.examples?.length && (
              <tr>
                <td colSpan={6} className="shown">
                  <Examples stage={e.stage} examples={e.examples} reads={readAt(e.stage)} />
                </td>
              </tr>
            )}
          </tbody>
        );
      })}
    </table>
  );
}
