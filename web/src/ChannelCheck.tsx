// Find out whether a pipeline still runs for all of its channels. The server
// compiles it for a few at a time, so thousands are checked while the user goes
// on working, and closing the page ends it.
import { useCallback, useEffect, useRef, useState } from "react";
import { Failed } from "./api";
import type { ChannelFinding } from "./api";
import { explain } from "./host";
import type { ChannelQuery, Host, Opened } from "./host";
import type { Schemas } from "./schemas";
import { count } from "./words";

type State = {
  /** The draft that is checked. */
  text: string;
  schemas: Schemas;
  /** Only some of the channels were asked for. */
  some: boolean;
  total?: number;
  checked: number;
  failed: number;
  unsure: number;
  findings: ChannelFinding[];
  state: "running" | "stopped" | "done" | { problem: string };
  after?: string;
};

const sleep = (ms: number) => new Promise((done) => setTimeout(done, ms));

/** Add what one reply found to what is known. */
export function merge(all: ChannelFinding[], next: ChannelFinding[]): ChannelFinding[] {
  const found = new Map(all.map((f) => [`${f.kind} ${f.key}`, f]));
  for (const f of next) {
    const at = `${f.kind} ${f.key}`;
    const was = found.get(at);
    found.set(at, was ? { ...was, channels: [...was.channels, ...f.channels] } : f);
  }
  return [...found.values()];
}

export function useChannelCheck(host: Host, opened: Opened) {
  const [check, setCheck] = useState<State>();
  const running = useRef<AbortController>(undefined);
  const stop = useCallback(() => {
    running.current?.abort();
    setCheck((c) => c && { ...c, state: c.state === "running" ? "stopped" : c.state });
  }, []);
  // Leaving the pipeline ends its check.
  useEffect(() => () => running.current?.abort(), []);
  const go = async (from: State, query: ChannelQuery) => {
    running.current?.abort();
    const mine = (running.current = new AbortController());
    let now: State = { ...from, state: "running" };
    let busy = 0;
    setCheck(now);
    while (now.state === "running") {
      try {
        const reply = await host.checkChannels(opened, now.text, now.schemas, { ...query, after: now.after }, mine.signal);
        busy = 0;
        now = {
          ...now,
          total: reply.total,
          checked: now.checked + reply.checked,
          failed: now.failed + reply.failed,
          unsure: now.unsure + reply.unsure,
          findings: merge(now.findings, reply.findings),
          after: reply.after ?? now.after,
          state: reply.more ? "running" : "done",
        };
      } catch (e) {
        if (mine.signal.aborted) return;
        // Other work of the server comes first.
        if (e instanceof Failed && e.status === 503 && ++busy < 60) {
          await sleep(500);
        } else {
          now = { ...now, state: { problem: explain(e) } };
        }
      }
      if (mine.signal.aborted) return;
      setCheck(now);
    }
  };
  const asked = useRef<ChannelQuery>({ words: "" });
  const start = (text: string, schemas: Schemas, query: ChannelQuery = { words: "" }) => {
    asked.current = query;
    const some = !!query.words.trim() || !!query.place;
    void go({ text, schemas, some, checked: 0, failed: 0, unsure: 0, findings: [], state: "running" }, query);
  };
  return {
    check,
    start,
    stop,
    goOn: () => check && void go(check, asked.current),
    again: (text: string, schemas: Schemas) => start(text, schemas, asked.current),
    close: () => {
      running.current?.abort();
      setCheck(undefined);
    },
  };
}

const channels = (n: number) => `${count(n)} ${n === 1 ? "channel" : "channels"}`;
const KINDS = [
  ["fails", "The pipeline would not start"],
  ["unsure", "Could not be checked here"],
  ["unused", "Sets a variable that this pipeline does not have, which Clinker passes over"],
] as const;
const FEW = 5;
const MANY = 200;

function Finding({ finding, onChoose }: { finding: ChannelFinding; onChoose: (id: string) => void }) {
  const [all, setAll] = useState(false);
  const { message, channels: ids } = finding;
  const shown = ids.slice(0, all ? MANY : FEW);
  return (
    <li>
      <p className="wrap">
        <strong>{channels(ids.length)}</strong>
        {": "}
        {finding.kind === "unused" ? <span className="code">{message}</span> : message}
        {ids.length > 1 && finding.key !== message && <span className="hint"> (as it is said for {ids[0]})</span>}
      </p>
      <div className="row">
        {shown.map((id) => (
          <button key={id} className="link code" onClick={() => onChoose(id)}>
            {id}
          </button>
        ))}
        {ids.length > shown.length && (all ? <span className="hint">and {count(ids.length - shown.length)} more</span> : <button onClick={() => setAll(true)}>Show more of them</button>)}
      </div>
    </li>
  );
}

/** How far a check is, and what it found. */
export function ChannelCheck({ check: { check, stop, goOn, again, close }, text, schemas, onChoose }: { check: ReturnType<typeof useChannelCheck>; text: string; schemas: Schemas; onChoose: (id: string) => void }) {
  if (!check) return null;
  const { total, checked, failed, unsure, findings, state, some } = check;
  const old = check.text !== text || JSON.stringify(check.schemas) !== JSON.stringify(schemas);
  const fits = checked - failed - unsure;
  const result = [failed && `It would not start for ${count(failed)}`, unsure && `${count(unsure)} could not be checked`].filter(Boolean).join(". ");
  return (
    <section className="for-channel" aria-label="Check of channels">
      <div className="row">
        <span className="grow">
          <span role="status">
            {state === "running"
              ? `Checking whether the pipeline can start for ${total === undefined ? "its channels" : channels(total)}. You can go on working.`
              : state === "done" && !total
                ? "There is no channel to check."
                : `${state === "done" ? "Checked" : "Stopped after"} ${state === "done" ? channels(checked) : `${count(checked)} of ${channels(total ?? checked)}`}. ${result || (fits ? `It can start for ${state === "done" ? "all of them" : "all that were checked"}` : "Nothing is known yet")}.`}
          </span>
          {some && <span className="hint"> Only the channels you searched for.</span>}
          {old && <span className="hint"> You have changed the pipeline since. This is about how it was before.</span>}
        </span>
        {state === "running" ? (
          <>
            <progress aria-label="Channels checked" max={total ?? 1} value={total === undefined ? undefined : checked} />
            <span className="hint">{count(checked)} done</span>
            <button onClick={stop}>Stop</button>
          </>
        ) : (
          <>
            {state !== "done" && !old && <button onClick={goOn}>Go on</button>}
            <button onClick={() => again(text, schemas)}>Check again</button>
            <button onClick={close}>Close</button>
          </>
        )}
      </div>
      {typeof state === "object" && (
        <p role="alert" className="problem-text">
          The check could not go on. {state.problem}
        </p>
      )}
      {KINDS.map(([kind, title]) => {
        const these = findings.filter((f) => f.kind === kind).sort((a, b) => b.channels.length - a.channels.length);
        return (
          these.length > 0 && (
            <details key={kind} open={kind === "fails"}>
              <summary>{title}</summary>
              <ul className="findings">
                {these.slice(0, 50).map((f) => (
                  <Finding key={f.key} finding={f} onChoose={onChoose} />
                ))}
                {these.length > 50 && <li className="hint">And {count(these.length - 50)} other messages. Correct these first, then check again.</li>}
              </ul>
            </details>
          )
        );
      })}
      {state === "done" && fits > 0 && <p className="hint">This compiles the pipeline with the saved settings of each channel. It reads no records, so it cannot tell whether data will be rejected.</p>}
    </section>
  );
}
