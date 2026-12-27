// What correlation groups look like, and the views that are about them: what
// their failures cost, the groups at a step, and the lost ones in Rejected.
import { Fragment, useDeferredValue, useId, useState } from "react";
import type { ReactNode } from "react";
import type { Cell, Correlation, Group, Keyed, Listed, Listing, Loss, Row, Rows } from "./api";
import { FEW, at, costOf, fate, following, idOf, keyOf, losing, lost, records, sayFault, sayGroup, sayGroups, sayValues, values } from "./correlation";
import type { TheGroup } from "./correlation";
import type { Filter } from "./Details";
import { Value, Waiting } from "./Grid";
import type { Host, Opened } from "./host";
import { Counting } from "./motion";
import { Pager, Pick, Tabs } from "./parts";
import { useAnswer } from "./useRuns";
import { count, isDigits, show } from "./words";

/** The run that is asked about its groups. */
export type Asked = { host: Host; opened: Opened; trial: string; all: Correlation; gone: () => void };

/** Solid with a cross for what failed itself, hollow for what is held back with it. */
export const BadMark = () => (
  <svg aria-hidden="true" className="mark" width="14" height="14" viewBox="0 0 14 14">
    <rect className="failed" width="14" height="14" rx="3" />
    <path d="M4 4l6 6M10 4l-6 6" />
  </svg>
);
export const HeldMark = ({ says }: { says?: string }) => (
  <svg {...(says ? { role: "img", "aria-label": says } : { "aria-hidden": true })} className="mark" width="14" height="14" viewBox="0 0 14 14">
    <rect className="held" x="1" y="1" width="12" height="12" rx="2.5" />
  </svg>
);
export const KeyMark = () => (
  <svg aria-hidden="true" className="key-mark" width="9" height="14" viewBox="0 0 9 14">
    <path d="M7 1.5H3.5a2 2 0 0 0-2 2v7a2 2 0 0 0 2 2H7" />
  </svg>
);

/** The fields that make a group, which are marked wherever they are named. */
export const KeyFields = ({ fields }: { fields: string[] }) => (
  <>
    {fields.map((f, i) => (
      <Fragment key={f}>
        {i > 0 && (i === fields.length - 1 ? " and " : ", ")}
        <span className="keyed">{f}</span>
      </Fragment>
    ))}
  </>
);

/** The values of a group. Where groups of several sources meet, its source is
 * a part of the name, because equal values are still two groups. */
export function GroupTag({ group, several }: { group: Pick<Group, "source" | "values">; several: boolean }) {
  const tag = (
    <span className="gid">
      {values(group).map((v, i) => (
        <span key={i}>{v || <em>empty</em>}</span>
      ))}
    </span>
  );
  return several ? (
    <span className="own">
      <span className="src">{group.source}</span>
      {tag}
    </span>
  ) : (
    tag
  );
}

/** How many failed and how many they took along, as a part of the most there are. */
export function Cost({ failed, held, of }: { failed: number; held: number; of: number }) {
  if (!failed && !held) return <span className="cost" aria-hidden="true" />;
  return (
    <span className="cost" aria-hidden="true" style={{ width: `max(${(failed ? 5 : 0) + (held ? 9 : 0)}px, ${((failed + held) / Math.max(of, 1)) * 100}%)` }}>
      {failed > 0 && <i className="failed" style={{ flexGrow: failed }} />}
      {held > 0 && <i className="held" style={{ flexGrow: held }} />}
    </span>
  );
}

const lookOf = (r: Pick<Row, "failed" | "held">) => (r.failed ? "failed" : r.held ? "held" : "");

/** Marks and short text for the eye, and a sentence for those who do not see them. */
const Seen = ({ says, children }: { says: string; children: ReactNode }) => (
  <>
    <span className="visually-hidden">{says}</span>
    <span className="seen" aria-hidden="true">
      {children}
    </span>
  </>
);

