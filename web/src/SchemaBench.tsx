// A list of fields that pipelines share, and what a change to it does to them.
import { useCallback, useEffect, useMemo, useState } from "react";
import type { ReactNode } from "react";
import { Failed } from "./api";
import type { Along, SchemaCheck, SchemaUse } from "./api";
import { DiffLines } from "./Details";
import { explain } from "./host";
import type { Host, Opened } from "./host";
import { Tabs } from "./parts";
import { columnOf, columns, follow, onlyColumn, renames, setColumn, usedBy } from "./renames";
import type { Rename, Renamed } from "./renames";
import { SchemaFields } from "./SchemaFields";
import { fieldsIn } from "./schemas";
import { useDraft } from "./useDraft";
import type { SaveState } from "./Workbench";
import { count, list } from "./words";
import { YamlPane } from "./YamlPane";
import { parse } from "./yaml";

const NONE = new Map<string, never>();

/** Pipelines that are changed with the list, by their path. */
type Drafts = { [path: string]: string };

/** What the pipelines that use the file make of a draft of it. */
function useCheck(host: Host, opened: Opened, draft: string, saving: boolean) {
  const [found, setFound] = useState<{ draft: string; hash?: string; result?: SchemaCheck; problem?: string }>();
  const { hash } = opened.document;
  useEffect(() => {
    // Someone else's change is found while saving. Look again after it.
    if (saving) return;
    const stop = new AbortController();
    let wait = 0;
    const check = () =>
      void host
        .check(opened, JSON.parse(draft), stop.signal)
        .then((result) => setFound({ draft, hash, result }))
        .catch((e) => {
          if (stop.signal.aborted) return;
          // Other people's checks can use every slot. Wait for one.
          if (e instanceof Failed && e.status === 503) wait = window.setTimeout(check, 1000);
          else setFound({ draft, hash, problem: explain(e) });
        });
    wait = window.setTimeout(check, 400);
    return () => {
      clearTimeout(wait);
      stop.abort();
    };
  }, [host, opened, draft, hash, saving]);
  return { ...found, current: found?.draft === draft && found.hash === hash };
}

/** The names of fields that the draft of a list gives another type, or none. */
function altered(before: string, after: string, renamed: Rename[]) {
  const now = new Map(fieldsIn(after).map((f) => [f.name, f.type]));
  return fieldsIn(before).flatMap(({ name, type }) =>
    now.has(name) ? (now.get(name) === type ? [] : [{ name, why: "has another type now" }]) : [{ name, why: renamed.some((r) => r.from === name) ? "has another name now" : "is no longer in the list" }],
  );
}

type Effect = {
  use: SchemaUse;
  /** Its text as it is saved along with the list. */
  along?: string;
  /** It works now, and would not after the list is saved. */
  stops: boolean;
  /** The engine accepts it before and after, but a run may stop or give other
   * results. */
  differs: boolean;
  /** Why it could not be changed along with the list. */
  left?: string;
  /** Steps to look at. */
  steps: string[];
  reasons: string[];
};

function Verdict({ effect: { use, along, stops, differs, left, reasons }, dirty }: { effect: Effect; dirty: boolean }) {
  if (along !== undefined) return <span>Changes with the list, and works the same.</span>;
  if (use.unchecked) return <span className="hint">Not checked, because it needs more than this file. Open it to test it.</span>;
  if (differs) return (
    <span className="problem-text wrap">
      May stop or give other results{reasons.length ? `: ${list(reasons)}.` : ", because the list says something else about its columns."}
      {left && ` ${left}`}
    </span>
  );
  if (!stops && !use.now) return <span>{use.was ? "Has a problem now, and your draft solves it" : dirty ? "Still works" : "Works"}</span>;
  return (
    <span className="problem-text wrap">
      {!use.was ? "Would stop working" : dirty ? "Has a problem with the saved list too" : "Has a problem"}: {reasons.length ? `${list(reasons)}.` : use.now?.split("\n")[0]}
      {left && ` ${left}`}
    </span>
  );
}

