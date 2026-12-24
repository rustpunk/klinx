// Link a GitHub or Tangled account and open a pipeline from one of its
// repositories. The server holds the credential. The page never sees it.
import { useCallback, useEffect, useRef, useState } from "react";
import { Failed, post } from "./api";
import type { Id } from "./api";
import { explain } from "./host";

type Provider = "github" | "tangled";
type Link =
  | { state: "unlinked" | "failed" }
  | { state: "pending"; link_id: string; url?: string }
  | { state: "linked"; link_id: string; login?: string; account_did?: string };
type Repo = { key: string; name: string; body: object };
type Page = { repos: Repo[]; next?: number | string };

const NAMES = { github: "GitHub", tangled: "Tangled" };

export function Repositories({ document, providers, dirty, onOpened, onClose }: { document: Id; providers: Provider[]; dirty: boolean; onOpened: () => void; onClose: () => void }) {
  const dialog = useRef<HTMLDialogElement>(null);
  useEffect(() => dialog.current?.showModal(), []);
  return (
    <dialog ref={dialog} aria-labelledby="repositories" onClose={onClose}>
      <div className="row">
        <h2 id="repositories" className="grow">
          Open from a repository
        </h2>
        <button onClick={() => dialog.current?.close()}>Close</button>
      </div>
      {dirty && <p>Your draft is not saved. Save it before opening another pipeline, or it will be lost.</p>}
      {providers.map((p) => (
        <Account key={p} provider={p} document={document} dirty={dirty} onOpened={onOpened} />
      ))}
    </dialog>
  );
}

function Account({ provider, document, dirty, onOpened }: { provider: Provider; document: Id; dirty: boolean; onOpened: () => void }) {
  const [link, setLink] = useState<Link>();
  const [page, setPage] = useState<Page>();
  const [chosen, setChosen] = useState<Repo>();
  const [path, setPath] = useState("");
  const [did, setDid] = useState("");
  const [busy, setBusy] = useState(false);
  const [problem, setProblem] = useState("");
  const name = NAMES[provider];

  const ask = useCallback(
    async <T,>(action: string, extra: object = {}): Promise<T | undefined> => {
      setProblem("");
      try {
        return await post<T>(`${provider}/${action}`, { document, ...extra });
      } catch (e) {
        const refused = e instanceof Failed && (e.status === 403 || e.status === 404);
        setProblem(
          action === "checkout" && refused
            ? "That file could not be opened. Check that the path is right, that the file is committed on the default branch, and that you can change this repository."
            : explain(e),
        );
      }
    },
    [provider, document],
  );
  const check = useCallback(async () => {
    const now = await ask<Link>("status");
    if (now) setLink((was) => (now.state === "pending" && was?.state === "pending" && was.link_id === now.link_id ? was : now));
  }, [ask]);
  useEffect(() => void check(), [check]);
  // The account is approved on another tab. Notice when that is done.
  useEffect(() => {
    if (link?.state !== "pending") return;
    const timer = setInterval(() => void check(), 1500);
    return () => clearInterval(timer);
  }, [link, check]);

  const linked = link?.state === "linked" ? link : undefined;
  const browse = async (from?: number | string) => {
    if (!linked) return;
    setBusy(true);
    const show = (next: Page) => setPage((now) => (from === undefined || !now ? next : { ...next, repos: [...now.repos, ...next.repos] }));
    if (provider === "github") {
      const at = typeof from === "number" ? from : 1;
      const r = await ask<{ repositories: { id: string; name: string }[]; more: boolean }>("repos", { link_id: linked.link_id, page: at });
      if (r) show({ repos: r.repositories.map((x) => ({ key: x.id, name: x.name, body: { repository: { name: x.name, id: x.id } } })), next: r.more ? at + 1 : undefined });
    } else {
      const r = await ask<{ items: { repository_did: string; name: string }[]; cursor?: string }>("repositories", { link_id: linked.link_id, cursor: from });
      if (r) show({ repos: r.items.map((x) => ({ key: x.repository_did, name: x.name, body: { repository_did: x.repository_did, name: x.name } })), next: r.cursor });
    }
    setBusy(false);
  };
  const id = linked?.link_id;
  useEffect(() => {
    if (id) void browse();
    else setPage(undefined);
  }, [id]);

  return (
    <section className="stack" aria-label={name}>
      <h3>{name}</h3>
      {link && !linked && link.state !== "pending" && (
        <form
          className="row"
          onSubmit={(e) => {
            e.preventDefault();
            void ask<{ url: string; link_id: string }>("start", provider === "tangled" ? { account_did: did.trim() } : {}).then((r) => r && setLink({ state: "pending", ...r }));
          }}
        >
          {link.state === "failed" && <span className="problem-text">{name} did not confirm the account.</span>}
          {provider === "tangled" && <input aria-label="Your account ID" placeholder="did:plc:…" className="code" value={did} onChange={(e) => setDid(e.target.value)} />}
          <button disabled={provider === "tangled" && !did.trim()}>Connect {name}</button>
        </form>
      )}
      {link?.state === "pending" && (
        <div className="row">
          {link.url ? (
            <a className="button" href={link.url} target="_blank" rel="noopener">
              Approve on {name}
            </a>
          ) : (
            <span>Waiting for approval on another tab.</span>
          )}
          <button onClick={() => void ask<Link>("disconnect", { link_id: link.link_id }).then((r) => r && setLink(r))}>Cancel</button>
        </div>
      )}
      {linked && (
        <>
          <div className="row">
            <span className="grow">
              Connected as <strong className="wrap">{linked.login ?? linked.account_did}</strong>
            </span>
            <button onClick={() => void ask<Link>("disconnect", { link_id: linked.link_id }).then((r) => r && setLink(r))}>Disconnect</button>
          </div>
          {page && !page.repos.length && page.next === undefined && <p className="hint">This account has no repositories to open.</p>}
          {page && (page.repos.length > 0 || page.next !== undefined) && (
            <form
              className="stack"
              onSubmit={async (e) => {
                e.preventDefault();
                if (!chosen) return;
                setBusy(true);
                const opened = await ask<object>("checkout", { link_id: linked.link_id, path: path.trim(), workspace_folder: null, ...chosen.body });
                setBusy(false);
                if (opened) onOpened();
              }}
            >
              <label className="line">
                <span className="line-label">Repository</span>
                <select className="code" value={chosen?.key ?? ""} onChange={(e) => setChosen(page.repos.find((r) => r.key === e.target.value))}>
                  <option value="">Choose</option>
                  {page.repos.map((r) => (
                    <option key={r.key} value={r.key}>
                      {r.name}
                    </option>
                  ))}
                </select>
              </label>
              {page.next !== undefined && (
                <div className="row">
                  <button type="button" disabled={busy} onClick={() => void browse(page.next)}>
                    More repositories
                  </button>
                </div>
              )}
              <label className="line">
                <span className="line-label">Pipeline file</span>
                <input className="code" placeholder="pipelines/daily.yaml" value={path} onChange={(e) => setPath(e.target.value)} />
              </label>
              <div className="row">
                <button className="primary" disabled={busy || dirty || !chosen || !path.trim()}>
                  {busy ? "Opening…" : "Open"}
                </button>
              </div>
            </form>
          )}
        </>
      )}
      {problem && (
        <p role="alert" className="problem-text">
          {problem}
        </p>
      )}
    </section>
  );
}