/** One record each. */
function Cells({ rows, faint }: { rows: Row[]; faint?: (r: Row) => boolean }) {
  return (
    <span className="cells">
      {rows.map((r) => (
        <i key={r.id} className={`${lookOf(r)} ${faint?.(r) ? "faint" : ""}`}>
          {r.failed && (
            <svg aria-hidden="true" width="9" height="9" viewBox="0 0 9 9">
              <path d="M1.5 1.5l6 6M7.5 1.5l-6 6" />
            </svg>
          )}
          {count(r.from.number)}
        </i>
      ))}
    </span>
  );
}

const of = (r: Row, source: string): Listed | undefined => r.group && { ...r.group, source, also_in: [], first: r.id, cause: null };

/** Few records: every group of a source, with each of its records. */
function Map_({ asked, source, filters, picked, onPick }: { asked: Asked; source: Keyed; filters: Filter[]; picked?: string; onPick: (f: Filter) => void }) {
  const { host, opened, trial, all, gone } = asked;
  const ask = { rows: { stage: source.source, sort: null, offset: 0, limit: FEW } };
  const answer = useAnswer<Rows>(host, opened, trial, ask, [], gone);
  const some = useAnswer<Rows>(host, opened, filters.length ? trial : undefined, ask, filters.map((f) => f.clause), gone);
  const groups = new Map<string, { group: Listed; rows: Row[] }>();
  for (const r of answer.value?.rows ?? []) {
    const group = of(r, source.source);
    if (!group) continue;
    const id = idOf(group);
    const had = groups.get(id);
    if (had) had.rows.push(r);
    else groups.set(id, { group, rows: [r] });
  }
  const chosen = filters.length && some.current && some.value ? new Set(some.value.rows.map((r) => r.id)) : undefined;
  return (
    <ol className="group-map" aria-label={`Correlation groups of ${source.source}`}>
      {[...groups].map(([id, { group, rows }]) => {
        const next = following(group, source.fields, all.sources.length > 1);
        return (
          <li key={id}>
            <button className={group.failed ? "lost" : ""} aria-pressed={!!next && next.id === picked} onClick={() => next && onPick(next)}>
              <Seen says={sayGroup(group, source.fields)}>
                <Cells rows={rows} faint={chosen && ((r) => !chosen.has(r.id))} />
                <GroupTag group={group} several={false} />
              </Seen>
            </button>
          </li>
        );
      })}
    </ol>
  );
}

/** What failures cost, why, and the way to one group. */
export function Overview({ asked, filters, group, onPick, onLost }: { asked: Asked; filters: Filter[]; /** The group that is followed. */ group?: TheGroup; onPick: (f: Filter, step?: string) => void; /** Open the list of all lost groups. */ onLost: () => void }) {
  const { sources, causes } = asked.all;
  const picked = filters.length === 1 ? filters[0].id : undefined;
  const few = sources.reduce((n, s) => n + s.records, 0) <= FEW;
  const any = sources.some((s) => s.lost);
  const cause = causes.find((k) => losing(k).id === picked);
  return (
    <section className={`correlation ${few ? "" : "large"}`} aria-label="Correlation groups">
      {sources.map((s) => (
        <Fragment key={s.source}>
          <p className="says-groups">
            {sources.length > 1 && <span className="code">{s.source}</span>}{" "}
            <strong>
              {sayGroups(s.groups)} by <KeyFields fields={s.fields} />.
            </strong>{" "}
            <span>{lost(s)}</span>
          </p>
          {few && <Map_ asked={asked} source={s} filters={filters} picked={picked} onPick={onPick} />}
        </Fragment>
      ))}
      {!few && (any || group) && (
        <div className="halves">
          {group ? <One asked={asked} group={group} onPick={onPick} /> : <Causes causes={causes} several={sources.length > 1} picked={picked} onPick={onPick} />}
          <Finder asked={asked} cause={cause} picked={picked} onPick={onPick} onLost={onLost} />
        </div>
      )}
    </section>
  );
}

