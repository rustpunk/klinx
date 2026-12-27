// The records with one row for each thing in a list inside them, however deep it
// is. What a row takes from the things around it is told once, and filled in for
// the row that is selected.
import { memo, useMemo, useRef, useState } from "react";
import type { KeyboardEvent, ReactNode } from "react";
import type { Counted, Row, Rows } from "./api";
import type { Filter } from "./Details";
import { Cross, decimals, fates, Value } from "./Grid";
import { namesIn, open, sameWay, telling, together, unfold } from "./nested";
import type { Leaf, Level, Thing, Way } from "./nested";
import { useSmall } from "./views";
import type { Table } from "./views";
import { belongs, called, count, isDigits, sayUnfolded, show, unit } from "./words";

/** How many rows come at a time. A few records can hold thousands of things. */
const MOST = 300;

/** What each row of the table stands for: a record, or a thing in one of its lists. */
export function Levels({ levels, way, shown, total, kind, onWay }: { levels: Level[]; way?: Way; shown: number; total: number; kind: string; onWay: (way?: Way) => void }) {
  // Other records can have nothing there.
  const all = way && !levels.some((l) => sameWay(l.way, way)) ? [...levels, { way, count: 0 }] : levels;
  return (
    <div role="group" aria-label="What each row is" className="levels">
      <span className="strong">{shown < total ? "On this page, one row for each of" : "One row for each of"}</span>
      <div className="chips">
        <button className="chip" aria-pressed={!way} onClick={() => onWay()}>
          {unit(kind, 2)} <small>{count(shown)}</small>
        </button>
        {all.map((l, i) => {
          const parent = l.way.slice(0, -1);
          // One that does not come right after what it is in says where it is.
          const next = parent.length > 0 && sameWay(parent, all[i - 1]?.way ?? []);
          return (
            <button key={JSON.stringify(l.way)} className="chip" aria-pressed={!!way && sameWay(l.way, way)} onClick={() => onWay(l.way)}>
              {next && <span aria-hidden="true">› </span>}
              {!next && parent.length > 0 && <small>{parent.at(-1)} › </small>}
              {l.way.at(-1)} <small>{count(l.count)}</small>
            </button>
          );
        })}
      </div>
    </div>
  );
}

const idOf = ({ row, trail }: Leaf) => `${row.id} ${trail.map((p) => p.at).join(".")}`;

type Shape = {
  way: Way;
  /** For each thing around a row, the record first, the value that tells it apart. */
  tells: (string | undefined)[];
  /** The values and the lists of the things at this level. */
  fields: string[];
  lists: string[];
  places: number[];
  small: boolean;
  fate: ReturnType<typeof fates>;
  width: number;
  onFollow: (r: Row) => void;
  onSelect: (id: string) => void;
};

const labelOf = (thing: Thing, tell?: string) => {
  const cell = tell === undefined ? undefined : open(thing).fields.get(tell);
  const text = cell === undefined ? "" : show(cell);
  // It only tells things apart. All of it is in the row of the thing itself.
  return text.length > 60 ? `${text.slice(0, 59)}…` : text;
};

