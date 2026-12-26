// Keeps a test run and an engine check in step with the draft.
import { useEffect, useMemo, useRef, useState } from "react";
import { Failed } from "./api";
import type { Clause, Compiled, Effect, Refused, Trial } from "./api";
import { explain } from "./host";
import type { Data, Host, Opened } from "./host";
import type { Schemas } from "./schemas";

export type Run =
  | { state: "running"; text: string }
  | { state: "done"; text: string; inputs: Inputs; schemas: Schemas; on: string; result: Trial; took: number }
  | { state: "refused"; text: string; why: Refused["refused"]; trial?: string }
  | { state: "failed"; text: string; why: string }
  /** This pipeline cannot be tested here. */
  | { state: "off"; text: string };

export type Inputs = { [stage: string]: { name: string; data: Data } };

/** Beyond this, a run waits to be asked for instead of following each edit. */
const SLOW = 6000;

/** The channel and the state of its files. */
const runsAs = (opened: Opened) => (opened.channel === undefined ? "" : JSON.stringify([opened.channel, opened.inputs_revision, opened.channel_text]));

function useRun(host: Host, opened: Opened, text: string, inputs: Inputs, schemas: Schemas | undefined, wanted: boolean, again: number) {
  const [run, setRun] = useState<Run>({ state: "running", text });
  const [last, setLast] = useState<Extract<Run, { state: "done" }>>();
  const id = opened.document.id;
  const on = runsAs(opened);
  const off = !opened.tests;
  useEffect(() => {
    if (off) setRun({ state: "off", text });
    if (off || !wanted || !schemas) return;
    const stop = new AbortController();
    const wait = setTimeout(async () => {
      setRun({ state: "running", text });
      const began = performance.now();
      try {
        const data = Object.fromEntries(Object.entries(inputs).map(([k, v]) => [k, v.data]));
        const result = await host.start(opened, text, data, schemas, stop.signal);
        if (stop.signal.aborted) return;
        if ("refused" in result) return setRun({ state: "refused", text, why: result.refused, trial: result.trial });
        const done = { state: "done", text, inputs, schemas, on, result, took: performance.now() - began } as const;
        setRun(done);
        setLast(done);
      } catch (error) {
        if (!stop.signal.aborted) setRun({ state: "failed", text, why: explain(error) });
      }
    }, 350);
    return () => {
      clearTimeout(wait);
      stop.abort();
    };
  }, [host, id, on, text, inputs, schemas, wanted, again, off]);
  return { run, last };
}

export function useRuns(host: Host, opened: Opened, draft: string, inputs: Inputs, schemas: Schemas | undefined, earlier?: string) {
  const saved = opened.document.text;
  const on = runsAs(opened);
  const [again, setAgain] = useState(0);
  const [asked, setAsked] = useState<string>();
  const base = useRun(host, opened, saved, inputs, schemas, true, again);
  const slow = (base.last?.took ?? 0) > SLOW;
  const dirty = draft !== saved;
  const waiting = dirty && slow && asked !== draft;
  const mine = useRun(host, opened, draft, inputs, schemas, dirty && !waiting, again);
  // An earlier version is tested too, on the same data, to compare results.
  const old = useRun(host, opened, earlier ?? saved, inputs, schemas, earlier !== undefined, again);
  const { run, last } = dirty ? mine : base;
  // The previous result stays on screen until the next one replaces it.
  const shown = last ?? base.last;
  const start = () => {
    setAsked(draft);
    setAgain((n) => n + 1);
  };

  const [effects, setEffects] = useState<{ key: string; list?: Effect[] }>();
  const redone = useRef<string>(undefined);
  const first = earlier === undefined ? base : old;
  // Only runs on the files chosen now can be compared. One of the two may have
  // failed on them and still hold its result from the files before.
  const before = first.last?.text === (earlier ?? saved) && first.last.inputs === inputs && first.last.schemas === schemas && first.last.on === on ? first.last.result.trial : undefined;
  const after = (dirty || earlier !== undefined) && last?.text === draft && last.inputs === inputs && last.schemas === schemas && last.on === on ? last.result.trial : undefined;
  const key = before && after && `${before} ${after}`;
  useEffect(() => {
    if (!key || !before || !after) return;
    const stop = new AbortController();
    host
      .ask<Effect[]>(opened.document.id, after, { since: before }, [], stop.signal)
      .then((list) => setEffects({ key, list }))
      .catch((error) => {
        if (stop.signal.aborted) return;
        // The server may have let one of the two go. Test both again, once.
        if (error instanceof Failed && error.status === 404 && redone.current !== draft) {
          redone.current = draft;
          start();
        } else setEffects({ key });
      });
    return () => stop.abort();
  }, [host, opened.document.id, key, before, after]);

  return {
    run,
    shown,
    /** The saved version on the same data, for the same channel. */
    base: base.last?.text === saved && base.last.inputs === inputs && base.last.schemas === schemas && base.last.on === on ? base.last.result : undefined,
    waiting,
    /** Too slow to follow each edit. */
    slow,
    start,
    stale: shown?.text !== draft || shown.inputs !== inputs || shown.schemas !== schemas || shown.on !== on,
    effects: key && effects?.key === key ? effects.list : undefined,
    /** The compared version could not be tested, so effects will not come. */
    untested:
      waiting ||
      (!!key && effects?.key === key && !effects.list) ||
      [first.run.state, run.state].some((s) => s === "refused" || s === "failed" || s === "off"),
  };
}

export function useCompiled(host: Host, opened: Opened, text: string, schemas?: Schemas, onStale?: () => void) {
  const [compiled, setCompiled] = useState<{ text: string; channel?: string; result: Compiled }>();
  useEffect(() => {
    if (!schemas) return;
    const stop = new AbortController();
    let wait = 0;
    const check = () =>
      void host
        .compile(opened, text, schemas, stop.signal)
        .then((result) => setCompiled({ text, channel: opened.channel, result }))
        .catch((error) => {
          // Other people's checks can use every slot. Wait for one.
          if (stop.signal.aborted || !(error instanceof Failed)) return;
          if (error.status === 503) wait = window.setTimeout(check, 1000);
          // The files of the channel changed since it was chosen.
          if (error.status === 409) onStale?.();
        });
    wait = window.setTimeout(check, 250);
    return () => {
      clearTimeout(wait);
      stop.abort();
    };
  }, [host, opened, text, schemas, onStale]);
  return compiled;
}

/** One question about the shown run. A run the server has let go is redone. */
export function useAnswer<T>(
  host: Host,
  opened: Opened,
  trial: string | undefined,
  ask: unknown,
  only: Clause[],
  gone: () => void,
) {
  const key = trial && ask ? JSON.stringify([trial, ask, only]) : undefined;
  const [answer, setAnswer] = useState<{ key: string; value?: T }>();
  const redo = useRef(gone);
  redo.current = gone;
  const question = useMemo(() => ({ ask, only }), [key]);
  useEffect(() => {
    if (!key || !trial) return;
    const stop = new AbortController();
    host
      .ask<T>(opened.document.id, trial, question.ask, question.only, stop.signal)
      .then((value) => setAnswer({ key, value }))
      .catch((error) => {
        if (stop.signal.aborted) return;
        if (error instanceof Failed && error.status === 404) redo.current();
        else setAnswer({ key });
      });
    return () => stop.abort();
  }, [host, opened.document.id, key, trial, question]);
  return { value: answer?.value, current: answer?.key === key };
}
