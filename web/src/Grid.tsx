// The records of a step as a table to work in: types, aligned decimals, a head
// and a first field that stay in view, fields to hide and widen, and the keyboard.
import { useEffect, useRef, useState } from "react";
import type { CSSProperties, FocusEvent, KeyboardEvent, PointerEvent as Pressed } from "react";
import type { Cell, Column as Held, Columns, Counted, Row, Rows } from "./api";
import type { Filter } from "./Details";
import { useGlide } from "./motion";
import { called, count, isDigits, isProblem, isQuiet, outcome, share, show, unit } from "./words";

const MOST_COLUMNS = 60;
const NARROWEST = 72;
const WIDEST = 900;
const STEP = 40;

/** What someone did to the columns, kept while they look at one record and come back. */
export type Shape = { hidden: string[]; widths: { [field: string]: number } };

type Column = { name: string; at: number };
/** A column that holds no field: the number of the record, what became of it, and where it was read. */
type Own = "number" | "end" | "from";
type Spot = Own | Column;
/** The value or heading that the keyboard is on. It stays with its record when the rows move. */
type At = { row: number | "head"; col: string };

/** No field can have this name, because a name has no control character. */
const own = (o: Own) => `\0${o}`;
const keyOf = (s: Spot) => (typeof s === "string" ? own(s) : s.name);

const DENSE = "klinx-compact-rows";

/** Kept in this browser, for every step and pipeline. Some browsers refuse. */
function wasDense() {
  try {
    return localStorage.getItem(DENSE) === "yes";
  } catch {
    return false;
  }
}
function keepDense(dense: boolean) {
  try {
    if (dense) localStorage.setItem(DENSE, "yes");
    else localStorage.removeItem(DENSE);
  } catch {
    // It then lasts until the table is closed.
  }
}

const decimals = (cell: Cell) => (isDigits(cell) ? (/^-?\d+\.(\d+)$/.exec(show(cell))?.[1].length ?? 0) : 0);

/** The spaces at both ends, which change what a value matches. */
function around(cell: Cell) {
  if (typeof cell !== "string") return { front: "", body: show(cell), behind: "" };
  const [, front, body, behind] = /^( *)([^]*?)( *)$/.exec(cell)!;
  return { front, body, behind };
}

/** One value. `places` is how many decimals its column has, so that the points line up. */
export function Value({ cell, places = 0 }: { cell: Cell; places?: number }) {
  if (isQuiet(cell)) return <span className="nil">{show(cell)}</span>;
  if (isDigits(cell)) {
    const has = decimals(cell);
    const missing = places > has ? (has ? "" : ".") + "0".repeat(places - has) : undefined;
    return <span data-pad={missing}>{show(cell)}</span>;
  }
  const { front, body, behind } = around(cell);
  return (
    <>
      {front && <span className="space">{front}</span>}
      {body}
      {behind && <span className="space">{behind}</span>}
    </>
  );
}

/** Marks what went wrong, next to the colour that also says so. */
export function Cross({ says }: { says: string }) {
  return (
    <svg role="img" aria-label={says} className="cross" width="9" height="9" viewBox="0 0 12 12">
      <path d="M2 2l8 8M10 2l-8 8" />
    </svg>
  );
}

const TYPES: { [type: string]: string } = { string: "text", int: "whole number", float: "decimal number", bool: "true or false", date: "date" };
const sayType = (type?: string) => type && `${TYPES[type.replace("?", "")] ?? type.replace("?", "")}${type.endsWith("?") ? ", can be empty" : ""}`;
const EMPTY: { [shown: string]: string } = { empty: "has no value", blank: "is a text with nothing in it", "not set": "was never set" };

/** What cannot be seen in a cell: the kind of value, its length and its outer spaces. */
function about(cell: Cell, type?: string) {
  const { front, body, behind } = around(cell);
  const spaces = (s: string, where: string) => s && `${s.length} ${s.length === 1 ? "space" : "spaces"} ${where}`;
  return [
    !isQuiet(cell) && sayType(type),
    ...(body ? [spaces(front, "in front"), spaces(behind, "behind")] : [spaces(front, "and nothing else")]),
    typeof cell === "string" && cell.length > 24 && `${count(cell.length)} characters`,
  ].filter(Boolean).join(" · ");
}