const Line = memo(function Line({ shape, leaf, record, n, starts, ends, shared, above, takes, on, first }: {
  shape: Shape;
  leaf: Leaf;
  record: Thing;
  n: number;
  /** How many of the things around it the row before and the row after are also in. */
  starts: number;
  ends: number;
  /** How many of them the selected row is also in, the record first. */
  shared: number;
  /** It is not below the selected row. */
  above: boolean;
  /** How many values the selected row takes from rows above it. */
  takes: number;
  on: boolean;
  /** Tab goes here. */
  first: boolean;
}) {
  const { way, tells, fields, lists, places, small, fate, width, onFollow, onSelect } = shape;
  const { row, trail } = leaf;
  const own = trail.length === way.length ? trail.at(-1) : undefined;
  const opened = own && open(own.thing);
  /** How a cell of the thing at depth `i` around the row is marked. */
  const mark = (i: number) => (shared > i ? `of ${starts <= i ? "first" : ""} ${ends <= i ? "final" : ""} ${above && i < takes ? "way" : ""}` : "");
  /** Told on the first row of its thing, and there for the others all the same. */
  const told = (i: number, what: ReactNode) => <span className={starts > i ? "again" : "once"}>{what}</span>;
  const number = (
    <button className="link" tabIndex={-1} aria-label={`Follow ${called(row.from)}`} onClick={(e) => (e.stopPropagation(), onFollow(row))}>
      {row.from.number}
    </button>
  );
  const failed = fate.failed(row) && <Cross says="Has a problem" />;
  const none = <span className="nil">none</span>;
  const around = trail.slice(0, way.length - 1);
  return (
    <>
      {small && starts < way.length && (
        <tr className={`around ${shared >= way.length ? "kin" : ""}`}>
          <th colSpan={width} scope="colgroup">
            <span>
              {failed}
              {number} {labelOf(record, tells[0])}
              {fate.mixed && ` ${row.from.of}`}
              {around.map((p, i) => (
                <span key={i}>
                  {" › "}
                  <small>
                    {way[i]} {p.at + 1}
                  </small>{" "}
                  {labelOf(p.thing, tells[i + 1])}
                </span>
              ))}
              {fate.ends && fate.end(row) && <small> · {fate.end(row)}</small>}
            </span>
          </th>
        </tr>
      )}
      <tr data-leaf={n} tabIndex={first ? 0 : -1} aria-selected={on} className={`${fate.failed(row) ? "bad" : fate.ended(row) ? "ended" : ""} ${shared >= way.length ? "kin" : ""}`} onClick={() => !String(getSelection()) && onSelect(idOf(leaf))}>
        {!small && (
          <>
            <td className={`digits nr ${mark(0)}`}>{told(0, <>{failed}{number}</>)}</td>
            <td className={mark(0)}>{told(0, labelOf(record, tells[0]))}</td>
            {fate.mixed && <td className={mark(0)}>{told(0, row.from.of)}</td>}
            {fate.ends && <td className={`why ${mark(0)}`}>{told(0, fate.end(row))}</td>}
            {way.slice(0, -1).map((_, i) => {
              const p = trail[i];
              if (!p) return <td key={i}>{i === trail.length && none}</td>;
              return (
                <td key={i} className={mark(i + 1)}>
                  {told(i + 1, <><small>{p.at + 1}</small> {labelOf(p.thing, tells[i + 1])}</>)}
                </td>
              );
            })}
          </>
        )}
        <td className="rank">{own ? <>{own.at + 1} <small>of {own.of}</small></> : (small || trail.length === way.length - 1) && none}</td>
        {fields.map((f, i) => {
          const cell = opened?.fields.get(f);
          return (
            <td key={f} className={`inner-value ${cell !== undefined && isDigits(cell) ? "digits" : ""}`}>
              {cell !== undefined && <Value cell={cell} places={places[i]} />}
            </td>
          );
        })}
        {lists.map((name) => {
          const list = opened?.lists.get(name);
          return (
            <td key={name} className="inner-value">
              {opened && (list ? <small>{count(list.length)} inside</small> : none)}
            </td>
          );
        })}
      </tr>
    </>
  );
});

