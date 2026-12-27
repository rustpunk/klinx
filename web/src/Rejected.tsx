// Every record a run would not carry through: the ones that failed, as the
// engine lists them, and the ones held back by the pipeline's own rules.
import { Fragment, useState } from "react";
import { LostGroups } from "./Correlation";
import type { Asked } from "./Correlation";
import type { Counted, Errors, Outcome, Totals } from "./api";
import type { Filter } from "./Details";
import type { Edit } from "./edits";
import { onError } from "./edits";
import { Cross, Value, Waiting } from "./Grid";
import type { Host, Opened } from "./host";
import { LookInside } from "./Inside";
import { Entry, Line, Pager, Pick } from "./parts";
import type { Pipeline, Stage } from "./pipeline";
import { useAnswer } from "./useRuns";
import { again, answered, count, does, doubt, fails, isDigits, list, namesFile, place, reason, rejection, sayRoute, show } from "./words";
import { at, stated, string } from "./yaml";

type Props = {
  host: Host;
  opened: Opened;
  pipeline: Pipeline;
  text: string;
  /** The run whose errors are listed. It can be one that has no totals. */
  trial?: string;
  totals?: Totals;
  editable: boolean;
  /** The correlation groups of the run, where it has some. */
  groups?: Asked;
  /** The one choice that applies in the other views. */
  chosen?: Filter;
  /** Show a correlation group at every step. */
  onGroup: (filter: Filter, step?: string) => void;
  stale: boolean;
  following: boolean;
  gone: () => void;
  onFilter: (filter: Filter) => void;
  onStage: (stage: string) => void;
  /** Open the shared steps of a call at one of them. */
  onInside: (calls: string[], step: string) => void;
  onEdit: (next: Edit) => void;
};

const file = (path: string) => path.split(/[/\\]/).filter(Boolean).at(-1) ?? path;
const records = (n: number) => `${count(n)} ${n === 1 ? "record" : "records"}`;

export function Rejected(props: Props) {
  const { pipeline, trial, totals, following, stale, groups, chosen, onGroup } = props;
  const lost = groups?.all.sources.some((s) => s.lost);
  const apart = pipeline.stages.some((s) => s.kind === "source" && !groups?.all.sources.some((k) => k.source === s.name));
  const unapplied = pipeline.stages.flatMap((s) => {
    const checks = at(s.config, "validations");
    return checks?.kind === "seq" && checks.items.length ? [{ stage: s.name, checks: checks.items.length }] : [];
  });
  return (
    <>
      {following && <p className="hint">This covers every record in the test, not only the ones you are following.</p>}
      {lost ? (
        <>
          <LostGroups key={`lost ${trial}`} asked={groups!} start={chosen} onFollow={onGroup}>
            <Listing {...props} />
          </LostGroups>
          {/* Other sources can have failures too, which are told only there. */}
          <details className="every-error" open={apart}>
            <summary>Every error as Clinker lists it</summary>
            <div className="stack">
              <ErrorList {...props} key={trial} />
            </div>
          </details>
        </>
      ) : (
        <ErrorList {...props} key={trial} />
      )}
      <Handling {...props} />
      {totals && <Rules {...props} totals={totals} dim={stale} />}
      {unapplied.map(({ stage, checks }) => (
        <div className="notice" key={stage}>
          <span>
            <strong>{checks === 1 ? "The check" : `The ${count(checks)} checks`} under validations in {stage} {checks === 1 ? "does" : "do"} not run yet.</strong> Clinker accepts {checks === 1 ? "it" : "them"} but does not apply {checks === 1 ? "it" : "them"}, so records that break {checks === 1 ? "it" : "them"} are neither rejected nor listed. A filter or a split does the same job today.
          </span>
        </div>
      ))}
    </>
  );
}

/** Where a real run would list what was lost. */
function Listing({ host, opened, trial, gone }: Props) {
  const { value } = useAnswer<Errors>(host, opened, trial, { errors: { kind: null, offset: 0, limit: SIZE } }, [], gone);
  if (!value) return null;
  const named = value.files.filter((f) => f.path && f.rows);
  return (
    <p className="hint">
      A record that fails takes its whole correlation group along.{" "}
      {named.length > 0 ? `${value.varies ? "This test listed" : "A real run would list"} ${list(named.map((f) => `${count(f.rows)} in ${file(f.path!)}`))}.` : "No file is named for them, so a real run would not list them."}
    </p>
  );
}

