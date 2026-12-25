import { useMemo, useState } from "react";
import type { Clause, Counted, Effect, Groups, Outcome, Record_, Row, Rows, Totals, Trial } from "./api";
import { diff } from "./diff";
import type { Host, Opened } from "./host";
import { Pager, Pick } from "./parts";
import { expressions, uses } from "./lineage";
import type { Path, Pin, View } from "./lineage";
import { driver, rewritten, unread } from "./pipeline";
import type { Pipeline, Stage } from "./pipeline";
import { Passing, passes } from "./Steps";
import { useAnswer } from "./useRuns";
import { count, doubt, fails, isDigits, isProblem, isQuiet, list, outcome, share, kindOfCell, show, unit } from "./words";

export type Filter = { id: string; label: string; clause: Clause };

type Shared = {
  host: Host;
  opened: Opened;
  trial: Trial;
  stage: Stage;
  counted: Counted;
  filters: Filter[];
  onFilter: (filter: Filter) => void;
  gone: () => void;
};

const MOST_COLUMNS = 60;

function headline(counted: Counted, rows: Rows | undefined, filtered: boolean, failed: boolean, certain: boolean): [string, string] {
  const { name, kind } = counted;
  const total = rows?.total ?? 0;
  if (!rows) return [name, ""];
  if (!total && filtered && counted.followed === false)
    return [`Records cannot be followed to ${name} from these conditions`, ""];
  // A step that counts others was finished.
  if (!total && failed && !counted.outcomes.some((o) => o.total)) return [`The run failed before ${name} was finished`, ""];
  if (!total)
    return filtered
      ? [`None of these ${certain ? "reached" : "is counted at"} ${name}`, ""]
      : [`No records reach ${name}`, ""];
  const trouble = counted.outcomes.filter((o) => isProblem(o) && o.shown > 0);
  const bad = trouble.reduce((n, o) => n + o.shown, 0);
  const all = counted.outcomes.reduce((n, o) => n + o.total, 0);
  if (bad === total && trouble.length === 1)
    return [`${count(bad)} ${unit(kind, bad)} ${says(trouble[0], kind)}, ${share(bad, all)} of the ${count(all)} here`, ""];
  if (bad && !filtered)
    return [`${count(bad)} of ${count(all)} ${unit(kind, all)} ${trouble.length === 1 ? says(trouble[0], kind) : "had a problem"} at ${name}`, ""];
  return [`${count(total)} ${unit(kind, total)} at ${name}`, ""];
}

const says = (o: Outcome, kind: string) => (o.kind === "unmatched" ? "found no match" : outcome(o, kind));

/** What a real run would do with these records. `row` is given for a single one. */
export function consequence(o: Outcome, stage: Stage, { failure, varies }: Totals, row?: Row) {
  const one = !!row;
  const they = one ? "It" : "They";
  const them = one ? "it" : "them";
  if (o.kind === "unmatched") return `${they} ${one ? "continues" : "continue"} with the looked-up fields empty.`;
  if (o.kind === "stopped") {
    if (failure) return `${fails(varies)}, so it would finish no output and no errors file.`;
    const listed = row ? Number(!!row.listed) : (o.listed ?? 0);
    const total = row ? 1 : o.total;
    const would = varies ? "If it goes as this test did, a real run would" : "A real run would";
    if (!listed) return `${would} carry on without ${them}. This pipeline names no file for ${one ? "this error" : "these errors"}, so nothing would list ${them}.`;
    if (listed === total) return `${would} list ${them} in an errors file and carry on without ${them}.`;
    // Which of the chosen ones those are is not known.
    if (o.shown < total) return `${would} carry on without ${them}. Of all ${count(total)} stopped here in this way, it would list ${count(listed)} in an errors file. The pipeline names no file for the others.`;
    return `${would} carry on without ${them}. It would list ${count(listed)} of the ${count(total)} in an errors file. The pipeline names no file for the others.`;
  }
  if (o.reason === "unsorted") return `${stage.name} sorts by a field that has no value in ${one ? "this record" : "these records"}, and leaves ${them} out.`;
  if (o.reason === "no_match") return `${stage.name} does not pass ${them} on, and ${they.toLowerCase()} ${one ? "is not listed as an error" : "are not listed as errors"}.`;
  if (o.reason === "filter") return `${they} did not fit the rule in ${stage.name}, which does not pass ${them} on.`;
}

