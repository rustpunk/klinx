// How the table of records is set up, and the setups that someone saved under a name.
import { useEffect, useRef, useState, useSyncExternalStore } from "react";
import type { From, Id } from "./api";
import type { Filter } from "./Details";

/** What someone did to the table. It goes by the names of fields, so it holds at every step. */
export type Layout = {
  /** Fields that stay at the left, in this order. Absent for the usual one. */
  pinned?: string[];
  hidden: string[];
  widths: { [field: string]: number };
  /** Instead of `hidden`: only what each step sets, and what is pinned. */
  fresh?: boolean;
  /** Absent for what this browser does without a view. */
  dense?: boolean;
  /** Many records at a time. */
  long?: boolean;
};
export type Order = { field: string; descending: boolean };
export type View = Layout & { name: string; order?: Order; filters?: Filter[] };

export const USUAL: Layout = { hidden: [], widths: {} };
/** Records that stay in view. Each takes room from the others. */
export const MOST_HELD = 5;
export const MOST_VIEWS = 30;

const DENSE = "klinx-compact-rows";
const keyOf = (id: Id) => `klinx-views ${JSON.stringify([id.workspace, id.path])}`;

/** Some browsers refuse to keep anything. */
function kept(key: string) {
  try {
    return localStorage.getItem(key);
  } catch {
    return null;
  }
}
function keep(key: string, value: string | null) {
  try {
    if (value === null) localStorage.removeItem(key);
    else localStorage.setItem(key, value);
    return true;
  } catch {
    return false;
  }
}

type Saved = { views: View[]; open?: string };

const names = (v: unknown) => Array.isArray(v) && v.every((n) => typeof n === "string");
const isView = (v: Partial<View> | null) =>
  typeof v?.name === "string" &&
  names(v.hidden) &&
  (v.pinned === undefined || names(v.pinned)) &&
  !!v.widths &&
  Object.values(v.widths).every(Number.isFinite) &&
  (v.order === undefined || typeof v.order?.field === "string") &&
  (v.filters === undefined || (Array.isArray(v.filters) && v.filters.every((f) => typeof f?.id === "string" && typeof f.label === "string" && typeof f.clause?.stage === "string")));

/** What another version of this page kept may not be readable any more. */
function recall(key: string): Saved {
  try {
    const { views, open } = JSON.parse(kept(key) ?? "{}");
    return { views: Array.isArray(views) ? views.filter(isView) : [], open: typeof open === "string" ? open : undefined };
  } catch {
    return { views: [] };
  }
}

export const alike = (a: string, b: string) => a.trim().toLowerCase() === b.trim().toLowerCase();

const layoutOf = ({ pinned, hidden, widths, fresh, dense, long }: Layout): Layout => ({ pinned, hidden, widths, fresh, dense, long });
/** The same text for setups that look the same. */
const told = (l: Layout) => JSON.stringify([l.pinned ?? null, [...l.hidden].sort(), Object.entries(l.widths).sort(([a], [b]) => (a < b ? -1 : 1)), !!l.fresh, !!l.dense, !!l.long]);

/** A choice of one record goes by its place, which the next edit can change. */
export const lasting = (filters: Filter[]) => filters.filter((f) => "field" in f.clause || "outcome" in f.clause);

export type Table = ReturnType<typeof useTable>;

/** The table of one pipeline, as it stays from step to step. */
export function useTable(id: Id) {
  const key = keyOf(id);
  const [saved, setSaved] = useState(() => recall(key));
  const view = saved.views.find((v) => v.name === saved.open);
  const [layout, setLayout] = useState<Layout>(() => (view ? layoutOf(view) : USUAL));
  const [usual, setUsual] = useState(() => kept(DENSE) === "yes");
  const [lost, setLost] = useState(false);
  const seen = useRef(key);
  useEffect(() => {
    if (seen.current === key) return;
    // The pipeline got its file, and the views go with it.
    seen.current = key;
    if (saved.views.length) setLost(!keep(key, JSON.stringify(saved)));
  }, [key]);
  /** Another tab can have saved some too. */
  const write = (change: (was: Saved) => Saved) => {
    const now = change(lost ? saved : recall(key));
    setSaved(now);
    setLost(!keep(key, now.views.length ? JSON.stringify(now) : null));
  };
  const dense = layout.dense ?? usual;
  return {
    layout,
    change: setLayout,
    dense,
    setDense: (next: boolean) => {
      if (view) return setLayout((was) => ({ ...was, dense: next }));
      setUsual(next);
      keep(DENSE, next ? "yes" : null);
    },
    views: saved.views,
    /** The view that was opened last, which the table may have moved on from. */
    view,
    changed: !!view && told(layout) !== told(view),
    /** The browser did not keep the views. */
    lost,
    open: (next?: View) => {
      write((was) => ({ ...was, open: next?.name }));
      setLayout(next ? layoutOf(next) : USUAL);
    },
    /** One with the same name is replaced. */
    save: (name: string, more: Pick<View, "order" | "filters">) => {
      const next: View = { ...layoutOf({ ...layout, dense }), name, ...more };
      write(({ views }) => {
        const at = views.findIndex((v) => alike(v.name, name));
        return { views: at < 0 ? [...views, next] : views.map((v, i) => (i === at ? next : v)), open: name };
      });
      setLayout(layoutOf(next));
    },
    remove: (name: string) => write((was) => ({ views: was.views.filter((v) => v.name !== name), open: was.open === name ? undefined : was.open })),
    /** A view that was removed by mistake. */
    restore: (back: View) => write((was) => ({ ...was, views: [...was.views.filter((v) => !alike(v.name, back.name)), back] })),
  };
}

/** Records that stay at the top of the table, at every step. A source gives a
 * record the same number in every run over the same data, and nothing else does. */
export function useHeld(trial: string | undefined, data: unknown, sources: boolean) {
  const [held, setHeld] = useState<From[]>([]);
  const last = useRef({ trial, data });
  let now = held;
  if (last.current.trial !== trial || last.current.data !== data) {
    now = !sources || last.current.data !== data ? [] : held.filter((f) => f.kind === "source");
    last.current = { trial, data };
  }
  useEffect(() => {
    if (now !== held) setHeld(now);
  });
  return [now, setHeld] as const;
}

export const sameRecord = (a: From, b: From) => a.of === b.of && a.number === b.number;

const narrow = () => matchMedia("(max-width: 620px)");
const watch = (told: () => void) => {
  const screen = narrow();
  screen.addEventListener("change", told);
  return () => screen.removeEventListener("change", told);
};
/** On a narrow screen no field stays at the left unless someone asks for it. */
export const useSmall = () => useSyncExternalStore(watch, () => narrow().matches);
