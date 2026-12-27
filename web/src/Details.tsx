import { useMemo, useRef, useState } from "react";
import type { Clause, Columns, Counted, Effect, From, Groups, Named as Found, Outcome, Record_, Row, Rows, Totals, Trial } from "./api";
import { diff } from "./diff";
import { at as placeOf, following, meeting } from "./correlation";
import { GroupTag } from "./Correlation";
import { Grid, Waiting } from "./Grid";
import { Effects } from "./Effects";
import type { Host, Opened } from "./host";
import { useGlide } from "./motion";
import { inside, levels } from "./nested";
import { Pager, Pick } from "./parts";
import { AS_IS, expressions, rewrites, usedBeyond, uses } from "./lineage";
import type { Named } from "./lineage";
import type { Path, Pin, View } from "./lineage";
import { driver, lookedUp, rewritten, unread } from "./pipeline";
import type { Pipeline, Stage } from "./pipeline";
import { Passing, passes } from "./Steps";
import { Levels, Unfolded } from "./Unfolded";
import { Views } from "./Views";
import { sameRecord } from "./views";
import type { Order, Table, View as Setup } from "./views";
import { useAnswer } from "./useRuns";
import { answered, count, doubt, endedAt, fails, isProblem, isQuiet, list, outcome, share, show, unit } from "./words";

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
  /** The test ran for a channel, which can have replaced the rules of a step. */
  channel?: string;
};

