import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { Failed, again, post } from "./api";
import type { Along, Id } from "./api";
import { explain, host as connect } from "./host";
import type { Host, Opened } from "./host";
import { PublicServer, isRemote } from "./FileButton";
import { Git } from "./Git";
import { NewPipeline } from "./NewPipeline";
import type { Started } from "./NewPipeline";
import { Pick } from "./parts";
import { Repositories } from "./Repositories";
import type { Inputs } from "./useRuns";
import { isSchema } from "./schemas";
import type { Schemas, Shared } from "./schemas";
import { SchemaBench } from "./SchemaBench";
import { Workbench } from "./Workbench";
import type { SaveState } from "./Workbench";

const auth = document.documentElement.dataset.auth ?? "local";

function Shell({ title, children }: { title: string; children?: React.ReactNode }) {
  return (
    <main className="alone">
      <h1>{title}</h1>
      {children}
    </main>
  );
}

function FilePick({ files, value, dirty, onPick }: { files: string[]; value: string; dirty: boolean; onPick: (path: string) => void }) {
  if (files.length < 2) return <h1 className="code">{value}</h1>;
  const shared = files.filter(isSchema);
  const names = (some: string[]) => some.map((f) => <option key={f}>{f}</option>);
  return (
    <h1>
      <select
        aria-label="Pipeline"
        className="code"
        value={value}
        onChange={(e) => {
          if (!dirty || confirm("Open another pipeline? Your unsaved draft will be lost.")) onPick(e.target.value);
        }}
      >
        {shared.length ? (
          <>
            <optgroup label="Pipelines">{names(files.filter((f) => !isSchema(f)))}</optgroup>
            <optgroup label="Shared lists of fields">{names(shared)}</optgroup>
          </>
        ) : (
          names(files)
        )}
      </select>
    </h1>
  );
}

function download(name: string, text: string) {
  const url = URL.createObjectURL(new Blob([text], { type: "application/yaml" }));
  const link = document.createElement("a");
  link.href = url;
  link.download = name;
  link.click();
  setTimeout(() => URL.revokeObjectURL(url), 1000);
}

/** A pipeline that is in no file yet. */
function Fresh({ host, started, save, downloads, notice, onDirty, onLeave }: { host: Host; started: Started; save: SaveState; downloads?: boolean; notice?: React.ReactNode; onDirty: (dirty: boolean) => void; onLeave: () => void }) {
  const [kept, setKept] = useState(false);
  // Nothing typed while it is saved would be in the file or on the next screen.
  const saver = useRef<Element | null>(null);
  useEffect(() => {
    if (!save.busy && saver.current instanceof HTMLElement) saver.current.focus();
  }, [save.busy]);
  const leave = kept ? "Leave this new pipeline? Changes made after you downloaded it will be lost." : "Leave this new pipeline? It is not saved, so it will be lost.";
  return (
    <div inert={save.busy}>
    <Workbench
      fresh
      host={host}
      opened={started.opened}
      inputs={started.inputs}
      onDirty={onDirty}
      file={<h1 className="code">{started.name}</h1>}
      notice={notice}
      account={<button onClick={() => confirm(leave) && onLeave()}>Leave</button>}
      save={{
        ...save,
        act: (text, inputs) => {
          saver.current = document.activeElement;
          save.act(text, inputs);
          if (downloads) setKept(true);
        },
        note: (
          <>
            <p role="status" className="hint">{kept && `Downloaded ${started.name}. Download it again after you change more.`}</p>
            {save.note}
          </>
        ),
      }}
    />
    </div>
  );
}