/** The most errors on one page. */
const SIZE = 50;

function ErrorList({ host, opened, pipeline, trial, gone, onFilter, onInside, stale }: Props) {
  const [kind, setKind] = useState<number | null>(null);
  const [from, setFrom] = useState(0);
  const [read, setRead] = useState<number>();
  const page = from / SIZE;
  const answer = useAnswer<Errors>(host, opened, trial, { errors: { kind, offset: from, limit: SIZE } }, [], gone);
  const data = answer.value;
  const stops = strategy(pipeline) === "fail_fast";
  if (!trial) return <Heading title="Errors">Errors appear here after a test run.</Heading>;
  if (!data)
    return answer.current ? (
      <Heading title="Errors">
        The errors could not be loaded.{" "}
        <button className="link" onClick={gone}>
          Test again
        </button>
      </Heading>
    ) : (
      <>
        <h2>Errors</h2>
        <Waiting says="Loading the errors" />
      </>
    );
  const choose = (id: number) => {
    setKind(kind === id ? null : id);
    setFrom(0);
  };
  const along = data.all - data.own;
  const named = data.files.filter((f) => f.path && f.rows);
  const unlisted = data.files.filter((f) => !f.path).reduce((n, f) => n + f.rows, 0);
  const sources = new Set(data.rows.map((r) => r.origin)).size > 1 || pipeline.stages.filter((s) => s.kind === "source").length > 1;
  // One way in for each step that rejected something in there.
  const within = data.kinds.filter((k, i) => k.stage !== null && k.inside.length && (kind === null || kind === k.id) && data.kinds.findIndex((o) => place(o.stage, o.inside) === place(k.stage, k.inside)) === i);
  const mixed = kind === null && data.kinds.length > 1;
  // A value that stands in the field it was meant for is marked there. Others,
  // such as one that was worked out on the way, need a column of their own.
  const stands = (r: Errors["rows"][number]) => !!r.value && data.fields.some((f, i) => f === r.field && show(r.cells[i]) === r.value);
  const values = data.rows.some((r) => r.value && !stands(r));
  const wide = 2 + [sources, mixed, values].filter(Boolean).length + data.fields.length;
  const reads = (name: string | null) => pipeline.stages.some((s) => s.name === name && s.kind === "source");
  if (!data.all)
    return (
      <Heading title={data.failure ? "No errors listed" : "No errors"}>
        {data.failure
          ? `${stops ? "This pipeline stops at the first record that fails, so it lists no errors." : `${fails(data.varies)} before it lists any record.`} ${reason(data.failure)}`
          : "No record failed with this test data."}{" "}
        {again(data.varies)}
      </Heading>
    );
  return (
    <>
      <Heading title={`${count(data.all)} ${data.all === 1 ? "error" : "errors"}`}>
        {data.failure && `${fails(data.varies)}, so it would finish no output and no errors file. ${reason(data.failure)} `}
        {!data.failure && named.length > 0 && `${data.varies ? "This test listed" : "A real run would list"} ${list(named.map((f) => `${count(f.rows)} in ${file(f.path!)}`))}. `}
        {!data.failure && unlisted > 0 && `${named.length ? count(unlisted) : unlisted === 1 ? "It" : "They"} would be left out without being listed, because no file is named for ${unlisted === 1 ? "it" : "them"}. `}
        {along > 0 && `${count(along)} did not fail but ${along === 1 ? "is" : "are"} rejected along with a record that did. `}
        {again(data.varies)}
      </Heading>
      <div className="entries kinds">
        {data.kinds.map((k) => (
          <button key={k.id} aria-pressed={kind === k.id} onClick={() => choose(k.id)}>
            <strong className="amount">{count(k.count)}</strong>{" "}
            <span className="grow">
              <strong className="code">{place(k.stage, k.inside)}</strong> <span>{sayKind(k, reads(k.stage))}</span>
            </span>
          </button>
        ))}
      </div>
      {within.map((k) => (
        <p key={k.id} className="row">
          <LookInside name={[k.stage, ...k.inside.slice(0, -1)].join(" › ")} onOpen={() => onInside([k.stage!, ...k.inside.slice(0, -1)], k.inside.at(-1)!)} />
        </p>
      ))}
      {data.rows.some((r) => r.reason === "aggregate_finalize") && (
        <p className="hint">When a total cannot be worked out, Clinker does not say for which group. The record listed for it can belong to another group, and other groups can be missing as well.</p>
      )}
      <div className={`table errors ${stale || !answer.current ? "stale" : ""}`} tabIndex={0} role="region" aria-label="Records with errors">
        <table>
          <thead>
            <tr>
              {sources && <th scope="col">read from</th>}
              <th scope="col" className="digits">
                record
              </th>
              {mixed && <th scope="col">what went wrong</th>}
              {values && <th scope="col">bad value</th>}
              {data.fields.map((f) => (
                <th key={f} scope="col">
                  {f}
                </th>
              ))}
              <th scope="col">message from Clinker</th>
            </tr>
          </thead>
          <tbody>
            {data.rows.map((r) => (
              <Fragment key={r.id}>
                <tr className={r.own ? "" : "ended"}>
                  {sources && <td>{r.origin}</td>}
                  <td className="digits">
                    {r.at ? (
                      <button
                        className="link"
                        aria-label={`Follow record ${r.row} of ${r.origin}`}
                        onClick={() =>
                          onFilter({
                            id: `${r.at!.stage} #${r.at!.record}`,
                            label: `${r.origin}: record ${count(r.row)}`,
                            clause: { stage: r.at!.stage, record: r.at!.record },
                          })
                        }
                      >
                        {r.row}
                      </button>
                    ) : (
                      r.row
                    )}
                  </td>
                  {mixed && (
                    <td className="why">
                      {place(r.stage, r.inside)}: {sayKind(r, !!r.value)}
                    </td>
                  )}
                  {values && <td className={r.value ? "" : "quiet"}>{stands(r) ? "–" : r.value || "–"}</td>}
                  {r.cells.map((c, i) => (
                    <td key={i} className={isDigits(c) ? "digits" : ""}>
                      {typeof c === "object" && c && "missing" in c ? (
                        "–"
                      ) : stands(r) && data.fields[i] === r.field ? (
                        <mark>
                          <Cross says="Bad value" />
                          <Value cell={c} />
                        </mark>
                      ) : (
                        <Value cell={c} />
                      )}
                    </td>
                  ))}
                  <td className="message">
                    {r.detail && (
                      <button className="link" aria-expanded={read === r.id} onClick={() => setRead(read === r.id ? undefined : r.id)}>
                        {read === r.id ? "Hide the message" : "Read the message"}
                      </button>
                    )}
                  </td>
                </tr>
                {read === r.id && (
                  <tr className="full">
                    <td colSpan={wide}>
                      <p>{r.detail}</p>
                    </td>
                  </tr>
                )}
              </Fragment>
            ))}
          </tbody>
        </table>
      </div>
      <Pager at={page} size={SIZE} total={data.total} onPage={(p) => setFrom(p * SIZE)} />
    </>
  );
}