/** Ask what a new name in the list is meant to do. */
function NewName({ rename, text, following, pipelines, outputs, onFollow, onEdit }: { rename: Rename; text: string; following: boolean; pipelines: number; outputs: string[]; onFollow: (on: boolean) => void; onEdit: (next?: string) => void }) {
  const { from, to } = rename;
  const column = columnOf(text, to);
  const many = pipelines === 1 ? "the pipeline" : `the ${count(pipelines)} pipelines`;
  return (
    <section className="stack tight renamed" aria-label={`New name for ${from}`}>
      <h2>
        <span className="code">{from}</span> is now <span className="code">{to}</span>
      </h2>
      {following ? (
        <>
          <p>
            {pipelines === 1 ? "The pipeline changes" : "The pipelines change"} with the list, and {pipelines === 1 ? "is" : "are"} saved together with it. Nothing is written until you save.
          </p>
          {outputs.length > 0 && (
            <p>
              The output{outputs.length > 1 && "s"} {list(outputs)} will write the column as <span className="code">{to}</span>.
            </p>
          )}
          {column === undefined ? (
            <p>
              The data files need a column called <span className="code">{to}</span>.{" "}
              <button className="link" onClick={() => onEdit(setColumn(text, to, from))}>
                The files still call it {from}
              </button>
            </p>
          ) : (
            <p>
              The data files keep calling it <span className="code">{column}</span>.
            </p>
          )}
          <div className="row">
            <button onClick={() => onFollow(false)}>Leave {many} as before</button>
          </div>
        </>
      ) : (
        <>
          <p>What should happen to {many} that {pipelines === 1 ? "uses" : "use"} this list?</p>
          <div className="row">
            <button onClick={() => onFollow(true)}>Rename it in {many} too</button>
            {column === undefined && <button onClick={() => onEdit(onlyColumn(text, rename))}>Only the column in the files was renamed</button>}
          </div>
          {column === undefined && (
            <p className="hint">
              With the second, the pipelines keep using <span className="code">{from}</span>, and the list notes that the files call it <span className="code">{to}</span>.
            </p>
          )}
        </>
      )}
    </section>
  );
}