const SOME = 4;

/** A value that a failure was reported for. */
const Bad = ({ value }: { value: string }) => <span className="code bad-value">{value.trim() ? value : value ? "only spaces" : "empty"}</span>;

const commonly = (k: Loss, most: number) =>
  k.values.slice(0, most).map((v, i) => (
    <Fragment key={v.value}>
      {i > 0 && ", "}
      <Bad value={v.value} /> {k.distinct > 1 && <span>in {sayGroups(v.groups).replace("correlation ", "")}</span>}
    </Fragment>
  ));

/** Why groups are lost, the most costly reason first. */
function Causes({ causes, several, picked, onPick }: { causes: Loss[]; several: boolean; picked?: string; onPick: (f: Filter, step?: string) => void }) {
  const [every, setEvery] = useState(false);
  const most = Math.max(1, ...causes.map(costOf));
  return (
    <div className="stack tight">
      <h3>Why</h3>
      <ul className="causes">
        {(every ? causes : causes.slice(0, SOME)).map((k) => {
          const next = losing(k);
          return (
            <li key={next.id}>
              <button aria-pressed={next.id === picked} onClick={() => onPick(next, k.stage ?? undefined)}>
                <span>
                  <strong>{sayFault(k)}</strong>{" "}
                  <small>
                    at {at(k)}
                    {several && k.stage !== k.source && `, from ${k.source}`}
                  </small>
                </span>
                <Cost failed={k.failed} held={k.held} of={most} />
                <span className="took">
                  <span>
                    <BadMark />
                    <strong>
                      <Counting>{count(k.failed)}</Counting>
                    </strong>{" "}
                    failed
                  </span>
                  <span>
                    <HeldMark />
                    <strong>
                      <Counting>{count(k.held)}</Counting>
                    </strong>{" "}
                    held back
                  </span>
                  {k.values.length > 0 && (
                    <span className="common">
                      {k.distinct > 1 ? "mostly" : "always"} {commonly(k, 2)}
                    </span>
                  )}
                </span>
              </button>
            </li>
          );
        })}
      </ul>
      {causes.length > SOME && (
        <p>
          <button className="link" onClick={() => setEvery(!every)}>
            {every ? "Show fewer" : `Show ${count(causes.length - SOME)} more`}
          </button>
        </p>
      )}
    </div>
  );
}

/** No more than these are drawn one by one. */
const CELLS = 40;

/** The group that is followed. */
function One({ asked, group: { source, values: names }, onPick }: { asked: Asked; group: TheGroup; onPick: (f: Filter) => void }) {
  const { host, opened, trial, all, gone } = asked;
  const several = all.sources.length > 1;
  const clause = { stage: source.source, group: names };
  const rows = useAnswer<Rows>(host, opened, trial, { rows: { stage: source.source, sort: null, offset: 0, limit: CELLS } }, [clause], gone);
  const named = useAnswer<Listing>(host, opened, trial, { correlation: { find: names.join(" "), offset: 0, limit: 20 } }, [], gone);
  const exact = (named.current && named.value?.rows.filter((g) => !g.alone && values(g).join("\0") === names.join("\0"))) || [];
  const group = exact.find((g) => g.source === source.source);
  // Another source has one of the same name only if it goes by the same fields.
  const twins = exact.filter((g) => g.source !== source.source && keyOf(all, g.source)?.fields.join("\0") === source.fields.join("\0"));
  const fault = group?.cause;
  return (
    <div className="stack tight">
      <h3 className="the-group">
        <GroupTag group={{ source: source.source, values: names }} several={several} />{" "}
        {group && (
          <span>
            {records(group.size)} with this <KeyFields fields={source.fields} />
          </span>
        )}
      </h3>
      {group && group.size > CELLS ? <Cost failed={group.failed} held={group.held} of={group.size} /> : rows.value && <Cells rows={rows.value.rows} />}
      {group && (
        <p>
          {fault ? (
            <>
              Record {count(fault.row)}
              {fault.origin && fault.origin !== source.source ? ` of ${fault.origin}` : ""} failed at {at(fault)}: {sayFault(fault)}
              {fault.value && (
                <>
                  {" "}
                  (<Bad value={fault.value} />)
                </>
              )}
              .{group.failed > 1 && ` ${group.failed === 2 ? "One other record" : `${count(group.failed - 1)} other records`} failed too.`}
              {group.held > 0 && ` The other ${group.held === 1 ? "one is" : `${count(group.held)} are`} held back for it.`}
            </>
          ) : (
            "None of its records failed, so none is held back."
          )}
        </p>
      )}
      {twins.map((t) => {
        const next = following(t, keyOf(all, t.source)!.fields, several);
        return (
          <div key={t.source} className="twin">
            <p>
              <GroupTag group={t} several /> is a correlation group of its own.{group?.failed ? (t.failed ? " It failed by itself." : ` Nothing in ${source.source} holds it back.`) : ""}
            </p>
            {next && (
              <button className="link" onClick={() => onPick(next)}>
                Follow it instead
              </button>
            )}
          </div>
        );
      })}
    </div>
  );
}

