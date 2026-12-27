// How the table of records is set up, and the setups that someone saved under a name.
import { useEffect, useRef, useState, useSyncExternalStore } from "react";
import { Failed, post } from "./api";
import type { From } from "./api";
import type { Filter } from "./Details";
import { explain } from "./host";
import type { Opened } from "./host";
import type { Way } from "./nested";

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
/** The id of a workspace is new each time it is opened. Its place stays the same. */
const keyOf = ({ document: { id }, place }: Opened) => `klinx-views ${JSON.stringify([place ?? id.workspace, id.path])}`;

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

/** Why the server did not do what was asked of the views. */
function why(e: unknown) {
  if (e instanceof Failed && e.status === 403) return "Another pipeline was opened on another tab. Open this one again first.";
  if (e instanceof Failed && e.status === 503) return "The server could not reach your saved views. Try again in a moment.";
  return explain(e);
}

/** The saved views of a pipeline: on the server for someone who signed in, if
 * it keeps them, and otherwise in this browser. Which one was open last is up
 * to each browser, so a phone and a computer can differ. */
function useViews(opened: Opened) {
  const key = keyOf(opened);
  const remote = opened.views !== undefined;
  const [saved, setSaved] = useState<Saved>(() => {
    const here = recall(key);
    return remote ? { views: (opened.views ?? []).filter(isView), open: here.open } : here;
  });
  const [lost, setLost] = useState(false);
  const turn = useRef(0);
  /** What a browser that keeps nothing has until the page is left. */
  const only = useRef<Saved>(undefined);
  /** Another tab can have saved some too. */
  const write = (change: (was: Saved) => Saved) => {
    const now = change(only.current ?? recall(key));
    only.current = keep(key, now.views.length ? JSON.stringify(now) : null) ? undefined : now;
    setSaved(now);
    setLost(!!only.current);
  };
  const show = (open?: string) => {
    if (!remote) return write((was) => ({ ...was, open }));
    setSaved((was) => ({ ...was, open }));
    keep(key, open === undefined ? null : JSON.stringify({ open }));
  };
  const ask = async (path: string, more: object = {}) => {
    const mine = ++turn.current;
    try {
      const { views } = await post<{ views: View[] }>(path, { document: opened.document.id, ...more });
      if (mine === turn.current) setSaved((was) => ({ ...was, views: views.filter(isView) }));
    } catch (e) {
      throw new Error(why(e));
    }
  };
  return {
    ...saved,
    remote,
    /** The browser did not keep the views. */
    lost,
    show,
    /** One with the same name is replaced. */
    put: async (view: View) => {
      if (remote) return ask("views/save", { view });
      write((was) => {
        const at = was.views.findIndex((v) => alike(v.name, view.name));
        return { ...was, views: at < 0 ? [...was.views, view] : was.views.map((v, i) => (i === at ? view : v)) };
      });
    },
    remove: async (name: string) => {
      if (remote) return ask("views/remove", { name });
      write((was) => ({ ...was, views: was.views.filter((v) => v.name !== name) }));
    },
    /** What was saved elsewhere since. */
    refresh: async () => {
      if (remote) await ask("views");
    },
  };
}

/** The table of one pipeline, as it stays from step to step. A `fresh` one has
 * no file yet that views could belong to. */
export function useTable(opened: Opened, fresh = false) {
  const saved = useViews(opened);
  const view = fresh ? undefined : saved.views.find((v) => v.name === saved.open);
  const [layout, setLayout] = useState<Layout>(() => (view ? layoutOf(view) : USUAL));
  const [usual, setUsual] = useState(() => kept(DENSE) === "yes");
  const [each, setEach] = useState<Way>();
  const dense = layout.dense ?? usual;
  return {
    /** The list whose things have a row each, instead of the records. It is not part of a view. */
    each,
    setEach,
    layout,
    change: setLayout,
    dense,
    setDense: (next: boolean) => {
      if (view) return setLayout((was) => ({ ...was, dense: next }));
      setUsual(next);
      keep(DENSE, next ? "yes" : null);
    },
    /** Absent for a pipeline that is in no file. */
    views: fresh ? undefined : saved.views,
    remote: saved.remote,
    lost: saved.lost,
    refresh: saved.refresh,
    /** The view that was opened last, which the table may have moved on from. */
    view,
    changed: !!view && told(layout) !== told(view),
    open: (next?: View) => {
      saved.show(next?.name);
      setLayout(next ? layoutOf(next) : USUAL);
    },
    save: async (name: string, more: Pick<View, "order" | "filters">) => {
      const next: View = { ...layoutOf({ ...layout, dense }), name, ...more };
      await saved.put(next);
      saved.show(name);
      setLayout(layoutOf(next));
    },
    remove: async (name: string) => {
      await saved.remove(name);
      if (saved.open === name) saved.show();
    },
    /** A view that was removed by mistake. */
    restore: saved.put,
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
