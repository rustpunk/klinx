// What happens in the shared steps of one call, shown as the steps of a
// pipeline of their own. They are read and followed here, not changed, because
// their file can belong to other pipelines too.
import { Suspense, lazy, useEffect, useMemo, useRef, useState } from "react";
import type { Followed, Totals, Trial } from "./api";
import { Choice } from "./Choice";
import { Records } from "./Details";
import type { Filter } from "./Details";
import { Graph } from "./Graph";
import type { Host, Opened } from "./host";
import { readShared } from "./pipeline";
import type { Pipeline, Shared, Stage } from "./pipeline";
import { sharedFile } from "./schemas";
import type { Schemas } from "./schemas";
import { Steps } from "./Steps";
import type { Mark } from "./Steps";
import { useAnswer } from "./useRuns";
import { useHeld } from "./views";
import type { Table } from "./views";
import { answered, count, does, doubt, endedAt, ending, hasProblem, outcome, repeated, sure } from "./words";
import { at } from "./yaml";

/** Fetched when it is first opened, because it is large and not everyone needs it. */
export const Holo = lazy(() => import("./Holo"));

/** The step that a call is, and the steps that it runs. */
export type Call = { stage: Stage; file: string; text: string; steps: Shared };

/** Find a call by its name and those of the calls around it, outermost first. */
export function find(pipeline: Pipeline | undefined, files: Schemas | undefined, calls: string[]): Call | undefined {
  let found: Call | undefined;
  for (const name of calls) {
    const stage = (found?.steps ?? pipeline)?.stages.find((s) => s.name === name);
    const file = sharedFile(stage, found?.file);
    const text = file && files?.[file];
    const steps = text ? readShared(text, at(stage!.node, "inputs")) : undefined;
    if (!steps) return;
    found = { stage: stage!, file: file!, text: text!, steps };
  }
  return found;
}

/** What a failed run left out at each step. */
export const endings = (stages: { name: string }[], counted: Map<string, Totals["stages"][number]>): Map<string, Mark> =>
  new Map(stages.flatMap(({ name }) => {
    const c = counted.get(name);
    const ended = c && ending(c);
    return ended ? [[name, { ended }]] : [];
  }));