export function SchemaBench({
  host,
  opened,
  file,
  account,
  save,
  git,
  notice,
  onDirty,
  onOpen,
}: {
  host: Host;
  opened: Opened;
  file: ReactNode;
  account?: ReactNode;
  save: SaveState;
  git?: (dirty: boolean) => ReactNode;
  notice?: ReactNode;
  onDirty: (dirty: boolean) => void;
  /** Open one of the pipelines that use the file, at one of its steps. */
  onOpen: (path: string, step?: string) => void;
}) {
  const saved = opened.document.text;
  const draft = useDraft(saved);
  const text = draft.now;
  const dirty = text !== saved;
  const editable = opened.role === "editor";
  const [depth, setDepth] = useState<"fields" | "yaml">("fields");
  const [pane, setPane] = useState<"stages" | "details">("stages");
  const [said, setSaid] = useState("");
  useEffect(() => onDirty(dirty), [dirty, onDirty]);
  const root = useMemo(() => parse(text), [text]);
  const { workspace_folder: folder } = opened;
  const { path } = opened.document.id;
  const changed = useMemo(() => renames(saved, text), [saved, text]);
  const [asked, setAsked] = useState(false);
  const following = asked && changed.length > 0;
  // Another new name later is another question.
  if (asked && !changed.length) setAsked(false);
  const [known, setKnown] = useState<SchemaUse[]>([]);
  const renamed = useMemo(
    () => new Map<string, Renamed>(following ? known.map((u) => [u.pipeline, follow(u.text, folder, path, changed)]) : []),
    [following, known, folder, path, changed],
  );
  const drafts = useMemo(() => {
    const all: Drafts = {};
    for (const u of known) {
      const next = renamed.get(u.pipeline)?.text;
      if (next !== undefined && next !== u.text) all[u.pipeline] = next;
    }
    return all;
  }, [known, renamed]);
  const check = useCheck(
    host,
    opened,
    JSON.stringify({ text, pipelines: Object.entries(drafts).map(([path, text]) => ({ path, text })), renames: following ? changed.map((r) => [r.from, r.to]) : [] }),
    !!save.busy,
  );
  const found = check.result?.uses;
  if (found && found !== known) setKnown(found);
  const uses = found ?? [];
  const effects = useMemo(() => {
    const other = altered(saved, text, changed);
    return (found ?? []).map((use): Effect => {
      const draft = drafts[use.pipeline];
      const change = renamed.get(use.pipeline);
      const works = !use.was && !use.now && !use.unchecked;
      if (draft !== undefined && works && use.kept) return { use, along: draft, stops: false, differs: false, steps: [], reasons: [] };
      const why = other.flatMap(({ name, why }) => {
        const { sure, unsure } = usedBy(use.text, folder, path, name);
        const told = [sure.length && `${list(sure)} ${sure.length === 1 ? "uses" : "use"} ${name}`, unsure.length && `${list(unsure)} may use ${sure.length ? "it" : name}`].filter(Boolean);
        return told.length ? [{ steps: [...sure, ...unsure], reason: `${told.join(" and ")}, which ${why}` }] : [];
      });
      const stops = !use.unchecked && !use.was && (!!use.now || draft !== undefined);
      // What cannot be followed is never said to work.
      const differs = works && !stops && (use.kept === false || (following && !!change?.stuck));
      const left = !following || !(stops || differs) || !change || !check.current ? undefined : change.text === undefined ? `Klinx cannot tell every place where ${change.stuck.length ? list(change.stuck) : "it"} uses the name, so change this one yourself.` : "With the new name it would not do the same, so change this one yourself.";
      const steps = change?.stuck?.length ? change.stuck : why.flatMap((w) => w.steps);
      return { use, stops, differs, left, steps: stops || differs || use.now ? [...new Set(steps)] : [], reasons: why.map((w) => w.reason) };
    });
  }, [found, drafts, renamed, following, saved, text, changed, folder, path, check.current]);
  const broken = effects.filter((e) => e.stops);
  const differing = effects.filter((e) => e.differs);
  const along: Along[] = effects.flatMap(({ use, along }) => (along === undefined ? [] : [{ path: use.pipeline, expected: use.hash, text: along }]));
  const files = along.length === 1 ? along[0].path : `${count(along.length)} pipelines`;
  const edit = (next?: string) => {
    if (next === undefined || parse(next)?.kind !== "seq") return setSaid("That could not be changed here. Edit it in the YAML.");
    setSaid("");
    draft.put(next);
  };
  const review = useCallback(() => setPane("details"), []);
  const { undo, redo } = draft;

  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      if (!(e.metaKey || e.ctrlKey)) return;
      const typing = e.target instanceof HTMLElement && !!e.target.closest("input, textarea, .cm-editor");
      const key = e.key.toLowerCase();
      if (key === "s") {
        e.preventDefault();
        if (dirty) review();
      } else if (!typing && key === "z") {
        e.preventDefault();
        if (e.shiftKey) redo();
        else undo();
      }
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [dirty, undo, redo, review]);

  useEffect(() => {
    if (!dirty) return;
    const warn = (e: BeforeUnloadEvent) => e.preventDefault();
    window.addEventListener("beforeunload", warn);
    return () => window.removeEventListener("beforeunload", warn);
  }, [dirty]);

  const total = `${count(uses.length)} ${uses.length === 1 ? "pipeline uses" : "pipelines use"} this list`;
  return (
    <div className="workbench">
      <header>
        {file}
        <span className={dirty ? "status draft" : "status"}>{dirty ? "Unsaved draft" : "Saved"}</span>
        <span className="grow" />
        {draft.past.length > 0 && <button onClick={undo}>Undo</button>}
        {draft.future.length > 0 && <button onClick={redo}>Redo</button>}
        <button className={dirty ? "primary" : ""} onClick={review}>
          {dirty ? "Review and save" : "No changes"}
        </button>
        {account}
      </header>
      <div className="run" role="status">
        {!check.current ? (
          <span>
            <strong>{dirty ? "Checking your draft…" : "Looking for pipelines that use this list…"}</strong>
          </span>
        ) : check.problem ? (
          <span>
            <strong>The pipelines that use this list could not be checked.</strong> {check.problem}
          </span>
        ) : check.result!.problem ? (
          <span>
            <strong>This is not a list of fields.</strong> <span className="wrap">{check.result!.problem.split("\n")[0]}</span>
          </span>
        ) : broken.length ? (
          <span>
            <strong>
              {total}. {count(broken.length)} would stop working{differing.length > 0 && `, and ${count(differing.length)} may stop or give other results`}.
            </strong>{" "}
            {editable && changed.length > 0 && !following ? "Klinx can rename the field there too." : "See the details before you save."}
          </span>
        ) : (
          <span>
            <strong>
              {uses.length ? `${total}.` : "No pipeline uses this list yet."}
              {differing.length > 0 && ` ${count(differing.length)} may stop or give other results.`}
            </strong>{" "}
            {along.length > 0 && `${files} ${along.length === 1 ? "changes" : "change"} with your draft${differing.length ? "." : ", and none stops working."}`}{" "}
            {differing.length ? "See the details before you save." : dirty && uses.length > 0 && !along.length && "None of them stops working with your draft."}
          </span>
        )}
      </div>
      {notice && (
        <div role="alert" className="notice">
          {notice}
        </div>
      )}
      {said && (
        <p role="alert" className="said">
          {said}
        </p>
      )}
      <div className="narrow">
        <Tabs
          label="Part of the screen"
          value={pane}
          onChange={setPane}
          options={[
            ["stages", "Fields"],
            ["details", "Details"],
          ]}
        />
      </div>
      <div className="panes" data-pane={pane}>
        <main className="left" aria-label="Fields">
          <div className="bar-top">
            <Tabs
              label="How to show the fields"
              value={depth}
              onChange={setDepth}
              options={[
                ["fields", "Form"],
                ["yaml", "YAML"],
              ]}
            />
          </div>
          {depth === "yaml" ? (
            <YamlPane
              label="Fields YAML"
              text={text}
              onChange={(t) => draft.put(t, true)}
              onSelect={() => {}}
              onUndo={undo}
              onRedo={redo}
              readOnly={!editable}
              jump={0}
              selected=""
              counted={NONE}
              stale={false}
              failed={false}
              problems={[]}
            />
          ) : root?.kind === "seq" ? (
            <div className="details">
              <SchemaFields
                schema={root}
                text={text}
                readOnly={!editable}
                onEdit={(next) => edit(next)}
              />
            </div>
          ) : (
            <p className="empty">Klinx cannot show this file as a list of fields. Open YAML to {editable ? "read and change" : "read"} it.</p>
          )}
        </main>
        <aside className="right" aria-label="Details">
          <div className="details">
            {editable &&
              uses.length > 0 &&
              changed.map((r) => (
                <NewName
                  key={r.from}
                  rename={r}
                  text={text}
                  following={following}
                  pipelines={uses.length}
                  outputs={[...new Set(uses.flatMap((u) => (along.some((a) => a.path === u.pipeline) ? columns(u.text, folder, path, r) : [])))]}
                  onFollow={setAsked}
                  onEdit={edit}
                />
              ))}
            <div className="stack tight">
              <h2>Pipelines that use this list</h2>
              {check.result && !uses.length && <p className="hint">Open a pipeline and choose this list in the form of an input.</p>}
              {check.result?.partial && <p className="hint">Some files could not be read, so more pipelines may use it.</p>}
            </div>
            {dirty && opened.channels && uses.length > 0 && (
              <p className="hint">
                This does not look at channels. One can change a step or an input in a way that no longer fits this list. After you save, open each pipeline and check it for its channels.
              </p>
            )}
            {uses.length > 0 && (
              <ul className="effects">
                {[...effects]
                  .sort((a, b) => Number(b.stops) - Number(a.stops) || Number(b.differs) - Number(a.differs))
                  .map((e) => (
                    <li key={e.use.pipeline}>
                      <button className="link" onClick={() => onOpen(e.use.pipeline)}>
                        {e.use.pipeline}
                      </button>
                      <span>
                        {list(e.use.steps)}. <Verdict effect={e} dirty={dirty} />
                      </span>
                      {e.steps.length > 0 && (
                        <span className="row">
                          {e.steps.map((s) => (
                            <button key={s} onClick={() => onOpen(e.use.pipeline, s)}>
                              Open {s}
                            </button>
                          ))}
                        </span>
                      )}
                      {e.along !== undefined && (
                        <details>
                          <summary>Show what changes in {e.use.pipeline}</summary>
                          <DiffLines before={e.use.text} after={e.along} />
                        </details>
                      )}
                    </li>
                  ))}
              </ul>
            )}
            {dirty && <DiffLines before={saved} after={text} />}
            {editable && dirty && along.length > 0 && opened.git_ref && <p className="hint">Each file is committed on its own. After you save, open each pipeline to commit it.</p>}
            {editable && dirty && (
              <div className="row">
                <button className={broken.length ? "" : "primary"} disabled={save.busy || !check.current || !!check.result?.problem} onClick={() => save.act(text, {}, along)}>
                  {save.busy ? save.label : along.length ? `Save the list and ${files}` : save.label}
                  {!save.busy && broken.length > 0 && `, though ${broken.length === 1 ? `${broken[0].use.pipeline} stops` : `${count(broken.length)} pipelines stop`} working`}
                </button>
              </div>
            )}
            {save.note}
            {git?.(dirty)}
          </div>
        </aside>
      </div>
    </div>
  );
}