/** One group by its values, or those that cost the most. */
function Finder({ asked, cause, picked, onPick, onLost }: { asked: Asked; /** Only those lost for this. */ cause?: Loss; picked?: string; onPick: (f: Filter) => void; onLost: () => void }) {
  const { host, opened, trial, all, gone } = asked;
  const id = useId();
  const several = all.sources.length > 1;
  const [text, setText] = useState("");
  const find = useDeferredValue(text.trim());
  const answer = useAnswer<Listing>(host, opened, trial, { correlation: { ...(find ? { find } : { lost: true, sort: "held", cause: cause?.id, source: cause?.source }), offset: 0, limit: SOME } }, [], gone);
  const found = answer.value;
  return (
    <div className="stack tight finder">
      <h3>
        <label htmlFor={id}>Find a correlation group</label>
      </h3>
      <input id={id} type="search" className="code" autoComplete="off" spellCheck={false} placeholder={[...new Set(all.sources.map((s) => s.fields.join(" ")))].join(" or ")} value={text} onChange={(e) => setText(e.target.value)} />
      {found && (
        <>
          <p className="hint" role={find ? "status" : undefined}>
            {!find ? "The largest losses" : found.total ? `${sayGroups(found.total)} with ${find}` : `No correlation group has ${find}.`}
          </p>
          <ul className="group-hits">
            {found.rows.map((g) => {
              const fields = keyOf(all, g.source)?.fields ?? [];
              const next = following(g, fields, several);
              return (
                <li key={idOf(g)}>
                  <button aria-pressed={!!next && next.id === picked} onClick={() => next && onPick(next)}>
                    <Seen says={sayGroup(g, fields)}>
                      <GroupTag group={g} several={several} />
                      <Cost failed={g.failed} held={g.held} of={g.size} />
                      <span>{fate(g)}</span>
                    </Seen>
                  </button>
                </li>
              );
            })}
          </ul>
          {!find && found.total > SOME && (
            <p>
              <button className="link" onClick={onLost}>
                All {count(found.total)} lost correlation groups{cause ? " with this reason" : ""}
              </button>
            </p>
          )}
        </>
      )}
    </div>
  );
}

const PAGE = 25;