function headline(counted: Counted, rows: Rows | undefined, filtered: boolean, failed: boolean, certain: boolean): [string, string] {
  const { name, kind } = counted;
  const total = rows?.total ?? 0;
  if (!rows) return [name, ""];
  if (!total && filtered && counted.followed === false)
    return [`Records cannot be followed to ${name} from these conditions`, ""];
  if (!total && failed && !answered(counted)) return [endedAt(name, counted), ""];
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
  if (o.kind === "held") {
    const why = `Nothing is wrong with ${them}, but another record of ${one ? "its" : "their"} correlation group failed.`;
    return `${why} A real run would write ${one ? "it to no output" : "none of them"}${(row ? row.listed : o.listed) ? `, and list ${them} in the errors file` : ""}.`;
  }
  if (o.kind === "unmatched") return `${they} ${one ? "continues" : "continue"} without the looked-up values.`;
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

export function Records(props: Shared & { /** The fields of the step in the draft. */ fields: { name: string; type?: string }[]; certain: boolean; stale: boolean; /** Absent where the step cannot be changed. */ onFix?: () => void; onErrors: () => void; /** Show only one correlation group, where they are known. */ onGroup?: (f: Filter) => void; table: Table; /** The records that stay at the top. */ held: From[]; onHold: (held: From[]) => void; /** Choose the records of a view. Absent where they cannot be saved. */ onConditions?: (filters: Filter[]) => void }) {
  const { table, held, onHold, onConditions, fields, host, opened, trial, stage, counted, certain, stale, filters, onFilter, gone, channel, onFix, onErrors, onGroup } = props;
  const correlation = onGroup && trial.correlation;
  const only = useMemo(() => filters.map((f) => f.clause), [filters]);
  const key = JSON.stringify([trial.trial, stage.name, only]);
  const long = !!table.layout.long;
  const size = long ? 50 : 10;
  // The first record shown, which stays in view when the size changes.
  const [page, setPage] = useState({ key, from: 0 });
  /** Without a field, the order in which the records came, or those with a problem first. */
  const [sort, setSort] = useState<{ stage: string; field?: string; descending: boolean; problems?: boolean }>();
  const [by, setBy] = useState<{ stage: string; field: string }>();
  // A draft that is not tested yet can have other types than these records.
  const types = useRef(new Map<string, string | undefined>());
  if (!stale) types.current = new Map(fields.map((f) => [f.name, f.type]));
  const at = page.key === key ? Math.floor(page.from / size) : 0;
  const sorted = sort?.stage === stage.name ? sort : undefined;
  const given = table.view?.order;
  const usual = given && counted.fields.some((f) => f.name === given.field) ? given : null;
  const order: Order | null = !sorted ? usual : sorted.field ? { field: sorted.field, descending: sorted.descending } : null;
  // Those held back are lost as well, although nothing is wrong with them.
  const lost = (o: Outcome) => isProblem(o) || o.kind === "held";
  const wrong = counted.outcomes.reduce((n, o) => n + (lost(o) ? o.shown : 0), 0);
  const kinds = counted.outcomes.filter((o) => lost(o) && o.shown).length;
  // Of thousands of records, the few to look at would be on some later page.
  const first = wrong > 0 && (sorted ? !!sorted.problems : !usual);
  const field = by?.stage === stage.name ? by.field : null;
  const rows = useAnswer<Rows>(host, opened, trial.trial, { rows: { stage: stage.name, sort: order ?? (first ? { problems_first: true } : null), offset: at * size, limit: size } }, only, gone);
  const single = rows.current && rows.value?.total === 1 && filters.length > 0 ? rows.value.rows[0] : undefined;
  const groups = useAnswer<Groups>(host, opened, single || !field ? undefined : trial.trial, { groups: { stage: stage.name, field } }, only, gone);
  const columns = useAnswer<Columns>(host, opened, single ? undefined : trial.trial, { columns: { stage: stage.name } }, only, gone);
  // Whether they fit the conditions or not, so that others can be held against them.
  const named = useAnswer<Found>(host, opened, held.length ? trial.trial : undefined, { named: { stage: stage.name, records: held.map(({ of, number }) => ({ of, number })) } }, only, gone);
  // Another choice of records moves none of them, so they stay until it is answered.
  const last = useRef<{ trial: string; held: From[]; value: Found }>(undefined);
  if (named.current && named.value) last.current = { trial: trial.trial, held, value: named.value };
  const placed = last.current?.trial === trial.trial ? last.current : undefined;
  const data = rows.current || rows.value?.fields.join() === counted.fields.map((f) => f.name).join() ? rows.value : undefined;
  const things = useMemo(() => data?.rows.map((r) => inside(r, data.fields)) ?? [], [data]);
  const nested = useMemo(() => levels(things), [things]);
  const { each, setEach } = table;
  const way = each && data?.fields.some((f) => each[0] === f || each[0].startsWith(`${f}.`)) ? each : undefined;
  const [head] = headline(counted, data, filters.length > 0, !!trial.failure, certain);
  const shownOutcomes = counted.outcomes.filter((o) => o.shown > 0);
  const focus = shownOutcomes.find(isProblem) ?? shownOutcomes.find((o) => o.kind === "held") ?? (filters.length && shownOutcomes.length === 1 ? shownOutcomes[0] : undefined);
  const effect = focus && consequence(focus, stage, trial);

  if (single) return <One {...props} row={single} />;
  if (!data)
    return (
      <>
        <h2>{head}</h2>
        {rows.current ? (
          <p className="problem-text">
            These records could not be loaded.{" "}
            <button className="link" onClick={gone}>
              Test again
            </button>
          </p>
        ) : (
          <Waiting says="Loading the records" />
        )}
      </>
    );
  return (
    <>
      <div className="stack tight">
        <h2>{head}</h2>
        {data.total > 0 && (
          <p className="hint">
            {counted.traced || counted.kind === "source"
              ? `Choose a number to follow that ${unit(counted.kind, 1)} through every step.`
              : counted.kind === "aggregate"
                ? "The records behind each group cannot be shown for this step."
                : "Records cannot be followed back past this step."}
          </p>
        )}
      </div>
      {doubt(counted) && <p className="hint">{doubt(counted)}</p>}
      {stage.kind === "sink" && data.total > 0 && <p className="hint">These are the records as they arrive. The settings of this output decide which fields the file gets.</p>}
      {effect && (
        <div className="notice">
          <span>{effect}</span>
          {onFix && (focus.kind === "unmatched" || focus.reason) && <button onClick={onFix}>Change what happens</button>}
          {(focus.kind === "stopped" || focus.kind === "held") && <button onClick={onErrors}>See every error</button>}
        </div>
      )}
      {data.total > 0 && field && groups.value && (
        <div className="stack tight">
          <div className="row">
            <label className="row strong">
              Break down by
              <Pick label="Break down by" value={field} options={data.fields} onChange={(f) => setBy({ stage: stage.name, field: f })} code />
            </label>
            <button className="link" onClick={() => setBy(undefined)}>
              Close
            </button>
          </div>
          <Breakdown groups={groups.value} stage={stage.name} onFilter={onFilter} />
        </div>
      )}
      {wrong > 0 && (wrong < data.total || kinds > 1) && (
        <p className="hint">
          {first ? `${counted.outcomes.some((o) => isProblem(o) && o.shown) ? "Those with a problem" : "Those held back"} are listed first. ` : order ? `Sorted by ${order.field}. ` : "In the order they came. "}
          <button className="link" onClick={() => (setSort({ stage: stage.name, descending: false, problems: !first }), setPage({ key, from: 0 }))}>
            {first ? "List them in the order they came" : `List those ${counted.outcomes.some((o) => isProblem(o) && o.shown) ? "with a problem" : "held back"} first`}
          </button>
        </p>
      )}
      {data.total > 0 && (nested.length > 0 || way) && <Levels levels={nested} way={way} shown={data.rows.length} total={data.total} kind={counted.kind} onWay={setEach} />}
      {data.total > 0 && way && <Unfolded key={JSON.stringify([stage.name, way])} way={way} things={things} data={data} counted={counted} table={table} busy={!rows.current} onFilter={onFilter} />}
      {data.total > 0 && !way && (
        <Grid
          keys={(!stale && !channel && soughtBy(stage)) || []}
          data={data}
          counted={counted}
          stage={stage.name}
          types={types.current}
          summary={columns.value}
          by={field}
          onBy={(f) => setBy(f === field ? undefined : { stage: stage.name, field: f })}
          order={order}
          onSort={(f) => setSort({ stage: stage.name, field: f, descending: order?.field === f && !order.descending })}
          onFilter={onFilter}
          busy={!rows.current}
          table={table}
          held={held}
          onHold={onHold}
          correlation={correlation}
          meet={meeting(correlation, trial.stages, stage.name)}
          onGroup={onGroup}
          named={placed?.value.fields.join() === data.fields.join() ? held.map((h) => placed.value.records[placed.held.findIndex((p) => sameRecord(p, h))]) : undefined}
          views={
            table.views && <Views
              table={table}
              views={table.views}
              // One that this step has no field for stays with the view.
              order={order ?? (sorted ? undefined : given)}
              changed={table.changed || (!!table.view && !!sorted && JSON.stringify(order) !== JSON.stringify(given ?? null))}
              filters={onConditions && filters}
              onOpen={(view?: Setup) => {
                table.open(view);
                setSort(undefined);
                if (view?.filters) onConditions?.(view.filters);
              }}
            />
          }
        />
      )}
      <Pager at={at} size={size} total={data.total} onPage={(p) => setPage({ key, from: p * size })}>
        {(long || data.total > size) && <button onClick={() => table.change((was) => ({ ...was, long: !long }))}>{long ? "Show 10 at a time" : "Show 50 at a time"}</button>}
      </Pager>
    </>
  );
}

function Breakdown({ groups, stage, onFilter }: { groups: Groups; stage: string; onFilter: (f: Filter) => void }) {
  const [all, setAll] = useState(false);
  const top = groups.top.slice(0, all ? 20 : 5);
  const most = Math.max(...groups.top.map((g) => g.of), 1);
  const box = useRef<HTMLDivElement>(null);
  useGlide(box, JSON.stringify([groups.field, top.map((g) => g.value)]));
  const rest = groups.distinct - top.length;
  return (
    <div ref={box} className="breakdown">
      {top.map((g) => {
        const value = show(g.value);
        const quiet = isQuiet(g.value);
        const n = `${count(g.count)}`;
        return (
          <button
            key={`${groups.field} ${value}`}
            data-row={value}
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
              <span className="group-all" style={{ width: `${(g.of / most) * 100}%` }} />
              <span className="group-bar" style={{ width: `max(3px, ${(g.count / most) * 100}%)` }}>
                {!!g.bad && <span style={{ width: `max(3px, ${(g.bad / g.count) * 100}%)` }} />}
              </span>
            </span>
            <span className="code number">{n}</span>
            <span className="code number share">{share(g.count, groups.total)}</span>
            {groups.top.some((o) => o.bad) && <span className="number wrong">{g.bad ? `${count(g.bad)} with a problem` : ""}</span>}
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

/** The fields that a lookup goes by, without those that it gives another value. */
function soughtBy(stage: Stage) {
  const made = expressions(stage);
  // What it writes is not known, so a field can have another value here.
  if (unread(stage)) return [];
  return lookedUp(stage)?.map((k) => k.field).filter((f) => !made.has(f) || new RegExp(`^(?:${driver(stage)?.role}\\.)?${f}$`).test(made.get(f)!));
}

/** One record as it came in and as it went out. */
function One({ host, opened, trial, stage, counted, gone, row, stale, channel, onFix, onGroup }: Shared & { row: Row; stale: boolean; onFix?: () => void; onGroup?: (f: Filter) => void }) {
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
  // The rule can be another one in a draft that is not tested yet. Of several
  // inputs, nothing says which one had no match.
  const sought = o?.kind === "unmatched" || o?.reason === "no_match" ? !stale && !channel && stage.inputs.length === 2 && lookedUp(stage) : undefined;
  const asked = sought && sought.map((k) => ({ ...k, value: before.get(k.field) }));
  const word = unit(row.from.kind, 1);
  return (
    <>
      <div className="stack tight">
        <h2>
          {word[0].toUpperCase() + word.slice(1)} {count(row.from.number)} {row.from.of === stage.name ? "" : `of ${row.from.of} `}at {stage.name}
        </h2>
        <p className={o && isProblem(o) ? "problem-text" : "hint"}>
          {o && o.kind !== "groups" && `${says(o, counted.kind).replace(/^./, (c) => c.toUpperCase())}${row.value ? `. The value was “${row.value}”` : ""}. `}
          {value.members !== undefined && `Made from ${count(value.members)} ${value.members === 1 ? "record" : "records"}.`}
        </p>
        {onGroup && row.group && <InGroup row={row} trial={trial} ended={!!o?.ends} onGroup={onGroup} />}
        {asked && asked.every((k) => k.value !== undefined) && (
          <p>
            It looked in {list([...new Set(asked.map((k) => k.from))])} for {list(asked.map((k) => (isQuiet(k.value!) ? `an empty ${k.key}` : show(k.value!).trim() ? `${k.key} ${show(k.value!)}` : `a ${k.key} of only spaces`)))} and found nothing.
          </p>
        )}
        {row.detail && <p className="hint">Clinker says: {row.detail}</p>}
      </div>
      {effect && (
        <div className="notice">
          <span>{effect}</span>
          {onFix && (o.kind === "unmatched" || o.reason) && <button onClick={onFix}>Change what happens</button>}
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
      {value.before && !interesting.length && <p className="hint">No values change at this step.</p>}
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

/** The correlation group of a record, and what it means for the record. */
function InGroup({ row, trial, ended, onGroup }: { row: Row; trial: Trial; ended: boolean; onGroup: (f: Filter) => void }) {
  const group = row.group!;
  const several = (trial.correlation?.sources.length ?? 0) > 1;
  const next = following(group, trial.correlation?.sources.find((s) => s.source === group.source)?.fields ?? [], several);
  const others = group.size - 1;
  return (
    <p>
      {group.alone ? (
        "It has no value for the correlation key, so it is a correlation group of its own."
      ) : (
        <>
          In correlation group <GroupTag group={group} several={several} /> {others ? `with ${count(others)} other ${unit("", others)}` : "alone"}.{" "}
        </>
      )}
      {row.held && !ended && group.cause && `It will be held back, because record ${count(group.cause.row)} fails at ${placeOf(group.cause)}. `}
      {!row.held && row.failed && !ended && `It fails at ${placeOf(row.failed)}. `}
      {others > 0 && next && (
        <button className="link" onClick={() => onGroup(next)}>
          Show the whole correlation group
        </button>
      )}
    </p>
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
  stale,
  view,
  fieldsOf,
  onSelect,
  pipeline,
  pin,
  path,
  channel,
  onPin,
  named,
}: {
  stage: Stage;
  counted?: Counted;
  /** The counts are from before the latest change. */
  stale: boolean;
  view?: View;
  fieldsOf: (stage: string) => { name: string }[];
  onSelect: (stage: string) => void;
  pipeline: Pipeline;
  pin?: Pin;
  path?: Path;
  /** The lines are those of a channel, which can have replaced the expressions. */
  channel?: string;
  onPin: (pin: Pin) => void;
  named: Named;
}) {
  const at = view?.stages.findIndex((s) => s.id === stage.name) ?? -1;
  const made = expressions(stage);
  // Where nothing went on, the counts hold the fields of what came in.
  const passed = counted?.outcomes.some((o) => !o.ends && o.total);
  const told = view?.stages[at]?.fields?.map((f) => f.name).filter((f) => !f.startsWith("$")) ?? (stage.kind === "source" ? fieldsOf(stage.name).map((f) => f.name) : []);
  // An output counts what arrives, but can write other columns. Counts from
  // before a change do not know the fields that it makes.
  const names = passed && !((stage.kind === "sink" || stale) && told.length) ? counted!.fields.map((f) => f.name) : told;
  const types = new Map(view?.stages[at]?.fields?.map((f) => [f.name, f.ty]) ?? []);
  const label = (i: number) => view!.stages[i].id;
  // A field is copied from one input, worked out from an expression, or handed on.
  const origin = (name: string): { stages: string[]; field: string } | { made: string } | undefined => {
    const fills = stage.kind === "sink" && view?.field_edges.find((e) => e.to_node === at && e.to_field === name);
    if (fills) return { stages: [label(fills.from_node)], field: fills.from_field };
    if (unread(stage)) return { made: "See the expression in the YAML" };
    if (rewrites(view, stage, name)) return { made: stage.kind === "reshape" ? "Kept, or changed by a rule" : "The shared steps" };
    const body = made.get(name);
    const copied = body && /^(?:([\w-]+)\.)?(\w+)$/.exec(body);
    // A name is the value that came in, also where this step makes a new one for it.
    if (body && !copied) return { made: body };
    const [, role, field = name] = copied || [];
    const main = driver(stage);
    const inputs = main ? [main, ...stage.inputs.filter((i) => i !== main)] : stage.inputs;
    const has = role
      ? inputs.filter((i) => (i.role ?? i.stage) === role)
      : inputs.filter((i) => fieldsOf(i.stage).some((f) => f.name === field));
    // Only a merge takes the records of all its inputs.
    const from = [...new Set((stage.kind === "merge" ? has : has.slice(0, 1)).map((i) => i.stage))];
    return from.length ? { stages: from, field } : body ? { made: body } : undefined;
  };
  const beyond = view && usedBeyond(view, named);
  const rows = names.map((name) => {
    return { name, from: origin(name), uses: view ? uses(view, at, name, pipeline, named) : [], later: beyond?.(at, name) ?? [] };
  });
  const readers = pipeline.stages.filter((s) => s.inputs.some((i) => i.stage === stage.name)).length;
  const handed = (name: string) => !channel || !!view?.field_edges.every((e) => e.to_node !== at || e.to_field !== name || e.kind === "passthrough");
  // Most fields only pass by. One line each would hide the few that do not.
  const by = (r: (typeof rows)[number]) => !!r.from && !("made" in r.from) && r.from.field === r.name && handed(r.name) && !r.later.length && r.uses.length === readers && r.uses.every((u) => u.says === AS_IS);
  const passing = stage.kind === "source" ? [] : rows.filter(by);
  const folded = passing.length > 2 ? passing : [];
  const listed = rows.filter((r) => !folded.includes(r));
  const sources = [...new Set(folded.flatMap((r) => (r.from && "stages" in r.from ? r.from.stages : [])))];
  return (
    <>
      {pin && path && <Way pipeline={pipeline} pin={pin} path={path} onSelect={onSelect} />}
      <div className="stack tight">
        <h2>
          {names.length ? `${count(names.length)} ${names.length === 1 ? "field" : "fields"} at ${stage.name}` : `The fields at ${stage.name} are not known`}
        </h2>
        <p className="hint">{!names.length ? "Klinx could not work them out for this step." : <>Where each field comes from, and what later steps do with it. Select a field to follow it through the whole pipeline.{channel && ` The expressions are those of the pipeline. ${channel} can replace them.`}</>}</p>
      </div>
      {listed.length > 0 && <div className="table" tabIndex={0} role="region" aria-label={`Fields at ${stage.name}`}>
        <table className="fields">
          <thead>
            <tr>
              <th scope="col">field</th>
              <th scope="col">comes from</th>
              <th scope="col">in later steps</th>
            </tr>
          </thead>
          <tbody>
            {listed.map((r) => (
              <tr key={r.name}>
                <th scope="row">
                  <button className="link" aria-pressed={pin?.stage === stage.name && pin.field === r.name} onClick={() => onPin({ stage: stage.name, field: r.name })}>
                    {r.name}
                  </button>
                  {types.get(r.name) && <small> {types.get(r.name)}</small>}
                </th>
                <td>
                  {stage.kind === "source" ? (
                    <span className="told">the file</span>
                  ) : !r.from ? (
                    <span className="told">this step</span>
                  ) : "made" in r.from ? (
                    <span className="wrap">{r.from.made}</span>
                  ) : (
                    r.from.stages.map((from) => <p key={from}><Origin stage={from} field={(r.from as { field: string }).field} name={r.name} onSelect={onSelect} /></p>)
                  )}
                </td>
                <td>
                  {r.uses.length ? (
                    r.uses.map(({ to, says }) => (
                      <p key={to} className="told">
                        <button className="link code" onClick={() => onSelect(to)}>
                          {to}
                        </button>{" "}
                        {says}
                      </p>
                    ))
                  ) : (
                    <span className="quiet">–</span>
                  )}
                  {r.later.length > 0 && (
                    <p className="told">
                      Used later by{" "}
                      {r.later.map((to, n) => (
                        <span key={to}>
                          {n > 0 && ", "}
                          <button className="link code" onClick={() => onSelect(to)}>
                            {to}
                          </button>
                        </span>
                      ))}
                    </p>
                  )}
                </td>
              </tr>
            ))}
          </tbody>
        </table>
      </div>}
      {folded.length > 0 && (
        <section className="stack tight" aria-label="Fields that only pass by">
          <h3>
            {listed.length > 0 ? `${count(folded.length)} more` : `All ${count(folded.length)}`} {stage.kind === "sink" ? "are written" : "pass by"} as they are
          </h3>
          <p className="hint">
            They come from {list(sources)}
            {readers ? `, and ${readers === 1 ? "the next step hands" : "the next steps hand"} them on` : ""}.
          </p>
          <ul className="as-is">
            {folded.map((r) => (
              <li key={r.name}>
                <button className="link code" aria-pressed={pin?.stage === stage.name && pin.field === r.name} onClick={() => onPin({ stage: stage.name, field: r.name })}>
                  {r.name}
                </button>
                {types.get(r.name) && <small className="code"> {types.get(r.name)}</small>}
              </li>
            ))}
          </ul>
        </section>
      )}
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

export function Changes({
  before,
  after,
  effects,
  running,
  since,
  pick,
  git,
  fresh,
  edited,
  readAt,
  onOpen,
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
  /** The steps whose own text differs. */
  edited: Set<string>;
  /** The fields that a step goes by. */
  readAt: (stage: string) => string[];
  onOpen: (view: "steps" | "yaml") => void;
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
        {!since && (
          <div className="row">
            <button onClick={() => onOpen("steps")}>Go to the steps</button>
            <button onClick={() => onOpen("yaml")}>Go to the YAML</button>
          </div>
        )}
        {pick}
        {git}
      </>
    );
  return (
    <>
      <div className="stack tight">
        <h2>{since ? "What changed since that version" : "What your changes do"}</h2>
        <p className="hint">{effects ? `Compared with ${since ?? "the saved version"}, on the same test data. This covers the records each step passes on, not how files are written or which records are rejected.` : running ? "The effect on records appears here once both versions are tested." : "The effect on records is known once both versions can be tested on the files you chose."}</p>
      </div>
      {pick}
      {effects && !effects.length && <p>Every step passes on the same records with this test data.</p>}
      {outputs.length > 0 && <p>What a real run writes can differ, because other fields or settings now apply to {list(outputs)}.</p>}
      {!effects && running && <Waiting says="Testing both versions" />}
      {!!effects?.length && <Effects effects={effects} edited={edited} readAt={readAt} onSelect={onSelect} />}
      <DiffLines before={before} after={after} />
      {children}
      {git}
    </>
  );
}