function sayHeld({ distinct, empty }: Held, total: number) {
  if (empty) return `${count(empty)} empty`;
  if (distinct === total && total > 1) return "all different";
  return `${count(distinct)} ${distinct === 1 ? "value" : "values"}`;
}

const PARTS = 8;

/** What a field holds: its values as parts of a bar where they are few, and in words. */
function Holds({ name, held, total, open, onOpen }: { name: string; held?: Held; total: number; open: boolean; onOpen: () => void }) {
  if (!held) return <span className="holds" aria-hidden="true" />;
  const parts = held.top?.slice(0, PARTS);
  const others = held.top?.slice(PARTS).reduce((n, t) => n + t.count, 0);
  return (
    <button className="holds" tabIndex={-1} aria-pressed={open} aria-label={`Break down by ${name}: ${sayHeld(held, total)}`} onClick={onOpen}>
      <span className={`parts ${parts ? "" : "many"}`} aria-hidden="true">
        {parts?.map((t) => <i key={show(t.value)} className={isQuiet(t.value) ? "none" : ""} style={{ flexGrow: t.count }} />)}
        {!!others && <i className="others" style={{ flexGrow: others }} />}
      </span>
      <small>{sayHeld(held, total)}</small>
    </button>
  );
}

export function Grid({
  keys,
  data,
  counted,
  stage,
  types,
  summary,
  by,
  onBy,
  order,
  onSort,
  onFilter,
  busy,
  shape,
  onShape,
}: {
  /** What a lookup goes by, which tells why a record found no match. */
  keys: string[];
  data: Rows;
  counted: Counted;
  stage: string;
  types: Map<string, string | undefined>;
  /** What each field holds, once it is known. */
  summary?: Columns;
  /** The field that the records are broken down by. */
  by: string | null;
  onBy: (field: string) => void;
  order: { field: string; descending: boolean } | null;
  onSort: (field: string) => void;
  onFilter: (f: Filter) => void;
  /** Other records are on their way. */
  busy: boolean;
  shape: Shape;
  onShape: (change: (was: Shape) => Shape) => void;
}) {
  const [all, setAll] = useState(false);
  const [at, setAt] = useState<At>();
  const [told, setTold] = useState("");
  const [dense, setDense] = useState(wasDense);
  const box = useRef<HTMLDivElement>(null);
  useGlide(box, data.rows.map((r) => r.id).join());

  const fresh = new Set(counted.fields.filter((f) => f.new).map((f) => f.name));
  // The first field, then what a lookup goes by and what this stage made, then the rest.
  const places = data.fields.map((name, at) => ({ name, at }));
  const kept = places.filter((p) => !fresh.has(p.name));
  const early = (p: Column) => keys.includes(p.name);
  const columns = [...kept.slice(0, 1), ...kept.slice(1).filter(early), ...places.filter((p) => fresh.has(p.name)), ...kept.slice(1).filter((p) => !early(p))];
  const chosen = columns.filter((c, i) => !i || !shape.hidden.includes(c.name));
  const visible = all ? chosen : chosen.slice(0, MOST_COLUMNS);

  const outcomes = new Map(counted.outcomes.map((o) => [o.key, o]));
  const failed = (r: Row) => !!outcomes.get(r.outcome) && isProblem(outcomes.get(r.outcome)!);
  const ended = (r: Row) => !!outcomes.get(r.outcome)?.ends;
  const end = (r: Row) => {
    const o = outcomes.get(r.outcome);
    return !o ? "" : o.kind === "unmatched" ? "no match found" : o.ends ? outcome(o, counted.kind) : "";
  };
  // When every record ended the same way, the heading already says so.
  const ends = counted.outcomes.filter((o) => o.shown).length > 1 && data.rows.some(end);

  // Records of several sources can have the same number.
  const mixed = new Set(data.rows.map((r) => r.from.of)).size > 1;

  const spots: Spot[] = ["number", ...visible.slice(0, 1), ...(mixed ? ["from" as const] : []), ...(ends ? ["end" as const] : []), ...visible.slice(1)];
  const digits = new Set(visible.filter((c) => data.rows.some((r) => isDigits(r.cells[c.at]))));
  const longest = new Map(visible.map((c) => [c, Math.max(...data.rows.map((r) => decimals(r.cells[c.at])))]));

  // What was selected can be on another page now, or hidden.
  const row = data.rows.findIndex((r) => r.id === at?.row);
  const col = spots.findIndex((s) => keyOf(s) === at?.col);
  const here = at && col >= 0 && (at.row === "head" || row >= 0) ? { row, col } : undefined;
  const spot = here && spots[here.col];
  const record = here && data.rows[here.row];
  const cell = record && typeof spot === "object" ? record.cells[spot.at] : undefined;

  const held = new Map(summary?.columns.map((c) => [c.field, c]));
  const selected = typeof spot === "object" ? held.get(spot.name) : undefined;
  const known = cell !== undefined && summary ? selected?.top?.find((t) => show(t.value) === show(cell))?.count : undefined;

  const select = (r: number, c: number) => {
    setTold("");
    setAt({ row: r < 0 ? "head" : data.rows[r].id, col: keyOf(spots[c]) });
  };
  const go = (r: number, c: number) => {
    r = Math.max(-1, Math.min(data.rows.length - 1, r));
    // The number of a record has a heading that does nothing.
    c = Math.max(r < 0 ? 1 : 0, Math.min(spots.length - 1, c));
    if (!spots[c]) return;
    select(r, c);
    const frame = box.current!;
    const to = frame.querySelector<HTMLElement>(`[data-at="${r} ${c}"]`)!;
    to.focus({ preventScroll: true });
    to.scrollIntoView({ block: "nearest", inline: "nearest" });
    // The head and the first columns lie over the rest.
    const lies = to.getBoundingClientRect();
    const under = frame.querySelector("thead")!.getBoundingClientRect().bottom - lies.top;
    if (r >= 0 && under > 0) frame.scrollTop -= under;
    // On a narrow screen only the numbers stay in view.
    const stays = [...frame.querySelectorAll<HTMLElement>("thead :is(.nr, [data-first])")].filter((h) => getComputedStyle(h).left !== "auto");
    const behind = Math.max(...stays.map((h) => h.getBoundingClientRect().right)) - lies.left;
    if (c >= stays.length && behind > 0) frame.scrollLeft -= behind;
  };

  const follow = (r: Row) => onFilter({ id: `${stage} #${r.id}`, label: called(r.from), clause: { stage, record: r.id } });
  const same = (c: Column, value: Cell) => {
    const quiet = isQuiet(value);
    const text = show(value);
    onFilter({ id: `${stage} ${c.name} ${quiet ? "empty" : text}`, label: `${c.name} is ${text}`, clause: { stage, field: { name: c.name, op: quiet ? "empty" : "same", value: quiet ? "" : text } } });
  };
  const copy = async (value: Cell) => {
    try {
      // Only a page with a safe address has a clipboard.
      await navigator.clipboard.writeText(isQuiet(value) ? "" : show(value));
      setTold("Copied");
    } catch {
      setTold("The browser did not allow copying");
    }
  };

  const widthOf = (name: string) => [...box.current!.querySelectorAll<HTMLElement>("thead [data-field]")].find((h) => h.dataset.field === name)!.getBoundingClientRect().width;
  const resize = (name: string, width?: number) =>
    onShape((was) => {
      const { [name]: _, ...others } = was.widths;
      return { ...was, widths: width ? { ...others, [name]: Math.max(NARROWEST, Math.min(WIDEST, Math.round(width))) } : others };
    });
  const drag = (e: Pressed<HTMLSpanElement>, name: string) => {
    if (e.button) return;
    e.preventDefault();
    const grip = e.currentTarget;
    const from = e.clientX;
    const was = widthOf(name);
    const stop = new AbortController();
    grip.setPointerCapture(e.pointerId);
    grip.addEventListener("pointermove", (m: PointerEvent) => resize(name, was + m.clientX - from), { signal: stop.signal });
    grip.addEventListener("lostpointercapture", () => stop.abort(), { signal: stop.signal });
  };
  /** As wide as its longest value, or as it was without a chosen width. */
  const fit = (c: Column) => {
    if (shape.widths[c.name]) return resize(c.name);
    const cells = box.current!.querySelectorAll<HTMLElement>(`[data-at$=" ${spots.indexOf(c)}"]`);
    resize(c.name, Math.max(...[...cells].map((el) => el.scrollWidth)) + 2);
  };
  const sized = (name: string): CSSProperties | undefined => {
    const width = shape.widths[name];
    return width ? { width, minWidth: width, maxWidth: width } : undefined;
  };

  const onKey = (e: KeyboardEvent) => {
    if (!here || !(e.target instanceof HTMLElement) || !e.target.dataset.at || e.altKey) return;
    const { row: r, col: c } = here;
    const last = data.rows.length - 1;
    const far = e.ctrlKey || e.metaKey;
    if (e.shiftKey && r < 0 && typeof spot === "object" && (e.key === "ArrowLeft" || e.key === "ArrowRight")) {
      e.preventDefault();
      return resize(spot.name, widthOf(spot.name) + (e.key === "ArrowLeft" ? -STEP : STEP));
    }
    if (far && e.key.toLowerCase() === "c" && cell !== undefined && !String(getSelection())) {
      e.preventDefault();
      return void copy(cell);
    }
    if (e.key === "Enter") {
      e.preventDefault();
      if (!record) return typeof spot === "object" ? onSort(spot.name) : undefined;
      if (spot === "number") return follow(record);
      return typeof spot === "object" ? same(spot, record.cells[spot.at]) : undefined;
    }
    const ways: { [key: string]: [number, number] } = {
      ArrowDown: [far ? last : r + 1, c],
      ArrowUp: [far ? 0 : r - 1, c],
      ArrowLeft: [r, far ? 0 : c - 1],
      ArrowRight: [r, far ? spots.length : c + 1],
      Home: [far ? 0 : r, 0],
      End: [far ? last : r, spots.length],
      PageDown: [r + 10, c],
      PageUp: [Math.max(0, r - 10), c],
    };
    const way = ways[e.key];
    if (!way) return;
    e.preventDefault();
    go(...way);
  };
  // Tab goes to one place in the table, and the arrow keys go on from there.
  const place = (r: number, c: number) => ({
    "data-at": `${r} ${c}`,
    tabIndex: (here ? here.row === r && here.col === c : !r && !c) ? 0 : -1,
    onFocus: (e: FocusEvent) => {
      // A pressed button gets the focus before its click. The line below the
      // table would change its height, and the button could move away.
      if (e.target !== e.currentTarget) return;
      if (here?.row !== r || here.col !== c) select(r, c);
    },
  });
  // A click at the end of a selection of text only ends the selection.
  const onCell = (r: number, c: number) => () => {
    if (!String(getSelection())) go(r, c);
  };

  return (
    <>
      <div className="gridbox" role="region" aria-label={`Records at ${stage}`}>
        {busy && <span className="on-its-way" aria-hidden="true" />}
        <div ref={box} className={`table grid ${dense ? "dense" : ""} ${busy ? "stale" : ""}`}>
          <table role="grid" aria-label={`Records at ${stage}`} aria-busy={busy} onKeyDown={onKey}>
            <thead>
              <tr>
                {spots.map((s, c) =>
                  s === "number" ? (
                    <th key={keyOf(s)} scope="col" className="digits nr">
                      #
                    </th>
                  ) : s === "end" || s === "from" ? (
                    <th key={keyOf(s)} scope="col" {...place(-1, c)}>
                      <span className="name">{s === "end" ? "what happened" : "read from"}</span>
                    </th>
                  ) : (
                    <th
                      key={s.name}
                      scope="col"
                      data-first={c === 1 || undefined}
                      data-field={s.name}
                      {...place(-1, c)}
                      style={sized(s.name)}
                      className={digits.has(s) ? "digits" : ""}
                      aria-sort={order?.field === s.name ? (order.descending ? "descending" : "ascending") : undefined}
                    >
                      <button className="name" tabIndex={-1} onClick={() => (go(-1, c), onSort(s.name))} title={`Sort by ${s.name}`}>
                        <span>{s.name}</span>
                        <span aria-hidden="true" className="sorted">
                          {order?.field === s.name && (order.descending ? "↓" : "↑")}
                        </span>
                      </button>
                      <small className="type">
                        {fresh.has(s.name) && <em>new </em>}
                        {types.get(s.name)}
                      </small>
                      <Holds name={s.name} held={held.get(s.name)} total={summary?.total ?? 0} open={by === s.name} onOpen={() => (go(-1, c), onBy(s.name))} />
                      <span className="grip" aria-hidden="true" title="Drag to change the width. Double-click to fit the values" onPointerDown={(e) => drag(e, s.name)} onDoubleClick={() => fit(s)} />
                    </th>
                  ),
                )}
              </tr>
            </thead>
            <tbody>
              {data.rows.map((r, n) => (
                <tr key={r.id} data-row={r.id} className={`${failed(r) ? "bad" : ended(r) ? "ended" : ""} ${here?.row === n ? "at" : ""}`}>
                  {spots.map((s, c) => {
                    const on = here?.row === n && here.col === c;
                    if (s === "number")
                      return (
                        <td key={keyOf(s)} {...place(n, c)} aria-selected={on} className="digits nr">
                          {failed(r) && <Cross says="Has a problem" />}
                          <button className="link" tabIndex={-1} aria-label={`Follow ${unit(r.from.kind, 1)} ${r.from.number}${mixed ? ` of ${r.from.of}` : ""}`} onClick={() => follow(r)}>
                            {r.from.number}
                          </button>
                        </td>
                      );
                    if (s === "from")
                      return (
                        <td key={keyOf(s)} {...place(n, c)} aria-selected={on} onClick={onCell(n, c)}>
                          {r.from.of}
                        </td>
                      );
                    if (s === "end")
                      return (
                        <td key={keyOf(s)} {...place(n, c)} aria-selected={on} className="why" onClick={onCell(n, c)}>
                          {end(r)}
                        </td>
                      );
                    const value = r.cells[s.at];
                    const culprit = !!r.value && s.name === outcomes.get(r.outcome)?.field && show(value) === r.value;
                    return (
                      <td
                        key={s.name}
                        data-first={c === 1 || undefined}
                        {...place(n, c)}
                        style={sized(s.name)}
                        aria-selected={on}
                        className={`${isDigits(value) ? "digits" : ""} ${culprit || (keys.includes(s.name) && failed(r)) ? "cause" : ""}`}
                        onClick={onCell(n, c)}
                      >
                        <Value cell={value} places={longest.get(s)} />
                      </td>
                    );
                  })}
                </tr>
              ))}
            </tbody>
          </table>
        </div>
        <div className="under">
          <p className="cell-says" aria-live="polite">
            {cell !== undefined && typeof spot === "object" ? (
              <>
                <span className="code">{spot.name}</span> <span className="is">{isQuiet(cell) ? EMPTY[show(cell)] : show(cell)}</span> <small>{[about(cell, types.get(spot.name)), known !== undefined && `in ${count(known)} of ${count(summary!.total)}, ${share(known, summary!.total)}`].filter(Boolean).join(" · ")}</small>
              </>
            ) : selected && typeof spot === "object" ? (
              <>
                <span className="code">{spot.name}</span> {sayHeld(selected, summary!.total)}
                <small>Enter sorts. Shift with the left or right arrow key changes the width.</small>
              </>
            ) : (
              <span className="hint">
                {spot && !record && typeof spot === "object"
                  ? "Enter sorts. Shift with the left or right arrow key changes the width."
                  : spot === "number"
                    ? `Enter follows this ${unit(counted.kind, 1)} through every step.`
                    : "Select a value to read all of it. The arrow keys go to the next one."}
              </span>
            )}
          </p>
          {selected && !record && (
            <button className="link" onClick={() => onBy(selected.field)}>
              {by === selected.field ? "Close the breakdown" : `Break down by ${selected.field}`}
            </button>
          )}
          {cell !== undefined && typeof spot === "object" && (
            <span className="row">
              <button className="link" onClick={() => same(spot, cell)}>
                Show only records with this value
              </button>
              <button className="link" onClick={() => copy(cell)}>
                Copy
              </button>
              <span role="status">{told}</span>
            </span>
          )}
          <button
            className="rows-size"
            aria-pressed={dense}
            onClick={() => {
              setDense(!dense);
              keepDense(!dense);
            }}
          >
            Compact rows
          </button>
          <Choose columns={columns} shown={chosen.length} fresh={fresh} types={types} hidden={shape.hidden} onHide={(hidden) => onShape((was) => ({ ...was, hidden }))} />
        </div>
      </div>
      {chosen.length > visible.length && (
        <button onClick={() => setAll(true)}>
          Show all {count(chosen.length)} fields
        </button>
      )}
    </>
  );
}