export function Records(props: Shared & { certain: boolean; onFix: () => void; onErrors: () => void }) {
  const { host, opened, trial, stage, counted, certain, filters, onFilter, gone, onFix, onErrors } = props;
  const only = useMemo(() => filters.map((f) => f.clause), [filters]);
  const key = JSON.stringify([trial.trial, stage.name, only]);
  const [long, setLong] = useState(false);
  const size = long ? 50 : 10;
  // The first record shown, which stays in view when the size changes.
  const [page, setPage] = useState({ key, from: 0 });
  const [sort, setSort] = useState<{ stage: string; field: string; descending: boolean }>();
  const [by, setBy] = useState<{ stage: string; field: string }>();
  const at = page.key === key ? Math.floor(page.from / size) : 0;
  const order = sort?.stage === stage.name ? { field: sort.field, descending: sort.descending } : null;
  const field = by?.stage === stage.name ? by.field : null;
  const rows = useAnswer<Rows>(host, opened, trial.trial, { rows: { stage: stage.name, sort: order, offset: at * size, limit: size } }, only, gone);
  const single = rows.current && rows.value?.total === 1 && filters.length > 0 ? rows.value.rows[0] : undefined;
  const groups = useAnswer<Groups>(host, opened, single ? undefined : trial.trial, { groups: { stage: stage.name, field } }, only, gone);
  const data = rows.current || rows.value?.fields.join() === counted.fields.map((f) => f.name).join() ? rows.value : undefined;
  const [head] = headline(counted, data, filters.length > 0, !!trial.failure, certain);
  const shownOutcomes = counted.outcomes.filter((o) => o.shown > 0);
  const focus = shownOutcomes.find(isProblem) ?? (filters.length && shownOutcomes.length === 1 ? shownOutcomes[0] : undefined);
  const effect = focus && consequence(focus, stage, trial);

  if (single) return <One {...props} row={single} />;
  return (
    <>
      <div className="stack tight">
        <h2>{head}</h2>
        {!!data?.total && (
          <p className="hint">
            {counted.traced || counted.kind === "source"
              ? `Choose a number to follow that ${unit(counted.kind, 1)} through every stage.`
              : counted.kind === "aggregate"
                ? "The records behind each group cannot be shown for this step."
                : "Records cannot be followed back past this step."}
          </p>
        )}
      </div>
      {doubt(counted) && <p className="hint">{doubt(counted)}</p>}
      {stage.kind === "sink" && !!data?.total && <p className="hint">These are the records as they arrive. The settings of this output decide which fields the file gets.</p>}
      {effect && (
        <div className="notice">
          <span>{effect}</span>
          {(focus.kind === "unmatched" || focus.reason) && <button onClick={onFix}>Change what happens</button>}
          {focus.kind === "stopped" && <button onClick={onErrors}>See every error</button>}
        </div>
      )}
      {!!data?.total && groups.value && (groups.value.field || field) && (
        <div className="stack tight">
          <label className="row strong">
            Break down by
            <Pick label="Break down by" value={groups.value.field ?? ""} options={data.fields} onChange={(f) => setBy({ stage: stage.name, field: f })} code />
          </label>
          <Breakdown groups={groups.value} stage={stage.name} onFilter={onFilter} />
        </div>
      )}
      {!!data?.total && <Table data={data} counted={counted} order={order} onSort={(f) => setSort({ stage: stage.name, field: f, descending: order?.field === f && !order.descending })} onFilter={onFilter} stage={stage.name} dim={!rows.current} />}
      <Pager at={at} size={size} total={data?.total ?? 0} onPage={(p) => setPage({ key, from: p * size })}>
        {(long || (data?.total ?? 0) > size) && <button onClick={() => setLong(!long)}>{long ? "Show 10 at a time" : "Show 50 at a time"}</button>}
      </Pager>
    </>
  );
}