/** The groups that have a record at a step. */
export function GroupsAt({ asked, stage, meet, filters, onPick }: { asked: Asked; stage: string; /** Those of several sources can be here. */ meet: boolean; filters: Filter[]; onPick: (f: Filter) => void }) {
  const { host, opened, trial, all, gone } = asked;
  const several = all.sources.length > 1;
  const any = all.sources.some((s) => s.lost);
  const [every, setEvery] = useState(!any);
  const [text, setText] = useState("");
  const find = useDeferredValue(text.trim());
  const [page, setPage] = useState(0);
  const answer = useAnswer<Listing>(host, opened, trial, { correlation: { stage, find, lost: !every, sort: every ? "value" : "held", offset: page * PAGE, limit: PAGE } }, [], gone);
  const picked = filters.length === 1 ? filters[0].id : undefined;
  if (!answer.value) return answer.current ? <NotLoaded gone={gone} /> : <Waiting says="Loading the correlation groups" />;
  const { rows, total } = answer.value;
  return (
    <>
      <h2>
        {every ? sayGroups(total) : `${count(total)} lost correlation ${total === 1 ? "group" : "groups"}`} at {stage}
      </h2>
      <div className="row">
        {any && (
          <Tabs
            label="Which correlation groups"
            value={every ? "all" : "lost"}
            onChange={(v) => {
              setEvery(v === "all");
              setPage(0);
            }}
            options={[
              ["lost", "Lost"],
              ["all", "All"],
            ]}
          />
        )}
        <label className="row">
          Find
          <input type="search" className="code" autoComplete="off" spellCheck={false} value={text} onChange={(e) => (setText(e.target.value), setPage(0))} />
        </label>
      </div>
      {rows.length > 0 ? (
        <div className={`table ${answer.current ? "" : "stale"}`} tabIndex={0} role="region" aria-label={`Correlation groups at ${stage}`}>
          <table className="groups-here">
            <thead>
              <tr>
                <th scope="col">correlation group</th>
                <th scope="col" className="digits">
                  records here
                </th>
                <th scope="col">what happened</th>
                <th scope="col">why</th>
              </tr>
            </thead>
            <tbody>
              {rows.map((g) => {
                const fields = keyOf(all, g.source)?.fields ?? [];
                const next = following(g, fields, several);
                return (
                  <tr key={idOf(g)}>
                    <td>
                      <button className="to-group" aria-pressed={!!next && next.id === picked} onClick={() => next && onPick(next)}>
                        <Seen says={`Follow ${sayGroup(g, fields)}`}>
                          <GroupTag group={g} several={meet} />
                        </Seen>
                      </button>
                    </td>
                    <td className="digits">{g.here !== undefined && g.here < g.size ? `${count(g.here)} of ${count(g.size)}` : count(g.size)}</td>
                    <td className="why">
                      {g.failed ? <BadMark /> : g.held ? <HeldMark /> : null}
                      {fate(g)}
                    </td>
                    <td className="why">{g.cause && `${at(g.cause)}: ${sayFault(g.cause)}`}</td>
                  </tr>
                );
              })}
            </tbody>
          </table>
        </div>
      ) : (
        <p className="hint">{find ? `No ${every ? "" : "lost "}correlation group here has ${find}.` : "No correlation group is lost here."}</p>
      )}
      <Pager at={page} size={PAGE} total={total} onPage={setPage} />
    </>
  );
}

const NotLoaded = ({ gone }: { gone: () => void }) => (
  <p className="problem-text">
    The correlation groups could not be loaded.{" "}
    <button className="link" onClick={gone}>
      Test again
    </button>
  </p>
);

const ORDERS = [
  ["held", "Largest loss first"],
  ["value", "In order of the key"],
  ["failed", "Most failures first"],
] as const;

