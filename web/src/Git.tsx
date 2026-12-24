// Branch, commit and push for a pipeline opened from a repository. Saving
// writes the working file. These are separate steps the person takes after it.
import { useCallback, useEffect, useRef, useState } from "react";
import { Failed, post } from "./api";
import type { Id, Ref } from "./api";
import { explain } from "./host";
import { Pick } from "./parts";
import { count, list } from "./words";

type Branch = { name: string; target: string; remote: boolean };
type Incoming = { target: string; ahead: number; behind: number; state: "ready" | "current" | "ahead" | "dirty" | "diverged" | "unavailable" };
type Status = Ref & {
  repository: string;
  hash: string;
  diff: string;
  pending_diff: string;
  staged: boolean;
  index_edit?: string | null;
  ahead: number;
  /** False on a branch that changes are not committed to directly. */
  feature_branch: boolean;
  can_commit: boolean;
  can_publish: boolean;
  push_access: boolean;
  branches?: Branch[] | null;
  incoming?: Incoming | null;
  github_compare_base?: string | null;
};
type Conflicts = Ref & { repository: string; conflicts: { paths: string[]; other: boolean } };

const commits = (n: number) => `${count(n)} ${n === 1 ? "commit" : "commits"}`;

function Patch({ title, text }: { title: string; text: string }) {
  if (!text) return null;
  // The names of the files start with signs as well, before the first "@@".
  let inside = false;
  const lines = text.split(/(?<=\n)/).map((line) => {
    if (line.startsWith("@@")) inside = true;
    else if (line.startsWith("diff ")) inside = false;
    return { line, change: !inside ? undefined : line[0] === "+" ? "came" : line[0] === "-" ? "gone" : undefined };
  });
  return (
    <details>
      <summary>{title}</summary>
      <pre className="patch" tabIndex={0} role="region" aria-label={title}>
        <code>
          {lines.map(({ line, change }, i) => (
            <span key={i} className={change}>
              {line}
            </span>
          ))}
        </code>
      </pre>
    </details>
  );
}