function Breakdown({ groups, stage, onFilter }: { groups: Groups; stage: string; onFilter: (f: Filter) => void }) {
  const [all, setAll] = useState(false);
  const top = groups.top.slice(0, all ? 20 : 5);
  const most = Math.max(...groups.top.map((g) => g.count), 1);
  const rest = groups.distinct - top.length;
  return (
    <div className="breakdown">
      {top.map((g, i) => {
        const value = show(g.value);
        const quiet = isQuiet(g.value);
        const n = `${count(g.count)}`;
        return (
          <button
            key={i}
            onClick={() =>
              onFilter({
                id: `${stage} ${groups.field} ${quiet ? "empty" : value}`,
                label: `${groups.field} is ${value}`,
                clause: { stage, field: { name: groups.field!, op: quiet ? "empty" : "same", value: quiet ? "" : value } },
              })
            }
          >
            <span className="visually-hidden">Show only {groups.field}</span>
            <span className={`code value ${quiet ? "quiet" : ""}`}>{value}</span>
            <span aria-hidden="true" className="grow">
              <span className="group-bar" style={{ width: `max(3px, ${(g.count / most) * 100}%)` }} />
            </span>
            <span className="code number">{n}</span>
            <span className="code number share">{share(g.count, groups.total)}</span>
          </button>
        );
      })}
      {rest > 0 && (
        <span className="hint">
          {count(rest)} other {rest === 1 ? "value" : "values"}
          {!all && groups.top.length > 5 && (
            <>
              {". "}
              <button className="link" onClick={() => setAll(true)}>
                Show more
              </button>
            </>
          )}
        </span>
      )}
    </div>
  );
}

function Table({
  data,
  counted,
  stage,
  order,
  onSort,
  onFilter,
  dim,
}: {
  data: Rows;
  counted: Counted;
  stage: string;
  order: { field: string; descending: boolean } | null;
  onSort: (field: string) => void;
  onFilter: (f: Filter) => void;
  dim: boolean;
}) {
  const [all, setAll] = useState(false);
  const fresh = new Set(counted.fields.filter((f) => f.new).map((f) => f.name));
  // The first field, then what this stage made, then the rest.
  const places = data.fields.map((name, at) => ({ name, at }));
  const kept = places.filter((p) => !fresh.has(p.name));
  const columns = [...kept.slice(0, 1), ...places.filter((p) => fresh.has(p.name)), ...kept.slice(1)];
  const visible = all ? columns : columns.slice(0, MOST_COLUMNS);
  const bad = new Set(counted.outcomes.filter(isProblem).map((o) => o.key));
  const ends = new Map(counted.outcomes.map((o) => [o.key, o.ends ? outcome(o, counted.kind) : ""]));
  // When every record shown ended the same way, the heading already says so.
  const anyEnds = counted.outcomes.filter((o) => o.shown).length > 1 && data.rows.some((r) => ends.get(r.outcome));
  return (
    <>
      <div className={`table ${dim ? "stale" : ""}`} tabIndex={0} role="region" aria-label={`Records at ${stage}`}>
        <table>
          <thead>
            <tr>
              <th scope="col" className="digits">
                #
              </th>
              {anyEnds && <th scope="col">what happened</th>}
              {visible.map((c) => (
                <th key={c.name} scope="col" className={data.rows.some((r) => isDigits(r.cells[c.at])) ? "digits" : ""} aria-sort={order?.field === c.name ? (order.descending ? "descending" : "ascending") : undefined}>
                  <button onClick={() => onSort(c.name)} title={`Sort by ${c.name}`}>
                    {c.name}
                    {fresh.has(c.name) && <small> new</small>}
                    {order?.field === c.name && <span aria-hidden="true">{order.descending ? " ↓" : " ↑"}</span>}
                  </button>
                </th>
              ))}
            </tr>
          </thead>
          <tbody>
            {data.rows.map((r) => (
              <tr key={r.id} className={bad.has(r.outcome) ? "bad" : ends.get(r.outcome) ? "ended" : ""}>
                <td className="digits">
                  <button
                    className="link"
                    aria-label={`Follow ${unit(counted.kind, 1)} ${r.id + 1}`}
                    onClick={() =>
                      onFilter({
                        id: `${stage} #${r.id}`,
                        label: `${stage}: ${unit(counted.kind, 1)} ${count(r.id + 1)}`,
                        clause: { stage, record: r.id },
                      })
                    }
                  >
                    {r.id + 1}
                  </button>
                </td>
                {anyEnds && <td className="why">{ends.get(r.outcome) || ""}</td>}
                {visible.map((c) => (
                  <td key={c.name} className={`${isDigits(r.cells[c.at]) ? "digits" : ""} ${isQuiet(r.cells[c.at]) ? "quiet" : ""}`}>
                    {show(r.cells[c.at])}
                  </td>
                ))}
              </tr>
            ))}
          </tbody>
        </table>
      </div>
      {columns.length > visible.length && (
        <button onClick={() => setAll(true)}>
          Show all {count(columns.length)} fields
        </button>
      )}
    </>
  );
}