function Heading({ title, children }: { title: string; children: React.ReactNode }) {
  return (
    <div className="stack tight">
      <h2>{title}</h2>
      <p className="hint">{children}</p>
    </div>
  );
}

const sayKind = (k: { reason: string; field: string; own: boolean }, converted: boolean) =>
  k.own || k.reason === "correlated" || k.reason === "document_rejected" ? rejection(k.reason, k.field, converted) : "was used by a record that failed";

const strategy = (pipeline: Pipeline) => stated(pipeline.root, "fail_fast", "error_handling", "strategy");

/** What the pipeline does with a record that fails. */
function Handling({ pipeline, text, editable, onEdit }: Props) {
  const now = strategy(pipeline);
  const path = stated(pipeline.root, "", "error_handling", "dlq", "path");
  if (!editable) return null;
  return (
    <div className="handling">
      <Line label="When a record fails">
        <Pick
          label="When a record fails"
          value={now}
          options={[
            ["continue", "Leave it out and carry on"],
            ["fail_fast", "Stop the run"],
          ]}
          onChange={(v) => onEdit(onError(text, pipeline.root, "strategy", v))}
        />
      </Line>
      {now === "continue" && (
        <Line label="List it in">
          {path === undefined ? (
            <span className="hint">Set in the YAML</span>
          ) : (
            <Entry
              label="File that lists errors"
              code
              value={path}
              placeholder="./output/errors.csv"
              check={(v) => (namesFile(v) ? undefined : "Name a file, not only a folder.")}
              onApply={(v) => onEdit(onError(text, pipeline.root, "path", v.trim()))}
            />
          )}
        </Line>
      )}
    </div>
  );
}