export function Unfolded({ way, things, data, counted, table, busy, onFilter }: {
  way: Way;
  /** What is inside each record of `data`. */
  things: Thing[];
  data: Rows;
  counted: Counted;
  table: Table;
  /** Other records are on their way. */
  busy: boolean;
  onFilter: (f: Filter) => void;
}) {
  const small = useSmall();
  const box = useRef<HTMLDivElement>(null);
  const [most, setMost] = useState(MOST);
  const [at, setAt] = useState<string>();
  const name = way.at(-1)!;

  const leaves = useMemo(() => unfold(data.rows, things, way), [data, things, way]);
  const records = useMemo(() => new Map(data.rows.map((r, i) => [r, things[i]])), [data, things]);
  // The row after the last one is in nothing of the last one.
  const shares = useMemo(() => [0, ...leaves.slice(1).map((l, i) => together(leaves[i], l)), 0], [leaves]);
  // What is called again in these stays the same, so that only marked rows are drawn again.
  const latest = useRef(onFilter);
  latest.current = onFilter;
  const shape = useMemo<Shape>(() => {
    const own = leaves.flatMap((l) => (l.trail.length === way.length ? [l.trail.at(-1)!.thing] : []));
    const { fields, lists } = namesIn(own);
    const fate = fates(counted, data.rows);
    return {
      way,
      // The first field tells records apart, as in the table of records.
      tells: [data.fields[0], ...way.slice(0, -1).map((_, i) => telling(things, way.slice(0, i + 1)))],
      fields,
      lists,
      places: fields.map((f) => Math.max(0, ...own.map((t) => decimals(open(t).fields.get(f) ?? null)))),
      small,
      fate,
      width: 1 + fields.length + lists.length + (small ? 0 : 1 + way.length + Number(fate.mixed) + Number(fate.ends)),
      onFollow: (r) => latest.current({ id: `${counted.name} #${r.id}`, label: called(r.from), clause: { stage: counted.name, record: r.id } }),
      onSelect: (id) => setAt((was) => (was === id ? undefined : id)),
    };
  }, [leaves, things, data, counted, way, small]);
  const { fields, lists, tells, fate } = shape;

  const visible = leaves.slice(0, most);
  const here = at === undefined ? -1 : visible.findIndex((l) => idOf(l) === at);
  const chosen = visible[here];
  const kept = leaves.filter((l) => l.trail.length < way.length).length;

  const focus = (n: number) => {
    const frame = box.current!;
    const row = frame.querySelector<HTMLElement>(`[data-leaf="${n}"]`)!;
    const { scrollLeft } = frame;
    row.focus({ preventScroll: true });
    row.scrollIntoView({ block: "nearest" });
    frame.scrollLeft = scrollLeft;
  };
  const onKey = (e: KeyboardEvent) => {
    if (!(e.target instanceof HTMLElement) || !e.target.dataset.leaf || e.altKey || e.ctrlKey || e.metaKey) return;
    const n = Number(e.target.dataset.leaf);
    const ways: { [key: string]: number } = { ArrowDown: n + 1, ArrowUp: n - 1, PageDown: n + 10, PageUp: n - 10, Home: 0, End: visible.length - 1 };
    const to = ways[e.key];
    if (to !== undefined) {
      const next = Math.max(0, Math.min(visible.length - 1, to));
      setAt(idOf(visible[next]));
      focus(next);
    } else if (e.key === " ") shape.onSelect(idOf(visible[n]));
    else if (e.key === "Enter") shape.onFollow(visible[n].row);
    else if (e.key === "Escape" && chosen) setAt(undefined);
    else return;
    e.preventDefault();
  };

  const digits = (f: string) => leaves.some((l) => l.trail.length === way.length && isDigits(open(l.trail.at(-1)!.thing).fields.get(f) ?? null));
  const word = unit(counted.kind, 1);
  return (
    <>
      <p className="hint">{sayUnfolded(leaves.length, kept, name, { shown: data.rows.length, total: data.total, kind: counted.kind })}</p>
      <div className="gridbox" role="region" aria-label={`Rows for ${name} at ${counted.name}`}>
        {busy && <span className="on-its-way" aria-hidden="true" />}
        <div ref={box} className={`table grid unfolded ${table.dense ? "dense" : ""} ${busy ? "stale" : ""}`}>
          <table role="grid" aria-label={`Rows for ${name} at ${counted.name}`} aria-busy={busy} onKeyDown={onKey}>
            <thead>
              <tr>
                {!small && (
                  <>
                    <th scope="col" className="digits nr">
                      #
                    </th>
                    <th scope="col">{data.fields[0]}</th>
                    {fate.mixed && <th scope="col">read from</th>}
                    {fate.ends && <th scope="col">what happened</th>}
                    {way.slice(0, -1).map((n, i) => (
                      <th key={i} scope="col">
                        {n}
                        {tells[i + 1] && <small className="type">{tells[i + 1]}</small>}
                      </th>
                    ))}
                  </>
                )}
                <th scope="col" className="rank">
                  {name}
                </th>
                {fields.map((f) => (
                  <th key={f} scope="col" className={digits(f) ? "digits" : ""}>
                    {f || "value"}
                  </th>
                ))}
                {lists.map((l) => (
                  <th key={l} scope="col">
                    {l}
                  </th>
                ))}
              </tr>
            </thead>
            <tbody>
              {visible.map((leaf, n) => (
                <Line
                  key={idOf(leaf)}
                  shape={shape}
                  leaf={leaf}
                  record={records.get(leaf.row)!}
                  n={n}
                  starts={shares[n]}
                  ends={shares[n + 1]}
                  shared={chosen ? together(chosen, leaf) : 0}
                  above={n <= here}
                  takes={chosen ? shares[here] : 0}
                  on={n === here}
                  first={n === Math.max(0, here)}
                />
              ))}
            </tbody>
          </table>
        </div>
        <div className="under">
          <p className="cell-says whole" aria-live="polite">
            {chosen ? (
              belongs(
                name,
                chosen.trail.length === way.length ? { at: chosen.trail.at(-1)!.at + 1, of: chosen.trail.at(-1)!.of } : undefined,
                [{ name: word, at: chosen.row.from.number, label: labelOf(records.get(chosen.row)!, tells[0]) }, ...chosen.trail.slice(0, way.length - 1).map((p, i) => ({ name: way[i], at: p.at + 1, label: labelOf(p.thing, tells[i + 1]) }))].reverse(),
              )
            ) : (
              <span className="hint">Select a row to see what it belongs to. The arrow keys go to the next one.</span>
            )}
          </p>
          {chosen && (
            <button className="link" onClick={() => shape.onFollow(chosen.row)}>
              Follow this {word}
            </button>
          )}
          <div className="setup">
            <button className="rows-size" aria-pressed={table.dense} onClick={() => table.setDense(!table.dense)}>
              Compact rows
            </button>
          </div>
        </div>
      </div>
      {leaves.length > most && (
        <button onClick={() => setMost(most + MOST)}>
          Show {count(Math.min(MOST, leaves.length - most))} more of {count(leaves.length)} rows
        </button>
      )}
    </>
  );
}