/** Every lost group, which opens to its records. */
export function LostGroups({ asked, start, children, onFollow }: { asked: Asked; /** What was chosen in the other views. */ start?: Filter; /** What a real run does with these records. */ children: ReactNode; onFollow: (f: Filter, step?: string) => void }) {
  const { host, opened, trial, all, gone } = asked;
  const losers = all.sources.filter((s) => s.lost);
  const several = all.sources.length > 1;
  const wanted = all.causes.find((k) => start && losing(k).id === start.id);
  const [source, setSource] = useState(wanted?.source ?? "");
  const [cause, setCause] = useState(wanted?.id);
  const [sort, setSort] = useState<(typeof ORDERS)[number][0]>("held");
  const [text, setText] = useState("");
  const find = useDeferredValue(text.trim());
  const [page, setPage] = useState(0);
  const [open, setOpen] = useState<string[]>([]);
  const answer = useAnswer<Listing>(host, opened, trial, { correlation: { lost: true, ...(source && { source }), ...(cause !== undefined && { cause }), find, sort, offset: page * PAGE, limit: PAGE } }, [], gone);
  const sum = (of: "lost" | "failed" | "held") => losers.reduce((n, s) => n + s[of], 0);
  const [groups, failed, held] = [sum("lost"), sum("failed"), sum("held")];
  // One reason can cost groups of several sources.
  const reasons = [...new Map(all.causes.filter((k) => !source || k.source === source).map((k) => [k.id, k])).values()];
  const lostFor = (id: number) => all.causes.filter((k) => k.id === id && (!source || k.source === source)).reduce((n, k) => n + k.groups, 0);
  const only = cause === undefined ? undefined : reasons.find((k) => k.id === cause);
  const list = answer.value;
  return (
    <>
      <div className="stack tight">
        <h2>
          {sayGroups(groups)} lost: {records(failed)} failed{held > 0 && `, and ${count(held)} more ${held === 1 ? "is" : "are"} held back`}
        </h2>
        {children}
      </div>
      {groups > 5 && (
        <div className="lost-tools">
          {losers.length > 1 && <Pick label="Source" value={source} options={[["", "All sources"], ...losers.map((s): [string, string] => [s.source, `${s.source} (${count(s.lost)})`])]} onChange={(v) => (setSource(v), setCause(undefined), setPage(0))} />}
          {reasons.length > 1 && (
            <Pick
              label="Reason"
              value={cause === undefined ? "" : String(cause)}
              options={[["", "All reasons"], ...reasons.map((k): [string, string] => [String(k.id), `${at(k)}: ${sayFault(k)} (${count(lostFor(k.id))})`])]}
              onChange={(v) => (setCause(v ? Number(v) : undefined), setPage(0))}
            />
          )}
          <Pick label="Order" value={sort} options={ORDERS} onChange={(v) => (setSort(v as typeof sort), setPage(0))} />
          <label>
            Find <input type="search" className="code" autoComplete="off" spellCheck={false} value={text} onChange={(e) => (setText(e.target.value), setPage(0))} />
          </label>
        </div>
      )}
      {only && only.values.length > 0 && (
        <p>
          {only.field ? <span className="code">{only.field}</span> : "The value"} was {commonly(only, 4)}
          {only.distinct > 4 && ` and ${count(only.distinct - 4)} other ${only.distinct === 5 ? "value" : "values"}`}.
        </p>
      )}
      {!list ? (
        answer.current ? <NotLoaded gone={gone} /> : <Waiting says="Loading the correlation groups" />
      ) : list.total ? (
        <ol className={`lost-groups ${answer.current ? "" : "stale"}`}>
          {list.rows.map((g) => {
            const id = idOf(g);
            const on = open.includes(id) || list.total === 1;
            return (
              <li key={id}>
                <button aria-expanded={on} onClick={() => setOpen(on ? open.filter((o) => o !== id) : [...open, id])}>
                  <svg className="turn" aria-hidden="true" width="10" height="10" viewBox="0 0 10 10">
                    <path d="M3 1l4 4-4 4" />
                  </svg>
                  <GroupTag group={g} several={several} />
                  <Cost failed={g.failed} held={g.held} of={g.size} />
                  <span className="because">
                    {g.cause && (
                      <>
                        {sayFault(g.cause)} in record {count(g.cause.row)}
                        {g.cause.value && (
                          <>
                            {" "}
                            (<Bad value={g.cause.value} />)
                          </>
                        )}
                      </>
                    )}
                  </span>
                  <span className="taken">{fate(g)}</span>
                </button>
                {on && <LostOne asked={asked} group={g} onFollow={onFollow} />}
              </li>
            );
          })}
        </ol>
      ) : (
        <p className="hint">No lost correlation group has {find}.</p>
      )}
      {list && <Pager at={page} size={PAGE} total={list.total} onPage={setPage} />}
    </>
  );
}