function Demo() {
  const [all, setAll] = useState<Opened[]>();
  const [path, setPath] = useState("");
  const [problem, setProblem] = useState("");
  const [dirty, setDirty] = useState(false);
  const [asking, setAsking] = useState(false);
  const [started, setStarted] = useState<Started>();
  const [steps, setSteps] = useState<Schemas>({});
  const host = useMemo(() => connect(true, steps), [steps]);
  useEffect(() => {
    again<Opened[]>("demo/examples")
      .then((examples) => {
        // Shared steps are parts of a pipeline, not pipelines to open.
        const whole = examples.filter((e) => /^nodes:/m.test(e.document.text) && !e.document.id.path.startsWith("compositions/"));
        setSteps(Object.fromEntries(examples.filter((e) => !whole.includes(e)).map((e) => [e.document.id.path, e.document.text])));
        const asked = new URLSearchParams(location.search).get("pipeline");
        setAll(whole);
        setPath(whole.find((e) => e.document.id.path === asked)?.document.id.path ?? whole[0].document.id.path);
      })
      .catch((e) => setProblem(explain(e)));
  }, []);
  if (problem) return <Shell title="Klinx">{problem}</Shell>;
  const opened = all?.find((e) => e.document.id.path === path);
  if (!opened) return <Shell title="Opening…" />;
  const demoNote = <p className="hint">This demo does not keep files. In your own workspace this saves to the pipeline's file.</p>;
  if (started)
    return (
      <Fresh
        host={host}
        started={started}
        onDirty={setDirty}
        onLeave={() => setStarted(undefined)}
        downloads
        save={{ label: "Download the pipeline", act: (text) => download(started.name, text), note: demoNote }}
      />
    );
  return (
    <Workbench
      key={path}
      host={host}
      opened={opened}
      onDirty={setDirty}
      file={<FilePick files={all!.map((e) => e.document.id.path)} value={path} dirty={dirty} onPick={setPath} />}
      save={{
        label: "Download the changed file",
        act: (text) => download(path.split("/").at(-1)!, text),
        note: demoNote,
      }}
      account={
        <>
          <button onClick={() => setAsking(true)}>New pipeline</button>
          {asking && (
            <NewPipeline
              from={opened}
              dirty={dirty}
              onClose={() => setAsking(false)}
              onStart={(s) => {
                setAsking(false);
                setStarted(s);
              }}
            />
          )}
        </>
      }
    />
  );
}

function SignIn({ onDone }: { onDone: () => void }) {
  const [token, setToken] = useState("");
  const [problem, setProblem] = useState("");
  if (auth === "oidc")
    return (
      <Shell title="Sign in to Klinx">
        <button
          className="primary"
          onClick={() =>
            post<{ url: string }>("oidc/start")
              .then((r) => location.assign(r.url))
              .catch((e) => setProblem(explain(e)))
          }
        >
          Continue with your account
        </button>
        {problem && <p role="alert">{problem}</p>}
      </Shell>
    );
  return (
    <Shell title="Open your workspace">
      <form
        className="stack"
        onSubmit={(e) => {
          e.preventDefault();
          post("session", { token: token.trim() })
            .then(onDone)
            .catch((x) => setProblem(x instanceof Failed && x.status === 401 ? "That token was not accepted." : explain(x)));
        }}
      >
        <label htmlFor="token">Token from the file the server named when it started</label>
        <input id="token" type="password" autoComplete="off" value={token} onChange={(e) => setToken(e.target.value)} />
        <div className="row">
          <button className="primary" disabled={!token.trim()}>
            Open
          </button>
        </div>
        {problem && <p role="alert">{problem}</p>}
      </form>
    </Shell>
  );
}

const BESIDE = new Error("a file that is saved along has changed");
const UNKNOWN = new Error("the outcome of a save is not known");

