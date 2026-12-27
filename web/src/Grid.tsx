// The records of a step as a table to work in: types, aligned decimals, a head,
// fields and records that stay in view, fields to hide and widen, and the keyboard.
import { useLayoutEffect, useRef, useState } from "react";
import type { CSSProperties, FocusEvent, KeyboardEvent, ReactNode, PointerEvent as Pressed } from "react";
import type { Cell, Column as Held, Columns, Correlation, Counted, From, Named, Row, Rows } from "./api";
import { at as placeOf, following, keyOf } from "./correlation";
import { GroupTag, HeldMark, KeyFields } from "./Correlation";
import type { Filter } from "./Details";
import { useGlide } from "./motion";
import { Pop } from "./parts";
import { MOST_HELD, sameRecord, useSmall } from "./views";
import type { Layout, Table } from "./views";
import { called, count, isDigits, isProblem, isQuiet, list, outcome, share, show, unit } from "./words";

const MOST_COLUMNS = 60;
const NARROWEST = 72;
const WIDEST = 900;
const STEP = 40;
/** The least that is left beside what stays at the left. */
const ROOM = 110;

type Column = { name: string; at: number };
/** A column that holds no field: the number of the record, its correlation group, what became of it, and where it was read. */
type Own = "number" | "group" | "end" | "from";
type Spot = Own | Column;
/** The value or heading that the keyboard is on. It stays with its record when the rows move. */
type At = { row: number | "head"; col: string };

/** No field can have this name, because a name has no control character. */
const own = (o: Own) => `\0${o}`;
const spotKey = (s: Spot) => (typeof s === "string" ? own(s) : s.name);

/** How many digits a number has after its point. */
export const decimals = (cell: Cell) => (isDigits(cell) ? (/^-?\d+\.(\d+)$/.exec(show(cell))?.[1].length ?? 0) : 0);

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

/** Something that stays in view. */
const Pinned = ({ says }: { says?: string }) => (
  <svg className="pinned-mark" width="10" height="10" viewBox="0 0 12 12" {...(says ? { role: "img", "aria-label": says } : { "aria-hidden": true })}>
    <path d="M3.5 1h5M4.5 1v4L2.5 7.5h7L7.5 5V1M6 7.5V11.5" />
  </svg>
);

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