/** Which fields have a column. The first one always has, since it tells the records apart. */
function Choose({ columns, shown, fresh, types, hidden, onHide }: { columns: Column[]; shown: number; fresh: Set<string>; types: Map<string, string | undefined>; hidden: string[]; onHide: (names: string[]) => void }) {
  const [open, setOpen] = useState(false);
  const menu = useRef<HTMLDivElement>(null);
  const button = useRef<HTMLButtonElement>(null);
  useEffect(() => {
    if (!open) return;
    const away = (e: Event) => {
      if (!menu.current?.contains(e.target as Node)) setOpen(false);
    };
    addEventListener("pointerdown", away);
    addEventListener("focusin", away);
    return () => {
      removeEventListener("pointerdown", away);
      removeEventListener("focusin", away);
    };
  }, [open]);
  const others = columns.slice(1);
  return (
    <div
      ref={menu}
      className="choose"
      onKeyDown={(e) => {
        if (e.key !== "Escape" || !open) return;
        // Escape would also close what this table is in.
        e.stopPropagation();
        setOpen(false);
        button.current?.focus();
      }}
    >
      <button ref={button} aria-expanded={open} onClick={() => setOpen(!open)}>
        {shown < columns.length ? `${count(shown)} of ${count(columns.length)} fields` : "Choose fields"}
      </button>
      {open && (
        <div className="pop" role="group" aria-label="Fields to show">
          <div className="row">
            <button className="link" disabled={shown === columns.length} onClick={() => onHide([])}>
              Show all
            </button>
            {others.some((c) => fresh.has(c.name)) && (
              <button className="link" onClick={() => onHide(others.filter((c) => !fresh.has(c.name)).map((c) => c.name))}>
                Only what this step sets
              </button>
            )}
          </div>
          {columns.map((c, i) => (
            <label key={c.name}>
              <input type="checkbox" checked={!i || !hidden.includes(c.name)} disabled={!i} onChange={(e) => onHide(e.target.checked ? hidden.filter((n) => n !== c.name) : [...hidden, c.name])} />
              <span className="code">{c.name}</span> <small>{types.get(c.name)}</small>
            </label>
          ))}
        </div>
      )}
    </div>
  );
}

const BONES = [52, 110, 84, 64, 130, 90];

/** Where a table will be, while its first answer is on its way. */
export function Waiting({ says }: { says: string }) {
  return (
    <div className="bones" role="status">
      <span className="visually-hidden">{says}</span>
      {[0, 1, 2, 3, 4, 5].map((r) => (
        <div key={r} aria-hidden="true">
          {BONES.map((width, i) => (
            <i key={i} style={{ width: width - ((r * 17 + i * 23) % 30) }} />
          ))}
        </div>
      ))}
    </div>
  );
}