/** One record as it came in and as it went out. */
function One({ host, opened, trial, stage, counted, gone, row, onFix }: Shared & { row: Row; onFix: () => void }) {
  const { value } = useAnswer<Record_>(host, opened, trial.trial, { record: { stage: stage.name, id: row.id } }, [], gone);
  const [all, setAll] = useState(false);
  const o = counted.outcomes.find((x) => x.key === row.outcome);
  const effect = o && consequence(o, stage, trial, row);
  if (!value || value.after.id !== row.id) return <h2>{stage.name}</h2>;
  const before = new Map(value.before_fields?.map((f, i) => [f, value.before!.cells[i]]) ?? []);
  const lines = value.fields.map((name, i) => {
    const after = value.after.cells[i];
    const was = before.get(name);
    return { name, was, after, changed: value.before ? was === undefined || show(was) !== show(after) : false };
  });
  const interesting = value.before && !o?.ends ? lines.filter((l) => l.changed) : lines;
  const visible = all || !interesting.length ? lines : interesting;
  const other = lines.length - visible.length;
  const dropped = value.before ? value.before_fields!.filter((f) => !value.fields.includes(f)) : [];
  const word = unit(counted.kind, 1);
  return (
    <>
      <div className="stack tight">
        <h2>
          {word[0].toUpperCase() + word.slice(1)} {count(row.id + 1)} at {stage.name}
        </h2>
        <p className={o && isProblem(o) ? "problem-text" : "hint"}>
          {o && o.kind !== "groups" && `${says(o, counted.kind).replace(/^./, (c) => c.toUpperCase())}${row.value ? `. The value was “${row.value}”` : ""}. `}
          {value.members !== undefined && `Made from ${count(value.members)} ${value.members === 1 ? "record" : "records"}.`}
        </p>
        {row.detail && <p className="hint">Clinker says: {row.detail}</p>}
      </div>
      {effect && (
        <div className="notice">
          <span>{effect}</span>
          {(o.kind === "unmatched" || o.reason) && <button onClick={onFix}>Change what happens</button>}
        </div>
      )}
      <div className="table" tabIndex={0} role="region" aria-label="Fields of this record">
        <table className="record">
          <thead>
            <tr>
              <th scope="col">field</th>
              {value.before && <th scope="col">came in</th>}
              <th scope="col">{value.before ? (o?.ends ? "here" : "went out") : "value"}</th>
            </tr>
          </thead>
          <tbody>
            {visible.map((l) => (
              <tr key={l.name} className={l.changed && !o?.ends ? "changed" : ""}>
                <th scope="row">{l.name}</th>
                {value.before && <td className={l.was === undefined || isQuiet(l.was) ? "quiet" : ""}>{l.was === undefined ? "–" : show(l.was)}</td>}
                <td className={isQuiet(l.after) ? "quiet" : ""}>{show(l.after)}</td>
              </tr>
            ))}
          </tbody>
        </table>
      </div>
      {value.before && !interesting.length && <p className="hint">No values change at this stage.</p>}
      {other > 0 && (
        <p className="hint">
          {count(other)} other {other === 1 ? "field is" : "fields are"} unchanged.{" "}
          <button className="link" onClick={() => setAll(true)}>
            Show {other === 1 ? "it" : "them"}
          </button>
        </p>
      )}
      {dropped.length > 0 && !o?.ends && <p className="hint">Not passed on: {dropped.join(", ")}.</p>}
    </>
  );
}