/** What became of the records here, where the heading does not say it for all of them. */
export function fates(counted: Counted, rows: Row[]) {
  const outcomes = new Map(counted.outcomes.map((o) => [o.key, o]));
  const failed = (r: Row) => !!outcomes.get(r.outcome) && isProblem(outcomes.get(r.outcome)!);
  const ended = (r: Row) => !!outcomes.get(r.outcome)?.ends;
  const end = (r: Row) => {
    const o = outcomes.get(r.outcome);
    if (!o) return "";
    const here = o.kind === "unmatched" ? "no match found" : o.ends && o.kind !== "held" ? outcome(o, counted.kind) : "";
    const group = r.held ? (o.kind === "held" ? "held back" : "will be held back") : r.failed && !o.ends ? `fails at ${placeOf(r.failed)}` : "";
    return [here, group].filter(Boolean).join(", ");
  };
  // When every record ended the same way, the heading already says so.
  const ends = (counted.outcomes.filter((o) => o.shown).length > 1 || rows.some((r) => r.held || r.failed)) && rows.some(end);
  // Records of several sources can have the same number.
  const mixed = new Set(rows.map((r) => r.from.of)).size > 1;
  return { outcomes, failed, ended, end, ends, mixed };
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
  table,
  held: records,
  onHold,
  named,
  views,
  correlation,
  meet = false,
  onGroup,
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
  table: Table;
  /** The records that stay at the top. */
  held: From[];
  onHold: (held: From[]) => void;
  /** Those records as they are at this step, in the same order, once they are known. */
  named?: (Named["records"][number] | undefined)[];
  /** The way to the saved views. */
  views: ReactNode;
  correlation?: Correlation | null;
  /** Correlation groups of several sources can be here. */
  meet?: boolean;
  /** Show only one correlation group. */
  onGroup?: (f: Filter) => void;
}) {
  const [all, setAll] = useState(false);
  const [at, setAt] = useState<At>();
  const [told, setTold] = useState("");
  const box = useRef<HTMLDivElement>(null);
  const small = useSmall();
  const { layout, dense } = table;
  const shape = (change: (was: Layout) => Layout) => table.change(change);

  // A record that was just pinned is known before the server says where it is.
  const tops = records.flatMap((from, i) => named?.[i]?.rows ?? data.rows.filter((r) => sameRecord(r.from, from)));
  const rows = [...tops, ...data.rows.filter((r) => !tops.some((t) => t.id === r.id))];
  useGlide(box, rows.map((r) => r.id).join());

  const fresh = new Set(counted.fields.filter((f) => f.new).map((f) => f.name));
  // The first field, then what a lookup goes by and what this stage made, then the rest.
  const places = data.fields.map((name, at) => ({ name, at }));
  const kept = places.filter((p) => !fresh.has(p.name));
  const early = (p: Column) => keys.includes(p.name);
  const columns = [...kept.slice(0, 1), ...kept.slice(1).filter(early), ...places.filter((p) => fresh.has(p.name)), ...kept.slice(1).filter((p) => !early(p))];
  // A step that sets nothing would have an empty table.
  const onlyFresh = layout.fresh && columns.slice(1).some((c) => fresh.has(c.name));
  const usual = small ? [] : columns.slice(0, 1).map((c) => c.name);
  const wanted = layout.pinned?.length && !layout.pinned.some((n) => columns.some((c) => c.name === n)) ? usual : (layout.pinned ?? usual);
  const chosen = columns.filter((c, i) => !i || (onlyFresh ? fresh.has(c.name) || wanted.includes(c.name) : !layout.hidden.includes(c.name)));
  const pinned = wanted.flatMap((n) => chosen.find((c) => c.name === n) ?? []);
  const pins = pinned.map((c) => c.name);
  const ordered = [...pinned, ...chosen.filter((c) => !pins.includes(c.name))];
  const visible = all ? ordered : ordered.slice(0, MOST_COLUMNS);
  // What tells the records apart comes before what became of them.
  const lead = Math.max(1, pinned.length);

  const { outcomes, failed, ended, end, ends, mixed } = fates(counted, rows);
  // Rows of a total can stand for a group as well.
  const grouped = !!correlation && rows.some((r) => r.group);
  // Records of two sources can go by different fields.
  const names = new Set(rows.flatMap((r) => (r.group ? [keyOf(correlation, r.group.source)?.fields.join("\0") ?? ""] : [])));
  const sameKey = names.size === 1 ? [...names][0] : undefined;
  const several = (correlation?.sources.length ?? 0) > 1;
  const spots: Spot[] = ["number", ...(grouped ? ["group" as const] : []), ...visible.slice(0, lead), ...(mixed ? ["from" as const] : []), ...(ends ? ["end" as const] : []), ...visible.slice(lead)];
  const digits = new Set(visible.filter((c) => rows.some((r) => isDigits(r.cells[c.at]))));
  const longest = new Map(visible.map((c) => [c, Math.max(...rows.map((r) => decimals(r.cells[c.at])))]));

  // What was selected can be on another page now, or hidden.
  const row = rows.findIndex((r) => r.id === at?.row);
  const col = spots.findIndex((s) => spotKey(s) === at?.col);
  const here = at && col >= 0 && (at.row === "head" || row >= 0) ? { row, col } : undefined;
  const spot = here && spots[here.col];
  const record = here && rows[here.row];
  const cell = record && typeof spot === "object" ? record.cells[spot.at] : undefined;

  const held = new Map(summary?.columns.map((c) => [c.field, c]));
  const selected = typeof spot === "object" ? held.get(spot.name) : undefined;
  const known = cell !== undefined && summary ? selected?.top?.find((t) => show(t.value) === show(cell))?.count : undefined;

  // How far from the left each pinned field stays, for as many as leave room for
  // the others, and how far from the top the pinned records do.
  const [stays, setStays] = useState<{ lefts: number[]; top?: number }>({ lefts: [] });
  const topIds = tops.map((r) => r.id).join();
  useLayoutEffect(() => {
    const frame = box.current!;
    const head = frame.querySelector("thead")!;
    const over = frame.querySelector(".pinned-rows");
    const heads = [...head.querySelectorAll("[data-pin]")];
    const measure = () => {
      const lefts: number[] = [];
      let left = head.querySelector(".nr")!.getBoundingClientRect().width;
      for (const h of heads) {
        const { width } = h.getBoundingClientRect();
        if (left + width > frame.clientWidth - ROOM) break;
        lefts.push(left);
        left += width;
      }
      const top = over && head.clientHeight + over.clientHeight <= frame.clientHeight * 0.6 ? head.getBoundingClientRect().height : undefined;
      setStays((was) => (was.top === top && was.lefts.join() === lefts.join() ? was : { lefts, top }));
    };
    measure();
    const watch = new ResizeObserver(measure);
    for (const e of [frame, head, ...(over ? [over] : []), ...heads]) watch.observe(e);
    return () => watch.disconnect();
  }, [pins.join("\0"), topIds, stage]);
  const pinOf = (s: Column) => {
    const i = pinned.indexOf(s);
    const left = stays.lefts[i];
    return { pin: i >= 0 || undefined, left, stay: left === undefined ? "" : `stays ${i === stays.lefts.length - 1 ? "edge" : ""}` };
  };
  const pin = (name: string) =>
    shape((was) => {
      const all = [...(was.pinned ?? []), ...pins.filter((n) => !was.pinned?.includes(n))];
      return { ...was, pinned: pins.includes(name) ? all.filter((n) => n !== name) : [...all.filter((n) => n !== name), name] };
    });
  const isHeld = (r: Row) => records.some((f) => sameRecord(f, r.from));
  const hold = (r: Row) => {
    if (isHeld(r)) return onHold(records.filter((f) => !sameRecord(f, r.from)));
    if (records.length >= MOST_HELD) return setTold(`Unpin a record first. Up to ${MOST_HELD} stay in view.`);
    onHold([...records, r.from]);
  };

  const select = (r: number, c: number) => {
    setTold("");
    setAt({ row: r < 0 ? "head" : rows[r].id, col: spotKey(spots[c]) });
  };
  const go = (r: number, c: number) => {
    r = Math.max(-1, Math.min(rows.length - 1, r));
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
    // The headings stay in view, and the box around them does not.
    const over = r >= tops.length && stays.top !== undefined ? frame.querySelector(".pinned-rows")! : frame.querySelector("thead th")!;
    const under = over.getBoundingClientRect().bottom - lies.top;
    if (r >= 0 && under > 0) frame.scrollTop -= under;
    const first = [...frame.querySelectorAll("thead :is(.nr, .stays)")];
    const behind = Math.max(...first.map((h) => h.getBoundingClientRect().right)) - lies.left;
    if (c >= first.length && behind > 0) frame.scrollLeft -= behind;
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
    shape((was) => {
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
    if (layout.widths[c.name]) return resize(c.name);
    const cells = box.current!.querySelectorAll<HTMLElement>(`[data-at$=" ${spots.indexOf(c)}"]`);
    resize(c.name, Math.max(...[...cells].map((el) => el.scrollWidth)) + 2);
  };
  const sized = (s: Column): CSSProperties => {
    const width = layout.widths[s.name];
    return { left: pinOf(s).left, ...(width && { width, minWidth: width, maxWidth: width }) };
  };

  const onKey = (e: KeyboardEvent) => {
    if (!here || !(e.target instanceof HTMLElement) || !e.target.dataset.at || e.altKey) return;
    const { row: r, col: c } = here;
    const last = rows.length - 1;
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
      if (spot === "group") return box.current!.querySelector<HTMLElement>(`[data-at="${r} ${c}"] button`)?.click();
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

  const line = (r: Row, n: number) => (
    <tr key={r.id} data-row={r.id} className={`${failed(r) ? "bad" : r.held ? "held" : ended(r) ? "ended" : ""} ${here?.row === n ? "at" : ""}`}>
      {spots.map((s, c) => {
        const on = here?.row === n && here.col === c;
        if (s === "number")
          return (
            <td key={spotKey(s)} {...place(n, c)} aria-selected={on} className="digits nr">
              {n < tops.length && <Pinned says="Pinned" />}
              {failed(r) ? <Cross says="Has a problem" /> : r.held && <HeldMark says="Held back" />}
              <button className="link" tabIndex={-1} aria-label={`Follow ${unit(r.from.kind, 1)} ${r.from.number}${mixed ? ` of ${r.from.of}` : ""}`} onClick={() => follow(r)}>
                {r.from.number}
              </button>
            </td>
          );
        if (s === "group") {
          const next = r.group && onGroup && following({ ...r.group, first: r.from.of === stage ? r.id : undefined }, keyOf(correlation, r.group.source)?.fields ?? [], several);
          const tag = r.group && <GroupTag group={r.group} several={meet} />;
          return (
            <td key={spotKey(s)} {...place(n, c)} aria-selected={on} className="of-group" onClick={onCell(n, c)}>
              {next ? (
                <button className="to-group" tabIndex={-1} title="Show only this correlation group" onClick={() => onGroup(next)}>
                  {tag}
                </button>
              ) : (
                tag
              )}
            </td>
          );
        }
        if (s === "from")
          return (
            <td key={spotKey(s)} {...place(n, c)} aria-selected={on} onClick={onCell(n, c)}>
              {r.from.of}
            </td>
          );
        if (s === "end")
          return (
            <td key={spotKey(s)} {...place(n, c)} aria-selected={on} className="why" onClick={onCell(n, c)}>
              {end(r)}
            </td>
          );
        const value = r.cells[s.at];
        const culprit = !!r.value && s.name === outcomes.get(r.outcome)?.field && show(value) === r.value;
        return (
          <td
            key={s.name}
            data-pin={pinOf(s).pin}
            {...place(n, c)}
            style={sized(s)}
            aria-selected={on}
            className={`${isDigits(value) ? "digits" : ""} ${pinOf(s).stay} ${culprit || (keys.includes(s.name) && failed(r)) ? "cause" : ""}`}
            onClick={onCell(n, c)}
          >
            <Value cell={value} places={longest.get(s)} />
          </td>
        );
      })}
    </tr>
  );

  return (
    <>
      <div className="gridbox" role="region" aria-label={`Records at ${stage}`}>
        {busy && <span className="on-its-way" aria-hidden="true" />}
        <div ref={box} className={`table grid ${dense ? "dense" : ""} ${busy ? "stale" : ""}`} style={{ "--digits": Math.max(...rows.map((r) => String(r.from.number).length), 0) } as CSSProperties}>
          <table role="grid" aria-label={`Records at ${stage}`} aria-busy={busy} onKeyDown={onKey}>
            <thead>
              <tr>
                {spots.map((s, c) =>
                  s === "number" ? (
                    <th key={spotKey(s)} scope="col" className="digits nr">
                      #
                    </th>
                  ) : s === "group" ? (
                    <th key={spotKey(s)} scope="col" {...place(-1, c)}>
                      <span className="name">correlation group</span>
                      <small className="type">
                        {sameKey && <KeyFields fields={sameKey.split("\0")} />}
                      </small>
                    </th>
                  ) : s === "end" || s === "from" ? (
                    <th key={spotKey(s)} scope="col" {...place(-1, c)}>
                      <span className="name">{s === "end" ? "what happened" : "read from"}</span>
                    </th>
                  ) : (
                    <th
                      key={s.name}
                      scope="col"
                      data-pin={pinOf(s).pin}
                      data-field={s.name}
                      {...place(-1, c)}
                      style={sized(s)}
                      className={`${digits.has(s) ? "digits" : ""} ${pinOf(s).stay}`}
                      aria-sort={order?.field === s.name ? (order.descending ? "descending" : "ascending") : undefined}
                    >
                      <button className="name" tabIndex={-1} onClick={() => (go(-1, c), onSort(s.name))} title={`Sort by ${s.name}`}>
                        <span>{s.name}</span>
                        <span aria-hidden="true" className="sorted">
                          {order?.field === s.name && (order.descending ? "↓" : "↑")}
                        </span>
                      </button>
                      <small className="type">
                        {pinOf(s).pin && <Pinned says="Pinned" />}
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
            {tops.length > 0 && (
              <tbody className={`pinned-rows ${stays.top === undefined ? "" : "stay"}`} style={{ top: stays.top }}>
                {rows.slice(0, tops.length).map((r, n) => line(r, n))}
              </tbody>
            )}
            <tbody>{rows.slice(tops.length).map((r, n) => line(r, n + tops.length))}</tbody>
          </table>
        </div>
        {records.length > 0 && (
          <div role="group" aria-label="Pinned records" className="pinned-list">
            <span>Pinned</span>
            {records.map((from, i) => {
              const at = named?.[i];
              const listed = at?.rows.length ?? 0;
              return (
                <button key={`${from.of} ${from.number}`} className="chip" aria-label={`Unpin ${called(from)}`} onClick={() => onHold(records.filter((f) => f !== from))}>
                  {called(from)}
                  {at && <small>{!at.found ? "not at this step" : at.found > listed ? `${count(listed)} of ${count(at.found)} times here` : !at.chosen ? "not among the chosen" : ""}</small>}
                  <span aria-hidden="true">×</span>
                </button>
              );
            })}
          </div>
        )}
        {pinned.length > stays.lefts.length && layout.pinned && (
          <p className="pinned-list">
            {stays.lefts.length ? `Only ${list(pins.slice(0, stays.lefts.length))} ${stays.lefts.length === 1 ? "stays" : "stay"} in view, because this table is narrow.` : "This table is too narrow for the pinned columns to stay in view."}
          </p>
        )}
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
          <span className="row acts">
            {cell !== undefined && typeof spot === "object" && (
              <>
                <button className="link" onClick={() => same(spot, cell)}>
                  Show only records with this value
                </button>
                <button className="link" onClick={() => copy(cell)}>
                  Copy
                </button>
              </>
            )}
            {typeof spot === "object" && (
              <button className="link" onClick={() => pin(spot.name)}>
                {pins.includes(spot.name) ? "Unpin column" : "Pin column"}
              </button>
            )}
            {record && (
              <button className="link" onClick={() => hold(record)}>
                {isHeld(record) ? "Unpin record" : "Pin record"}
              </button>
            )}
            <span role="status">{told}</span>
          </span>
          <div className="setup">
            <button className="rows-size" aria-pressed={dense} onClick={() => table.setDense(!dense)}>
              Compact rows
            </button>
            <Choose
              columns={columns}
              chosen={chosen}
              fresh={fresh}
              types={types}
              pins={pins}
              onPin={pin}
              onFresh={() => shape((was) => ({ ...was, hidden: [], fresh: true }))}
              onShow={(shown) =>
                shape((was) => {
                  // Fields that only other steps have stay as they were.
                  const elsewhere = was.hidden.filter((n) => !columns.some((c) => c.name === n));
                  return { ...was, fresh: undefined, hidden: [...elsewhere, ...columns.map((c) => c.name).filter((n) => !shown.includes(n))] };
                })
              }
            />
            {views}
          </div>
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

/** Which fields have a column, and which of those stay at the left. The first
 * one always has a column, since it tells the records apart. */
function Choose({ columns, chosen, fresh, types, pins, onShow, onFresh, onPin }: { columns: Column[]; chosen: Column[]; fresh: Set<string>; types: Map<string, string | undefined>; pins: string[]; onShow: (shown: string[]) => void; onFresh: () => void; onPin: (name: string) => void }) {
  const shown = chosen.map((c) => c.name);
  return (
    <Pop label="Fields to show" button={shown.length < columns.length ? `${count(shown.length)} of ${count(columns.length)} fields` : "Choose fields"}>
      {() => (
        <>
          <div className="row">
            <button className="link" disabled={shown.length === columns.length} onClick={() => onShow(columns.map((c) => c.name))}>
              Show all
            </button>
            {columns.slice(1).some((c) => fresh.has(c.name)) && (
              <button className="link" onClick={onFresh}>
                Only what this step sets
              </button>
            )}
          </div>
          {columns.map((c, i) => {
            const on = shown.includes(c.name);
            return (
              <div key={c.name} className="field-choice">
                <label>
                  <input type="checkbox" checked={on} disabled={!i} onChange={() => onShow(on ? shown.filter((n) => n !== c.name) : [...shown, c.name])} />
                  <span className="code">{c.name}</span> <small>{types.get(c.name)}</small>
                </label>
                <button className="pinner" aria-label={`Pin ${c.name}`} title={`Pin ${c.name}`} aria-pressed={pins.includes(c.name)} disabled={!on} onClick={() => onPin(c.name)}>
                  <Pinned />
                </button>
              </div>
            );
          })}
        </>
      )}
    </Pop>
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
