// The saved setups of the table: open one, save this one, or remove one.
import { useEffect, useState } from "react";
import type { Filter } from "./Details";
import { Pop } from "./parts";
import { MOST_VIEWS, alike, lasting } from "./views";
import type { Order, Table, View } from "./views";
import { count, list } from "./words";

const some = (n: number, one: string, many: string) => n > 0 && `${count(n)} ${n === 1 ? one : many}`;

function holds(v: View) {
  const parts = [
    v.pinned && some(v.pinned.length, "pinned column", "pinned columns"),
    v.fresh ? "only what each step sets" : some(v.hidden.length, "hidden field", "hidden fields"),
    some(Object.keys(v.widths).length, "chosen width", "chosen widths"),
    v.order && `sorted by ${v.order.field}`,
    v.dense && "compact rows",
    v.long && "50 at a time",
    v.filters?.length && `only where ${list(v.filters.map((f) => f.label))}`,
  ].filter(Boolean);
  return parts.length ? parts.join(", ") : "every field";
}

/** Asks what other browsers of this person saved, once it is shown. */
function Refresh({ act }: { act: () => void }) {
  useEffect(act, []);
  return null;
}

export function Views({ table, views, order, changed, filters, onOpen }: { table: Table; views: View[]; order?: Order; changed: boolean; /** Absent where the choice of records cannot be saved. */ filters?: Filter[]; onOpen: (view?: View) => void }) {
  const { view } = table;
  const [name, setName] = useState<string>();
  const [along, setAlong] = useState(true);
  const [gone, setGone] = useState<View>();
  const [busy, setBusy] = useState(false);
  const [problem, setProblem] = useState("");
  const act = async (what: Promise<unknown>, done?: () => void) => {
    setBusy(true);
    setProblem("");
    try {
      await what;
      done?.();
    } catch (e) {
      setProblem((e as Error).message);
    } finally {
      setBusy(false);
    }
  };
  const written = name ?? view?.name ?? "";
  const same = views.find((v) => alike(v.name, written));
  const conditions = lasting(filters ?? []);
  const full = !same && views.length >= MOST_VIEWS;
  return (
    <Pop
      label="Saved views"
      className="views-pop"
      button={
        <>
          {view ? "View: " : "Views"}
          {view && <span className="name">{view.name}</span>}
          {changed && " (changed)"}
        </>
      }
    >
      {(close) => (
        <>
          <Refresh act={() => void table.refresh().then(() => setProblem(""), (e: Error) => setProblem(e.message))} />
          <ul>
            {[undefined, ...views].map((v) => (
              <li key={v?.name ?? "\0"}>
                <button
                  className="open"
                  aria-pressed={v === view}
                  onClick={() => {
                    setName(undefined);
                    onOpen(v);
                    close();
                  }}
                >
                  <span>{v?.name ?? "Usual table"}</span>
                  <small>{v ? holds(v) : "every field, as the step has them"}</small>
                </button>
                {v && (
                  <button
                    className="link"
                    disabled={busy}
                    aria-label={`Remove ${v.name}`}
                    onClick={(e) => {
                      // The button goes with the view.
                      e.currentTarget.closest("ul")?.querySelector("button")?.focus();
                      setGone(undefined);
                      void act(table.remove(v.name), () => setGone(v));
                    }}
                  >
                    Remove
                  </button>
                )}
              </li>
            ))}
          </ul>
          <p role="status" className="row gone">
            {gone && (
              <>
                {gone.name} is removed.
                <button
                  className="link"
                  disabled={busy}
                  onClick={(e) => {
                    e.currentTarget.closest(".pop")?.querySelector("button")?.focus();
                    void act(table.restore(gone), () => setGone(undefined));
                  }}
                >
                  Undo
                </button>
              </>
            )}
          </p>
          <form
            onSubmit={(e) => {
              e.preventDefault();
              if (!written.trim() || full || busy) return;
              void act(table.save(written.trim(), { order, filters: along && conditions.length ? conditions : undefined }), () => {
                setName(undefined);
                setGone(undefined);
                close();
              });
            }}
          >
            <label>
              Save the table as it is now
              <input value={written} maxLength={60} placeholder="Name of the view" autoComplete="off" onChange={(e) => setName(e.target.value)} />
            </label>
            {conditions.length > 0 && (
              <label className="check">
                <input type="checkbox" checked={along} onChange={(e) => setAlong(e.target.checked)} />
                <span>Only where {list(conditions.map((f) => f.label))}</span>
              </label>
            )}
            <button className="primary" disabled={!written.trim() || full || busy}>
              {busy ? "Saving…" : same ? `Replace ${same.name}` : "Save view"}
            </button>
            {problem && <span role="alert" className="problem-text">{problem}</span>}
            <small>
              {full
                ? `Remove a view first. A pipeline can have ${MOST_VIEWS}.`
                : table.lost
                  ? "This browser keeps nothing, so views last until you leave this page."
                  : `Works at every step of this pipeline. ${table.remote ? "Kept with your account, so you have it on your other devices too. No other user sees it." : "Kept in this browser only."} Pinned records are not part of it.`}
            </small>
          </form>
        </>
      )}
    </Pop>
  );
}