function Origin({ stage, field, name, onSelect }: { stage: string; field: string; name: string; onSelect: (stage: string) => void }) {
  return (
    <button className="link" onClick={() => onSelect(stage)}>
      {stage}
      {field !== name && `.${field}`}
    </button>
  );
}

/** The whole way of the followed field, in the order of the steps. */
function Way({ pipeline, pin, path, onSelect }: { pipeline: Pipeline; pin: Pin; path: Path; onSelect: (stage: string) => void }) {
  return (
    <section className="stack" aria-label="The way of the followed field">
      <h2>The way of {pin.field}</h2>
      <ol className="way">
        {pipeline.stages.map((s) => {
          if (!passes(path, s)) return;
          return (
            <li key={s.name}>
              <button className="link code" onClick={() => onSelect(s.name)}>
                {s.name}
              </button>
              <Passing path={path} stage={s} />
            </li>
          );
        })}
      </ol>
    </section>
  );
}

export function FieldsLens({
  stage,
  counted,
  view,
  fieldsOf,
  onSelect,
  pipeline,
  pin,
  path,
  onPin,
}: {
  stage: Stage;
  counted?: Counted;
  view?: View;
  fieldsOf: (stage: string) => { name: string }[];
  onSelect: (stage: string) => void;
  pipeline: Pipeline;
  pin?: Pin;
  path?: Path;
  onPin: (pin: Pin) => void;
}) {
  const at = view?.stages.findIndex((s) => s.id === stage.name) ?? -1;
  const made = expressions(stage);
  // Where nothing went on, the counts hold the fields of what came in.
  const passed = counted?.outcomes.some((o) => !o.ends && o.total);
  // An output counts what arrives, but can write other columns.
  const names = (passed && !(stage.kind === "sink" && view?.stages[at]?.fields?.length) ? counted?.fields.map((f) => f.name) : undefined) ?? view?.stages[at]?.fields?.map((f) => f.name).filter((f) => !f.startsWith("$")) ?? [];
  const types = new Map(view?.stages[at]?.fields?.map((f) => [f.name, f.ty]) ?? []);
  const label = (i: number) => view!.stages[i].id;
  // A field is copied from one input, worked out from an expression, or handed on.
  const origin = (name: string): { stage: string; field: string } | { made: string } | undefined => {
    const fills = stage.kind === "sink" && view?.field_edges.find((e) => e.to_node === at && e.to_field === name);
    if (fills) return { stage: label(fills.from_node), field: fills.from_field };
    if (unread(stage)) return { made: "See the expression in the YAML" };
    const body = made.get(name);
    const copied = body && /^(?:([\w-]+)\.)?(\w+)$/.exec(body);
    if (body && !copied) return { made: body };
    const [, role, field = name] = copied || [];
    const main = driver(stage);
    const inputs = main ? [main, ...stage.inputs.filter((i) => i !== main)] : stage.inputs;
    const from = role
      ? inputs.find((i) => (i.role ?? i.stage) === role)
      : inputs.find((i) => fieldsOf(i.stage).some((f) => f.name === field));
    return from ? { stage: from.stage, field } : body ? { made: body } : undefined;
  };
  const rows = names.map((name) => {
    return { name, from: origin(name), uses: view ? uses(view, at, name, pipeline) : [] };
  });
  return (
    <>
      {pin && path && <Way pipeline={pipeline} pin={pin} path={path} onSelect={onSelect} />}
      <div className="stack tight">
        <h2>
          {count(names.length)} {names.length === 1 ? "field" : "fields"} at {stage.name}
        </h2>
        <p className="hint">Where each field comes from, and what the next steps do with it. Select a field to follow it through the whole pipeline.</p>
      </div>
      <div className="table" tabIndex={0} role="region" aria-label={`Fields at ${stage.name}`}>
        <table className="fields">
          <thead>
            <tr>
              <th scope="col">field</th>
              <th scope="col">comes from</th>
              <th scope="col">in the next steps</th>
            </tr>
          </thead>
          <tbody>
            {rows.map((r) => (
              <tr key={r.name}>
                <th scope="row">
                  <button className="link" aria-pressed={pin?.stage === stage.name && pin.field === r.name} onClick={() => onPin({ stage: stage.name, field: r.name })}>
                    {r.name}
                  </button>
                  {types.get(r.name) && <small> {types.get(r.name)}</small>}
                </th>
                <td>
                  {stage.kind === "source" ? (
                    "the file"
                  ) : !r.from ? (
                    "this step"
                  ) : "made" in r.from ? (
                    <span className="wrap">{r.from.made}</span>
                  ) : (
                    <Origin {...r.from} name={r.name} onSelect={onSelect} />
                  )}
                </td>
                <td>
                  {r.uses.length ? (
                    r.uses.map(({ to, says }) => (
                      <button key={to} className="link block" onClick={() => onSelect(to)}>
                        {to}: {says}
                      </button>
                    ))
                  ) : (
                    <span className="quiet">–</span>
                  )}
                </td>
              </tr>
            ))}
          </tbody>
        </table>
      </div>
    </>
  );
}