function Rules({ pipeline, totals, onFilter, onStage, dim }: Props & { totals: Totals; dim: boolean }) {
  const counted = new Map(totals.stages.map((s) => [s.name, s]));
  const held: { stage: Stage; outcome: Outcome }[] = [];
  const splits: { stage: Stage; counted: Counted }[] = [];
  const missed: { stage: Stage; outcome: Outcome }[] = [];
  const unknown: string[] = [];
  const unsaid: { stage: Stage; outcome: Outcome; among: string[] }[] = [];
  for (const stage of pipeline.stages) {
    const c = counted.get(stage.name);
    if (!c) continue;
    for (const outcome of c.outcomes) if (outcome.kind === "unmatched" && outcome.total) missed.push({ stage, outcome });
    if (c.unsaid) for (const outcome of c.outcomes) if (outcome.kind === "passed" && outcome.total) unsaid.push({ stage, outcome, among: c.inputs.filter((i) => i.lookup).map((i) => i.stage) });
    if (stage.kind === "route") splits.push({ stage, counted: c });
    for (const outcome of c.outcomes)
      if (outcome.total && (outcome.kind === "left_out" || (stage.kind === "cull" && outcome.kind === "to"))) held.push({ stage, outcome });
    const rule = c.selects || (stage.kind === "combine" && ["skip", undefined].includes(stated(stage.node, "null_fields", "config", "on_miss")));
    // A step that was not finished lists no records, also where it removes some.
    const stopped = stage.kind === "cull" && totals.failure && !c.outcomes.some((o) => o.total);
    // The engine groups what a filter keeps, without saying what it left out.
    const inside = stage.kind === "aggregate" && rule;
    if (inside || stopped || (rule && (!c.traced || !c.seen || totals.failure))) unknown.push(stage.name);
  }
  // Steps that were not reached say nothing about the rules in them.
  const short = !!totals.failure && pipeline.stages.some((s) => !counted.has(s.name));
  const unsure = [...held, ...missed, ...splits].map((h) => counted.get(h.stage.name)!).find((c) => c.varies || c.by_time || !c.seen);
  const total = held.reduce((n, h) => n + h.outcome.total, 0);
  if (!held.length && !splits.length && !missed.length && !unsaid.length && !unknown.length) return null;
  const follow = (stage: Stage, o: Outcome, label: string) => onFilter({ id: `${stage.name} ${o.key}`, label, clause: { stage: stage.name, outcome: o.key } });
  const goes = (stage: Stage, port?: string) => {
    const readers = pipeline.stages.filter((s) => s.inputs.some((i) => i.stage === stage.name && i.port === port));
    if (!port || !readers.length) return "Not passed on.";
    const names = readers.map((s) => (s.kind === "sink" ? file(string(s.config, "path") ?? s.name) : s.name));
    return readers.every((s) => s.kind === "sink") ? `Written to ${list(names)}.` : `Passed to ${list(names)}.`;
  };
  return (
    <div className={`stack rules ${dim ? "stale" : ""}`}>
      <Heading title={total ? `${records(total)} held back by rules` : unknown.length || totals.failure ? "Held back by rules" : "No records held back by rules"}>
        {total || unknown.length
          ? "These did not fail. The pipeline's own rules left them out, so they are not in the errors file."
          : short
          ? "The run stopped before these could be counted."
          : `No rule of this pipeline left a record out${totals.failure ? " before the run stopped" : ""}.`}
      </Heading>
      {unsure && <p className="hint">{doubt(unsure)}</p>}
      {held.length > 0 && (
        <ul className="entries">
          {held.map(({ stage, outcome }) => (
            <li key={`${stage.name} ${outcome.key}`}>
              <strong className="amount" aria-hidden="true">{count(outcome.total)}</strong>
              <span className="grow">
                <strong className="code">{stage.name}</strong> {why(stage, outcome, pipeline)} <span className="hint">{goes(stage, outcome.port)}</span>
              </span>
              <span className="row">
                <button className="link" onClick={() => follow(stage, outcome, `held back by ${stage.name}`)}>
                  Show {records(outcome.total)}
                </button>
                <button className="link" onClick={() => onStage(stage.name)}>
                  Change the rule
                </button>
              </span>
            </li>
          ))}
        </ul>
      )}
      {missed.length > 0 && (
        <div className="stack tight">
          <h3>Went on without a match</h3>
          <ul className="entries">
            {missed.map(({ stage, outcome }) => (
              <li key={`${stage.name} ${outcome.key}`}>
                <strong className="amount" aria-hidden="true">{count(outcome.total)}</strong>
                <span className="grow">
                  <strong className="code">{stage.name}</strong> found nothing for {outcome.total === 1 ? "it" : "them"}. <span className="hint">{totals.failure ? (outcome.total === 1 ? "It would go" : "They would go") : outcome.total === 1 ? "It goes" : "They go"} on without the looked-up values.</span>
                </span>
                <span className="row">
                  <button className="link" onClick={() => follow(stage, outcome, `no match at ${stage.name}`)}>
                    Show {records(outcome.total)}
                  </button>
                  <button className="link" onClick={() => onStage(stage.name)}>
                    Change what happens
                  </button>
                </span>
              </li>
            ))}
          </ul>
        </div>
      )}
      {unsaid.length > 0 && (
        <div className="stack tight">
          <h3>Can have gone on without a match</h3>
          <ul className="entries">
            {unsaid.map(({ stage, outcome, among }) => (
              <li key={stage.name}>
                <strong className="amount" aria-hidden="true">?</strong>
                <span className="grow">
                  <strong className="code">{stage.name}</strong> looks in {list(among)}. Clinker does not say which records found nothing in the last one it searched. <span className="hint">{outcome.total === 1 ? "The record that went on can be one of them." : `Any of the ${count(outcome.total)} that went on can be one of them.`}</span>
                </span>
                <span className="row">
                  <button className="link" onClick={() => follow(stage, outcome, `went on from ${stage.name}`)}>
                    Show {records(outcome.total)}
                  </button>
                  <button className="link" onClick={() => onStage(stage.name)}>
                    Change what happens
                  </button>
                </span>
              </li>
            ))}
          </ul>
        </div>
      )}
      {unknown.length > 0 && (
        <p>
          What {list(unknown)} left out could not be counted{totals.failure ? ", because this run fails" : ""}.
        </p>
      )}
      {splits.map(({ stage, counted: c }) => (
        <div className="stack tight" key={stage.name}>
          <h3>
            Where <span className="code">{stage.name}</span> sent records
          </h3>
          <ul className="entries">
            {c.outcomes
              .filter((o) => o.kind === "to")
              .map((o) => (
                <li key={o.key}>
                  <strong className="amount" aria-hidden="true">{totals.failure && !o.total && !answered(c) ? "–" : count(o.total)}</strong>
                  <span className="grow">
                    <strong className="code">{o.port}</strong>: {sayRoute(stage, o.port!)}. <span className="hint">{goes(stage, o.port)}</span>
                  </span>
                  {o.total ? (
                    <button className="link" onClick={() => follow(stage, o, `${stage.name}: to ${o.port}`)}>
                      Show {records(o.total)}
                    </button>
                  ) : (
                    <span className="hint">{totals.failure && !answered(c) ? "Not known, because this run fails" : "No records"}</span>
                  )}
                </li>
              ))}
          </ul>
        </div>
      ))}
    </div>
  );
}

function why(stage: Stage, o: Outcome, pipeline: Pipeline) {
  if (o.reason === "repeat") return "leaves out repeats.";
  if (o.reason === "no_match") return "leaves out records without a match.";
  if (o.reason === "unsorted") return "leaves out records without a value to sort by.";
  if (stage.kind === "combine") return o.reason === "filter" ? "leaves out records that do not fit its filter." : "leaves out records without a match, or that do not fit its own rules.";
  if (o.reason === "unstated") return "leaves out records by its own rules.";
  const says = does(stage, pipeline);
  if (o.reason === "filter" && !says.startsWith("Keeps")) return "leaves out records that do not fit its filter.";
  return `${says[0].toLowerCase()}${says.slice(1)}.`;
}
