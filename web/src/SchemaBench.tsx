// A list of fields that pipelines share, and what a change to it does to them.
import { useCallback, useEffect, useMemo, useState } from "react";
import type { ReactNode } from "react";
import { Failed } from "./api";
import type { SchemaCheck, SchemaUse } from "./api";
import { DiffLines } from "./Details";
import { explain } from "./host";
import type { Host, Opened } from "./host";
import { Tabs } from "./parts";
import { SchemaFields } from "./SchemaFields";
import { useDraft } from "./useDraft";
import type { SaveState } from "./Workbench";
import { count, list } from "./words";
import { YamlPane } from "./YamlPane";
import { parse } from "./yaml";

const NONE = new Map<string, never>();

/** What the pipelines that use the file make of a draft of it. */
function useCheck(host: Host, opened: Opened, text: string) {
  const [found, setFound] = useState<{ text: string; hash?: string; result?: SchemaCheck; problem?: string }>();
  const { hash } = opened.document;
  useEffect(() => {
    const stop = new AbortController();
    let wait = 0;
    const check = () =>
      void host
        .check(opened, text, stop.signal)
        .then((result) => setFound({ text, hash, result }))
        .catch((e) => {
          if (stop.signal.aborted) return;
          // Other people's checks can use every slot. Wait for one.
          if (e instanceof Failed && e.status === 503) wait = window.setTimeout(check, 1000);
          else setFound({ text, hash, problem: explain(e) });
        });
    wait = window.setTimeout(check, 400);
    return () => {
      clearTimeout(wait);
      stop.abort();
    };
  }, [host, opened, text, hash]);
  return { ...found, current: found?.text === text && found.hash === hash };
}

const breaks = (u: SchemaUse) => !u.unchecked && !u.was && !!u.now;

function Verdict({ use, dirty }: { use: SchemaUse; dirty: boolean }) {
  if (use.unchecked) return <span className="hint">Not checked, because it needs more than this file. Open it to test it.</span>;
  if (!use.now) return <span>{use.was ? "Has a problem now, and your draft solves it" : dirty ? "Still works" : "Works"}</span>;
  return (
    <span className="problem-text wrap">
      {use.was ? (dirty ? "Has a problem with the saved list too" : "Has a problem") : "Would stop working"}: {use.now.split("\n")[0]}
    </span>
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
  /** Open one of the pipelines that use the file. */
  onOpen: (path: string) => void;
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
  const check = useCheck(host, opened, text);
  const uses = check.result?.uses ?? [];
  const broken = uses.filter(breaks);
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
              {total}. {count(broken.length)} would stop working.
            </strong>{" "}
            See the details before you save.
          </span>
        ) : (
          <span>
            <strong>{uses.length ? `${total}.` : "No pipeline uses this list yet."}</strong> {dirty && uses.length > 0 && "None of them stops working with your draft."}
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
              problems={[]}
            />
          ) : root?.kind === "seq" ? (
            <div className="details">
              <SchemaFields
                schema={root}
                text={text}
                readOnly={!editable}
                onEdit={(next) => {
                  if (next === undefined || parse(next)?.kind !== "seq") return setSaid("That could not be changed here. Edit it in the YAML.");
                  setSaid("");
                  draft.put(next);
                }}
              />
            </div>
          ) : (
            <p className="empty">Klinx cannot show this file as a list of fields. Open YAML to {editable ? "read and change" : "read"} it.</p>
          )}
        </main>
        <aside className="right" aria-label="Details">
          <div className="details">
            <div className="stack tight">
              <h2>Pipelines that use this list</h2>
              {check.result && !uses.length && <p className="hint">Open a pipeline and choose this list in the form of an input.</p>}
              {check.result?.partial && <p className="hint">Some files could not be read, so more pipelines may use it.</p>}
            </div>
            {uses.length > 0 && (
              <ul className="effects">
                {[...uses]
                  .sort((a, b) => Number(breaks(b)) - Number(breaks(a)))
                  .map((u) => (
                    <li key={u.pipeline}>
                      <button className="link" onClick={() => onOpen(u.pipeline)}>
                        {u.pipeline}
                      </button>
                      <span>
                        {list(u.steps)}. <Verdict use={u} dirty={dirty} />
                      </span>
                    </li>
                  ))}
              </ul>
            )}
            {dirty && <DiffLines before={saved} after={text} />}
            {editable && dirty && (
              <div className="row">
                <button className="primary" disabled={save.busy || !check.current || !!check.result?.problem} onClick={() => save.act(text, {})}>
                  {save.label}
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