function Workspace() {
  const [opened, setOpened] = useState<Opened>();
  const [files, setFiles] = useState<string[]>([]);
  const [signIn, setSignIn] = useState(false);
  const [problem, setProblem] = useState("");
  const [saving, setSaving] = useState<React.ReactNode>();
  // Counts openings, so that saving keeps the screen and reopening resets it.
  const [visit, setVisit] = useState(0);
  const [busy, setBusy] = useState(false);
  const [dirty, setDirty] = useState(false);
  const [linking, setLinking] = useState(false);
  const [asking, setAsking] = useState(false);
  const [started, setStarted] = useState<Started>();
  /** Files that a new pipeline may be saved to. */
  const [places, setPlaces] = useState<string[]>([]);
  /** Files that a new shared list of fields may be saved to. */
  const [lists, setLists] = useState<string[]>([]);
  const [place, setPlace] = useState("");
  /** The test files of a pipeline that was just saved. */
  const [given, setGiven] = useState<{ path: string; inputs?: Inputs; step?: string }>();
  const host = useMemo(() => connect(false), []);
  /** Open what the session is at, and give its path. */
  const open = useCallback(async () => {
    let at: string | undefined;
    setProblem("");
    try {
      const next = await post<Opened>("open");
      setSignIn(false);
      setOpened(next);
      setVisit((n) => n + 1);
      setSaving(undefined);
      at = next.document.id.path;
      if (next.browse)
        // The opened pipeline is usable without this list. Never close it.
        post<{ paths: string[]; creatable?: string[]; schema_starter?: { paths: string[] } }>("pipelines", { workspace: next.document.id.workspace, git_ref: next.git_ref ?? undefined })
          .then(({ paths, creatable = [], schema_starter }) => {
            setFiles(paths);
            setPlaces(creatable);
            setLists(schema_starter?.paths ?? []);
          })
          .catch((e) => setProblem(`The other pipelines could not be listed. ${explain(e)}`));
    } catch (e) {
      if (e instanceof Failed && e.status === 401) setSignIn(true);
      else setProblem(explain(e));
    }
    return at;
  }, []);
  useEffect(() => void open(), [open]);
  if (signIn) return <SignIn onDone={() => void open()} />;
  if (problem && !opened)
    return (
      <Shell title="Klinx">
        <p>{problem}</p>
        <button onClick={() => void open()}>Try again</button>
      </Shell>
    );
  if (!opened) return <Shell title="Opening…" />;
  const id: Id = opened.document.id;
  const failed = problem && (
    <>
      <span className="grow">{problem}</span>
      <button onClick={() => setProblem("")}>Dismiss</button>
    </>
  );
  const pick = (path: string) =>
    void post("select", { document: id, git_ref: opened.git_ref ?? undefined, path })
      .then(open)
      .catch((e) => setProblem(explain(e)));
  const leave = (path: string, step?: string) => {
    if (dirty && !confirm("Open another file? Your unsaved draft will be lost.")) return;
    setGiven({ path, step });
    pick(path);
  };
  const shared: Shared = {
    files: files.filter(isSchema),
    places: opened.role === "editor" ? lists : [],
    open: (path) => {
      setAsking(false);
      leave(path);
    },
    create: async (path, text) => {
      try {
        await post("save-as", { document: id, path, text });
      } catch (e) {
        throw new Error(
          e instanceof Failed && e.status === 409 ? `${path} exists already. Nothing was saved.` : `${explain(e)} ${path} may or may not have been written.`,
        );
      }
      setLists((all) => all.filter((p) => p !== path));
      setFiles((all) => [...all.filter((p) => p !== path), path].sort());
    },
  };
  if (started) {
    const to = places.includes(place) ? place : places[0];
    const create = async (text: string, inputs: Inputs) => {
      setBusy(true);
      setProblem("");
      try {
        await post("save-as", { document: id, path: to, text });
      } catch (e) {
        setBusy(false);
        const taken = e instanceof Failed && e.status === 409;
        // The next free place is offered, or a download if there is none.
        if (taken) setPlaces((all) => all.filter((p) => p !== to));
        return setProblem(
          taken
            ? `${to} exists already, so it was left as it is. The new pipeline is still here.`
            : `${explain(e)} The pipeline is still here, and ${to} may or may not have been written.`,
        );
      }
      // It is in its file now, whatever happens to the rest.
      setGiven({ path: to, inputs });
      await post("select", { document: id, git_ref: opened.git_ref ?? undefined, path: to }).catch(() => undefined);
      if ((await open()) !== to) {
        setFiles((all) => (all.includes(to) ? all : [...all, to].sort()));
        setPlaces((all) => all.filter((p) => p !== to));
        setProblem(`${to} is saved, but it could not be opened. Choose it from the list of pipelines.`);
      }
      setStarted(undefined);
      setBusy(false);
    };
    const keep = (text: string) => download(started.name, text);
    return (
      <Fresh
        host={host}
        started={started}
        notice={failed}
        onDirty={setDirty}
        onLeave={() => setStarted(undefined)}
        downloads={!to}
        save={
          to
            ? {
                label: busy ? "Saving…" : `Save as ${to}`,
                busy,
                act: (text, inputs) => void create(text, inputs),
                note: places.length > 1 && (
                  <label className="row">
                    <span className="line-label">Save it in</span>
                    <Pick label="Save it in" value={to} options={places} onChange={setPlace} code />
                  </label>
                ),
              }
            : {
                label: "Download the pipeline",
                act: keep,
                note: (
                  <p className="hint">
                    {opened.repository ? `Klinx cannot add a file to ${opened.repository} yet. Add the downloaded file with a Git client, then open it here.` : "This server has no file set aside for a new pipeline. Put the downloaded file beside your data files."}
                  </p>
                ),
              }
        }
      />
    );
  }
  const ref = opened.git_ref;
  const providers = [...(opened.github && opened.clone ? (["github"] as const) : []), ...(opened.tangled_clone ? (["tangled"] as const) : [])];
  const common = {
    host,
    opened,
    onDirty: setDirty,
    file: <FilePick files={files} value={id.path} dirty={dirty} onPick={pick} />,
    notice: failed,
    git:
        ref && opened.role === "editor"
          ? (unsaved: boolean) => (
              <Git
                document={id}
                hash={opened.document.hash}
                gitRef={ref}
                dirty={unsaved}
                onRef={(git_ref) => setOpened({ ...opened, git_ref })}
                onReload={() => void open()}
              />
            )
          : undefined,
    account: (
        <>
        {opened.role === "editor" && <button onClick={() => setAsking(true)}>New pipeline</button>}
        {asking && (
          <NewPipeline
            from={opened}
            dirty={dirty}
            shared={shared}
            onClose={() => setAsking(false)}
            onStart={(s) => {
              setAsking(false);
              setStarted(s);
            }}
          />
        )}
        {opened.repository ? (
          <button
            onClick={() => {
              if (!dirty || confirm(`Leave ${opened.repository}? Your unsaved draft will be lost.`))
                void post(`${opened.provider === "tangled" ? "tangled" : "github"}/home`, { document: id })
                  .then(open)
                  .catch((e) => setProblem(explain(e)));
            }}
          >
            Leave {opened.repository}
          </button>
        ) : (
          providers.length > 0 && <button onClick={() => setLinking(true)}>Open from a repository</button>
        )}
        {linking && (
          <Repositories
            document={id}
            providers={providers}
            dirty={dirty}
            onClose={() => setLinking(false)}
            onOpened={() => {
              setLinking(false);
              void open();
            }}
          />
        )}
        <button
          onClick={() => {
            if (!dirty || confirm("Sign out? Your unsaved draft will be lost.")) void post("logout").then(() => setSignIn(true));
          }}
        >
          Sign out
        </button>
        </>
    ),
    save: {
        label: busy ? "Saving…" : "Save to the file",
        busy,
        act: (text: string, _: Inputs, along: Along[] = []) => {
          setBusy(true);
          setSaving(undefined);
          const git_ref = opened.git_ref ?? undefined;
          const { hash } = opened.document;
          (along.length
            ? post<{ hash: string }>("schema-save", { document: id, expected: hash, text, git_ref, pipelines: along })
            : post<{ hash: string }>("save", { document: id, expected: { match: hash }, text, git_ref })
          )
            .then((reply) => {
              // A reply that was cut short says nothing about the file.
              if (!reply?.hash) throw new Error("unreadable reply");
              return reply;
            })
            // A reply can be lost, or report a problem, after the file was
            // written. The file itself says whether that happened.
            .catch(async (e) => {
              if (e instanceof Failed && e.status !== 409 && e.status < 500) throw e;
              const now = await post<Opened>("open").catch(() => undefined);
              if (now?.document.hash && now.document.id.path === id.path) {
                if (now.document.text === text) return { hash: now.document.hash };
                if (now.document.hash !== hash) throw new Failed(409, undefined);
                if (along.length && e instanceof Failed && e.status === 409) throw BESIDE;
                throw e;
              }
              if (e instanceof Failed && e.status === 409) throw e;
              throw UNKNOWN;
            })
            .then(({ hash }) =>
              // Another pipeline may have been opened while this was saving.
              setOpened((now) => (now?.document.id.path === id.path ? { ...now, document: { id, text, hash } } : now)),
            )
            .catch((e) =>
              setSaving(
                e === BESIDE
                  ? "One of the pipelines changed after it was checked here. Nothing was saved. They have been checked again, so look at the changes and save once more."
                  : e === UNKNOWN
                  ? "The server did not answer, so the file may or may not have been saved. Your draft is still here. Save again when the connection is back."
                  : e instanceof Failed && e.status === 409
                  ? (
                    <>
                      Someone else changed this file after you opened it. Nothing was saved.{" "}
                      <button className="link" onClick={() => download(id.path.split("/").at(-1)!, text)}>
                        Download your version
                      </button>{" "}
                      <button className="link" onClick={() => confirm("Open the newer version? Your draft on this screen will be replaced.") && void open()}>
                        Open the newer version
                      </button>
                    </>
                  )
                  : e instanceof Failed && e.status === 401 ? (
                    <>
                      Your session has ended. Nothing was saved, and your draft is still here.{" "}
                      <a href="/" target="_blank" rel="noopener">
                        Sign in on a new tab
                      </a>
                      , then save again.
                    </>
                  )
                  : `${explain(e)} Nothing was saved.`,
              ),
            )
            .finally(() => setBusy(false));
        },
        note: saving && (
          <div role="alert" className="notice">
            <span>{saving}</span>
          </div>
        ),
    },
  };
  // Saving keeps the screen. Opening another file starts a new one.
  return isSchema(id.path) ? (
    <SchemaBench key={visit} {...common} onOpen={leave} />
  ) : (
    <Workbench key={visit} {...common} shared={shared} {...(given?.path === id.path ? { inputs: given.inputs, step: given.step } : {})} />
  );
}

export function App() {
  return auth === "demo" ? (
    <PublicServer value={isRemote()}>
      <Demo />
    </PublicServer>
  ) : (
    <Workspace />
  );
}