export function Inside({
  host,
  opened,
  name,
  calls,
  call,
  trial,
  view,
  stale,
  waiting,
  channel,
  step,
  onGo,
  onErrors,
  onGraph,
  table,
  gone,
}: {
  host: Host;
  opened: Opened;
  /** The pipeline that the calls are in. */
  name: string;
  calls: string[];
  call: Call;
  /** The run that the numbers are from, if it had this call. */
  trial?: Trial;
  view: "steps" | "graph" | "holo";
  stale: boolean;
  /** Why there are no numbers yet, or will be none. */
  waiting: string;
  channel?: string;
  /** The step to show first. */
  step?: string;
  onGo: (calls: string[]) => void;
  onErrors: () => void;
  onGraph: () => void;
  table: Table;
  gone: () => void;
}) {
  const key = JSON.stringify(calls);
  const asks = useMemo(() => host.within(calls), [host, key]);
  const [selected, setSelected] = useState(step ?? "");
  const [filters, setFilters] = useState<Filter[]>([]);
  // The rows of another run can have other numbers.
  const id = trial?.trial;
  const seen = useRef(id);
  const active = seen.current === id ? filters : [];
  const [held, setHeld] = useHeld(id, undefined, false);
  useEffect(() => {
    if (seen.current !== id) setFilters([]);
    seen.current = id;
  }, [id]);
  const only = useMemo(() => active.map((f) => f.clause), [active]);
  const all = useAnswer<Totals>(asks, opened, id, "stages", [], gone);
  const some = useAnswer<Totals>(asks, opened, active.length ? id : undefined, "stages", only, gone);
  const total = all.current ? all.value : undefined;
  const fitting = active.length && some.current ? some.value : undefined;
  const result = fitting ?? total;
  const filtered = !!fitting;
  const failure = total?.failure;
  const { steps } = call;
  const counted = useMemo(() => new Map(result?.stages.map((s) => [s.name, s]) ?? []), [result]);
  const reached = useMemo(() => (failure ? new Map([...counted].filter(([, c]) => answered(c))) : counted), [counted, failure]);
  const marks = useMemo(() => (failure ? endings(steps.stages, counted) : new Map<string, Mark>()), [steps, counted, failure]);
  const copies = useMemo(() => repeated(result?.stages ?? [], !!failure), [result, failure]);
  const certain = useMemo(() => sure(result?.stages ?? [], !!failure, copies, active.length > 1), [result, failure, copies, active.length]);
  const journeys = result?.journeys ?? undefined;
  const follows = active.some((f) => "record" in f.clause);
  const followed = useAnswer<Followed[]>(asks, opened, follows ? id : undefined, "follow", only, gone);
  const trail = useMemo(() => (follows && followed.current && followed.value ? new Map(followed.value.map((f) => [f.stage, f])) : undefined), [follows, followed.current, followed.value]);

  const stage = steps.stages.find((s) => s.name === selected) ?? steps.stages.find((s) => counted.get(s.name)?.state === "failed") ?? steps.stages.find((s) => hasProblem(counted.get(s.name))) ?? steps.stages[0];
  const here = counted.get(stage.name);
  const picked = active.length === 1 && "outcome" in active[0].clause ? active[0].clause : undefined;
  const toggle = (f: Filter) => {
    if (active.length >= 16 && !active.some((a) => a.id === f.id)) return;
    setFilters(active.some((a) => a.id === f.id) ? active.filter((a) => a.id !== f.id) : [...active, f]);
    setSelected(f.clause.stage);
  };
  const pick = (s: Stage, key: string) => {
    const o = counted.get(s.name)!.outcomes.find((x) => x.key === key)!;
    const id = `${s.name} ${key}`;
    setSelected(s.name);
    setFilters(active.length === 1 && active[0].id === id ? [] : [{ id, label: `${s.name}: ${outcome(o, s.kind)}`, clause: { stage: s.name, outcome: key } }]);
  };

  // The steps change under the same heading, so the keyboard starts from it.
  const heading = useRef<HTMLHeadingElement>(null);
  useEffect(() => heading.current?.focus(), [key]);

  const ends = steps.gives.map(([, from]) => from);
  const doubtful = total && steps.gives.length > 1;
  const came = steps.stages.filter((s) => s.given !== undefined).map((s) => counted.get(s.name));
  const went = counted.get(ends[0]?.split(".")[0]);
  const sum = came.reduce((n, c) => n + (c?.out ?? 0), 0);
  const says = total && !failure && !filtered && went?.seen && came.every((c) => c?.seen) && !ends[0].includes(".") ? `${count(sum)} came in and ${count(went.out)} went back.` : "";
  const around = calls.at(-2) ?? "the pipeline";
  const inner = stage.kind === "composition" ? [...calls, stage.name] : undefined;

  const shared = {
    pipeline: steps,
    filtered,
    stale: stale && !!trial,
    copies,
    selected: stage.name,
    picked,
    marks,
    onSelect: (s: Stage) => setSelected(s.name),
    onOutcome: pick,
  };
  const details = (
    <section className="details" aria-label="Details">
      {(view !== "steps" || inner) && <div className="row">
        {view !== "steps" && <span className="hint">{does(stage, steps)}.</span>}
        {inner && <LookInside name={stage.name} onOpen={() => onGo(inner)} />}
      </div>}
      {here && trial && total && !(failure && !answered(here)) ? (
        <Records
          key={stage.name}
          host={asks}
          opened={opened}
          trial={{ ...total, trial: trial.trial, inputs: [] }}
          stage={stage}
          fields={here.fields}
          counted={here}
          certain={certain}
          stale={stale}
          filters={active}
          onFilter={toggle}
          gone={gone}
          channel={channel}
          onErrors={onErrors}
          table={table}
          held={held}
          onHold={setHeld}
        />
      ) : (
        <>
          <h2>{failure && here ? endedAt(stage.name, here) : stage.name}</h2>
          {!(failure && here) && <p className="hint">{trial ? (all.current ? "The records of these steps could not be loaded." : "Loading the records") : waiting}</p>}
        </>
      )}
      {stage.given === undefined && (
        <details className="its-yaml">
          <summary>How it is written</summary>
          <pre tabIndex={0} aria-label={`YAML of ${stage.name}`}>{call.text.slice(stage.from, stage.to).trimEnd()}</pre>
        </details>
      )}
    </section>
  );

  return (
    <>
      <div className="inside">
        <nav aria-label="Where you are">
          <ol>
            {[name, ...calls].map((c, i) => (
              <li key={i}>
                {i < calls.length ? (
                  <button className="link" onClick={() => onGo(calls.slice(0, i))}>
                    {c}
                  </button>
                ) : (
                  <h2 ref={heading} tabIndex={-1} aria-current="page">
                    {c}
                  </h2>
                )}
              </li>
            ))}
          </ol>
        </nav>
        <p>
          <strong>{says}</strong> These steps are in <span className="code">{call.file}</span>, which other pipelines can run too. {ends.length > 0 && !doubtful && `The records of ${ends[0]} go back to ${around}.`} {doubtful && doubt({ seen: true, varies: null, by_time: false, mixed: true })}
        </p>
        <button onClick={() => onGo(calls.slice(0, -1))}>Back to {around}</button>
      </div>
      {trial && result && (
        <div className="choosing">
          <Choice filters={active} stages={fitting?.stages} copies={copies} failed={!!failure} hint={[...counted.values()].some((c) => c.outcomes.some((o) => o.total))} onRemove={toggle} onClear={() => setFilters([])} />
        </div>
      )}
      {view === "steps" ? (
        <main aria-label="Steps">
          <Steps {...shared} counted={counted} journeys={journeys} testing={!!trial && !all.current} failed={!!failure} certain={certain} single={follows} trail={trail}>
            {details}
          </Steps>
        </main>
      ) : view === "graph" ? (
        <div className="split across">
          <main aria-label="Steps">
            <Graph {...shared} counted={reached} failure={failure} certain={certain} fieldsOf={(s) => counted.get(s)?.fields ?? []} />
          </main>
          {details}
        </div>
      ) : (
        <div className="split deep">
          <main aria-label="Steps">
            <Suspense fallback={<p className="empty">Drawing the steps</p>}>
              <Holo key={key} {...shared} counted={reached} journeys={journeys} failure={failure} onGraph={onGraph} />
            </Suspense>
          </main>
          {details}
        </div>
      )}
    </>
  );
}

/** The way into the steps of a call. */
export function LookInside({ name, onOpen }: { name: string; onOpen: () => void }) {
  return (
    <button onClick={onOpen}>
      Look inside <span className="code">{name}</span>
    </button>
  );
}