/** The records of a lost group, those that failed first. */
function LostOne({ asked, group, onFollow }: { asked: Asked; group: Listed; onFollow: (f: Filter, step?: string) => void }) {
  const { host, opened, trial, all, gone } = asked;
  const fields = keyOf(all, group.source)?.fields ?? [];
  const next = following(group, fields, all.sources.length > 1);
  const answer = useAnswer<Rows>(host, opened, next && trial, { rows: { stage: group.source, sort: null, offset: 0, limit: CELLS } }, next ? [next.clause] : [], gone);
  if (!answer.value || !next) return answer.current && next ? <NotLoaded gone={gone} /> : <Waiting says="Loading the records" />;
  const { rows, total } = answer.value;
  const places = answer.value.fields.map((name, i) => ({ name, i })).filter((f) => !fields.includes(f.name));
  const sorted = [...rows.filter((r) => r.failed), ...rows.filter((r) => !r.failed)];
  const culprit = (r: Row, name: string, cell: Cell) => !!r.failed && r.failed.field === name && (!r.failed.value || show(cell) === r.failed.value);
  return (
    <div className="stack tight opened">
      <div className="table" tabIndex={0} role="region" aria-label={`Records of ${sayValues(group)}`}>
        <table>
          <thead>
            <tr>
              <th scope="col" className="digits">
                #
              </th>
              <th scope="col">what happened</th>
              {places.map((f) => (
                <th key={f.name} scope="col">
                  {f.name}
                </th>
              ))}
            </tr>
          </thead>
          <tbody>
            {sorted.map((r) => (
              <tr key={r.id} className={lookOf(r)}>
                <td className="digits">{count(r.from.number)}</td>
                <td className="why">
                  {r.failed ? <BadMark /> : r.held ? <HeldMark /> : null}
                  {r.failed ? `${at(r.failed)}: ${sayFault(r.failed)}` : r.held ? "held back" : ""}
                </td>
                {places.map((f) => (
                  <td key={f.name} className={`${isDigits(r.cells[f.i]) ? "digits" : ""} ${culprit(r, f.name, r.cells[f.i]) ? "cause" : ""}`}>
                    <Value cell={r.cells[f.i]} />
                  </td>
                ))}
              </tr>
            ))}
          </tbody>
        </table>
      </div>
      {total > rows.length && <p className="hint">And {records(total - rows.length)} more.</p>}
      <p>
        <button className="link" onClick={() => onFollow(next, group.cause?.stage ?? undefined)}>
          {group.alone ? "Follow this record through every step" : "Follow this correlation group through every step"}
        </button>
      </p>
    </div>
  );
}

/** How many groups there are of each size, and how many of those are lost. */
export function Sizes({ source }: { source: Keyed }) {
  const most = Math.max(1, ...source.sizes.map((s) => s.groups));
  return (
    <table className="sizes">
      <caption>Correlation groups by size</caption>
      <thead>
        <tr>
          <th scope="col">records</th>
          <th aria-hidden="true" />
          <th scope="col">groups</th>
          <th scope="col">lost</th>
        </tr>
      </thead>
      <tbody>
        {source.sizes.map((s) => (
          <tr key={s.size}>
            <th scope="row">{s.more ? `${count(s.size)} or more` : count(s.size)}</th>
            <td aria-hidden="true">
              <span className="cost" style={{ width: `max(4px, ${(s.groups / most) * 100}%)` }}>
                {s.groups > s.lost && <i style={{ flexGrow: s.groups - s.lost }} />}
                {s.lost > 0 && <i className="held" style={{ flexGrow: s.lost }} />}
              </span>
            </td>
            <td>{count(s.groups)}</td>
            <td>{s.lost ? count(s.lost) : "–"}</td>
          </tr>
        ))}
      </tbody>
    </table>
  );
}