/** The lines that differ between two versions of a file. */
export function DiffLines({ before, after }: { before: string; after: string }) {
  const lines = useMemo(() => diff(before, after), [before, after]);
  return (
    <div className="stack tight">
      <h3>Lines that change</h3>
      <div className="diff" tabIndex={0} role="region" aria-label="Changed lines">
        {lines.map((l, i) =>
          l.gap ? (
            <div key={i} className="gap" aria-hidden="true">
              ⋯
            </div>
          ) : (
            <div key={i} className={l.sign === "+" ? "came" : "gone"}>
              <span aria-hidden="true">{l.line}</span>
              <span>{l.sign === "+" ? "+" : "−"}</span>
              <span>{l.text}</span>
            </div>
          ),
        )}
      </div>
      <p className="hint">Every other line stays as it is.</p>
    </div>
  );
}

function Told({ open, children }: { open: boolean; children: React.ReactNode }) {
  if (open) return children;
  return (
    <details>
      <summary>Show some of these records</summary>
      {children}
    </details>
  );
}

export function Changes({
  before,
  after,
  effects,
  running,
  since,
  pick,
  git,
  fresh,
  onSelect,
  children,
}: {
  before: string;
  after: string;
  effects?: Effect[];
  running: boolean;
  /** Which earlier version is compared, instead of the saved one. */
  since?: string;
  pick?: React.ReactNode;
  git?: React.ReactNode;
  /** There is no saved version to compare with. */
  fresh?: boolean;
  onSelect: (stage: string) => void;
  children?: React.ReactNode;
}) {
  const outputs = useMemo(() => rewritten(before, after), [before, after]);
  if (fresh)
    return (
      <>
        <div className="stack tight">
          <h2>A new pipeline</h2>
          <p className="hint">It is in no file yet. Once it is saved, changes to it are listed here.</p>
        </div>
        {children}
      </>
    );
  if (before === after)
    return (
      <>
        <div className="stack tight">
          <h2>{since ? "Nothing changed since that version" : "No unsaved changes"}</h2>
          {!since && <p className="hint">Change a step in Form or YAML. What it does to the records appears here before you save.</p>}
        </div>
        {pick}
        {git}
      </>
    );
  return (
    <>
      <div className="stack tight">
        <h2>{since ? "What changed since that version" : "What your changes do"}</h2>
        <p className="hint">{effects ? `Compared with ${since ?? "the saved version"}, on the same test data. This covers the records each stage passes on, not how files are written or which records are rejected.` : running ? "Testing both versions…" : "The effect on records is known once both versions can be tested on the files you chose."}</p>
      </div>
      {pick}
      {effects && !effects.length && <p>Every stage passes on the same records with this test data.</p>}
      {outputs.length > 0 && <p>What a real run writes can differ, because other fields or settings now apply to {list(outputs)}.</p>}
      {!!effects?.length && (
        <ul className="effects">
          {effects.map((e, n) => (
            <li key={e.stage}>
              {e.change === "removed" ? <strong>{e.stage}</strong> : (
                <button className="link" onClick={() => onSelect(e.stage)}>
                  {e.stage}
                </button>
              )}
              <span>
                {e.change === "added"
                  ? "New step"
                  : e.change === "removed"
                    ? "Removed"
                    : e.change === "unknown"
                      ? "Cannot be compared, because it can differ between runs of the same draft"
                      : e.change === "failed"
                      ? "Cannot be compared, because a version that fails does not finish its stages"
                      : e.change === "uncounted"
                      ? "Cannot be compared, because some of its records could not be counted"
                      : e.change === "count"
                        ? `${count(e.before!)} → ${count(e.after!)} out`
                        : e.change === "values"
                          ? `${count(e.differ!)} of ${count(e.after!)} have different values`
                          : "No other difference"}
                {e.timed && `. Not compared, because it is new in every run, such as the time: ${list(e.timed)}`}
              </span>
              {!!e.examples?.length && (
                // The same change goes on through later steps, so those only tell when asked.
                <Told open={n === effects.findIndex((x) => x.examples?.length)}>
                <ul className="examples">
                  {e.examples.map((x, i) => (
                    <li key={i}>
                      <strong>{x.group ? (x.group.length ? `Group ${x.group.map(([field, v]) => `${field} ${show(v)}`).join(", ")}` : "The group") : `Record ${count(x.row!)} of ${x.of}`}:</strong>{" "}
                      {!x.was ? x.group ? "comes here now" : `comes here now, ${outcome(x.now!, "")}` : !x.now ? "no longer comes here" : null}
                      {x.was && x.now && x.was.key !== x.now.key && `${outcome(x.was, "")} → ${outcome(x.now, "")}`}
                      {x.cells?.map(([field, was, now]) => (
                        <span key={field}>
                          {field} <span className="code">{show(was)}</span>{show(was) === show(now) && ` (${kindOfCell(was)})`} → <span className="code">{show(now)}</span>{show(was) === show(now) && ` (${kindOfCell(now)})`}
                        </span>
                      ))}
                      {!!x.more && <span>and {count(x.more)} more {x.more === 1 ? "field" : "fields"}</span>}
                    </li>
                  ))}
                </ul>
                </Told>
              )}
            </li>
          ))}
        </ul>
      )}
      <DiffLines before={before} after={after} />
      {children}
      {git}
    </>
  );
}