export function Git({
  document,
  hash,
  gitRef,
  dirty,
  onRef,
  onReload,
}: {
  document: Id;
  hash?: string;
  gitRef: Ref;
  dirty: boolean;
  onRef: (ref: Ref) => void;
  /** The working file or branch was replaced. */
  onReload: () => void;
}) {
  const [status, setStatus] = useState<Status>();
  const [conflicts, setConflicts] = useState<Conflicts>();
  const [busy, setBusy] = useState("");
  const [said, setSaid] = useState("");
  const [problem, setProblem] = useState("");
  const [name, setName] = useState("");
  const [message, setMessage] = useState("");
  const [to, setTo] = useState<Branch>();
  const working = useRef(false);

  const send = useCallback(
    async (action: string, extra: object = {}): Promise<Status | undefined> => {
      if (working.current) return;
      working.current = true;
      setBusy(action);
      setProblem("");
      // A commit is followed by a fresh status. Keep saying that it worked.
      if (action !== "status") setSaid("");
      try {
        const body = action === "status" ? { document } : { document, ...gitRef, hash, ...extra };
        const reply = await post<Status | Conflicts>(`git/${action}`, body);
        if ("conflicts" in reply) {
          setStatus(undefined);
          setConflicts(reply);
          return;
        }
        setConflicts(undefined);
        return reply;
      } catch (e) {
        setProblem(e instanceof Failed && e.status === 409 ? "The branch or the file changed since this was read. Check again." : explain(e));
      } finally {
        working.current = false;
        setBusy("");
      }
    },
    [document, gitRef, hash],
  );
  const refresh = useCallback(() => void send("status").then((s) => s && setStatus(s)), [send]);
  // A save, commit or branch change makes the shown status out of date.
  useEffect(() => refresh(), [refresh]);

  const change = async (action: string, extra: object, done: (s: Status) => string) => {
    const next = await send(action, extra);
    if (!next) return false;
    setStatus(next);
    setSaid(done(next));
    if (next.branch !== gitRef.branch || next.head !== gitRef.head) onRef({ branch: next.branch, head: next.head });
    return true;
  };
  // Pulling and switching answer with the reopened file instead of a status.
  const replace = async (action: string, extra: object) => {
    if (await send(action, extra)) onReload();
  };

  const branches = async () => {
    const next = await send("branches");
    if (next) setStatus({ ...next, incoming: status?.incoming });
  };
  const choose = async (branch: Branch) => {
    const next = await send("review-switch", { destination: branch });
    if (next?.incoming?.state === "ready") setTo(branch);
    else if (next) setProblem(`This checkout has changes that would be lost on ${branch.name}. Commit them first.`);
  };

  const wait = !!busy;
  const here = conflicts ?? status;
  const incoming = status?.incoming;
  const shielded = status && status.diff && !status.can_commit && !status.staged;
  return (
    <section className="stack git" aria-label="Git">
      <h3>Git</h3>
      <p>
        <strong className="code">{here?.repository}</strong> {here && "on branch "}
        <strong className="code">{here?.branch ?? gitRef.branch}</strong>
      </p>
      {conflicts && (
        <p>
          A merge is unfinished in {list([...conflicts.conflicts.paths, ...(conflicts.conflicts.other ? ["other files"] : [])])}. Finish it in a Git client, then check again.
        </p>
      )}
      {status && (
        <>
          {dirty && <p className="hint">Save first. A commit holds the saved file, not your draft.</p>}
          <Patch title="Saved but not committed" text={status.diff} />
          {status.staged && (
            <div className="row">
              <span>Another Git tool staged part of this file.</span>
              <button disabled={wait || !status.index_edit} onClick={() => void change("unstage", { index: status.index_edit }, () => "Unstaged. The file itself did not change.")}>
                Unstage it
              </button>
              {!status.index_edit && (
                <span className="hint">
                  {status.feature_branch ? "It cannot be unstaged here." : `Changes are not made directly on ${status.branch}.`} Unstage it in a Git client, then check again.
                </span>
              )}
            </div>
          )}
          {!dirty && shielded && (
            <p>
              {status.feature_branch
                ? "This file cannot be committed here. The branch may have commits to other files that are not pushed, or Git may rewrite this file as it is committed. Use a Git client for this commit."
                : `Changes are not committed straight to ${status.branch}. Create a branch for them.`}
            </p>
          )}
          {!dirty && !status.staged && ((!!shielded && !status.feature_branch) || !status.diff) && (
            <form
              className="row"
              onSubmit={(e) => {
                e.preventDefault();
                void change("branch", { name: name.trim() }, (s) => `Created ${s.branch}.`).then((ok) => ok && setName(""));
              }}
            >
              <input className="code" aria-label="New branch name" placeholder="new-branch" value={name} onChange={(e) => setName(e.target.value)} />
              <button disabled={wait || !name.trim()}>Create branch</button>
            </form>
          )}
          {!dirty && status.can_commit && (
            <form
              className="row"
              onSubmit={(e) => {
                e.preventDefault();
                void change("commit", { message: message.trim() }, () => "Committed. It is not pushed yet.").then((ok) => ok && setMessage(""));
              }}
            >
              <input className="message" aria-label="Commit message" placeholder="What changed and why" value={message} onChange={(e) => setMessage(e.target.value)} />
              <button disabled={wait || !message.trim()}>Commit</button>
            </form>
          )}
          {status.ahead > 0 && (
            <>
              <Patch title={`${commits(status.ahead)} not pushed`} text={status.pending_diff} />
              <div className="row">
                <button
                  disabled={wait || !status.can_publish || !status.push_access}
                  onClick={() => void change("push", {}, (s) => `Pushed ${commits(status.ahead)} to ${s.repository}.`)}
                >
                  Push {commits(status.ahead)}
                </button>
                {status.push_access && !status.can_publish && <span className="hint">These commits cannot be pushed from here, for example because they change other files too. Push them with a Git client.</span>}
                {!status.push_access && <span className="hint">You can read this repository but not push to it.</span>}
              </div>
            </>
          )}
          {status.github_compare_base && (
            <a target="_blank" rel="noopener" href={`https://github.com/${status.repository}/compare/${[status.github_compare_base, status.branch].map((b) => b.split("/").map(encodeURIComponent).join("/")).join("...")}`}>
              Open a pull request on GitHub
            </a>
          )}
          {incoming && (
            <div className="row">
              <span>
                {
                  {
                    ready: `${commits(incoming.behind)} from others can be added.`,
                    current: "Nothing new on this branch.",
                    ahead: "Nothing new on this branch.",
                    dirty: `${commits(incoming.behind)} from others. Commit your saved changes before adding them.`,
                    diverged: "You and others both committed to this branch. Merge the two in a Git client.",
                    unavailable: "This branch has not been pushed yet.",
                  }[incoming.state]
                }
              </span>
              {incoming.state === "ready" && (
                <button disabled={wait || dirty} onClick={() => void replace("pull", { target: incoming.target })}>
                  Add them
                </button>
              )}
            </div>
          )}
          {status.branches && (
            <div className="row">
              <Pick
                label="Switch to branch"
                code
                value={to?.name ?? status.branch}
                options={status.branches.map((b) => b.name)}
                onChange={(v) => {
                  setTo(undefined);
                  const branch = status.branches!.find((b) => b.name === v);
                  if (branch && v !== status.branch) void choose(branch);
                }}
              />
              {to && (
                <button disabled={wait || dirty} onClick={() => void replace("switch", { destination: to })}>
                  Switch to {to.name}
                </button>
              )}
              {to && dirty && <span className="hint">Save or undo your draft first.</span>}
            </div>
          )}
        </>
      )}
      <div className="row">
        <button disabled={wait} onClick={() => void (status ? change("fetch", {}, () => "") : refresh())}>
          {busy === "fetch" ? "Checking…" : status ? "Check for new commits" : "Check again"}
        </button>
        {status && !status.branches && (
          <button disabled={wait} onClick={() => void branches()}>
            Switch branch
          </button>
        )}
      </div>
      <p role="status">{said}</p>
      {problem && (
        <div role="alert" className="notice">
          <span>{problem}</span>
          <button onClick={refresh}>Check again</button>
        </div>
      )}
    </section>
  );
}
