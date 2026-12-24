// See and test a pipeline as it runs for one channel. A workspace can have
// thousands of them, so the server searches and sends a page at a time.
import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import type { Channel, ChannelPage } from "./api";
import { explain } from "./host";
import type { Host, Opened } from "./host";
import { count, list, setting } from "./words";

/** The pipeline as it runs for the chosen channel, or alone. */
export function useChannel(host: Host, opened: Opened) {
  const [chosen, setChosen] = useState<Channel>();
  const [problem, setProblem] = useState("");
  const asked = useRef(0);
  const choose = useCallback(
    (id?: string) => {
      const turn = ++asked.current;
      setProblem("");
      if (id === undefined) return setChosen(undefined);
      host
        .channel(opened, id)
        .then((next) => {
          if (turn === asked.current) setChosen((was) => (was?.id === id && was.inputs_revision === next.inputs_revision ? was : next));
        })
        .catch((e) => {
          if (turn === asked.current) setProblem(`${id} could not be opened. ${explain(e)}`);
        });
    },
    [host, opened],
  );
  const id = chosen?.id;
  const again = useCallback(() => choose(id), [choose, id]);
  const revision = chosen?.inputs_revision;
  const run = useMemo(() => (id && revision ? { ...opened, channel: id, inputs_revision: revision } : opened), [opened, id, revision]);
  return { chosen, choose, again, problem, run };
}

const labelled = (labels: [string, string][]) => labels.map(([k, v]) => `${k}: ${v}`).join(", ");

/** The parts of a list, with the rest counted. */
function Changed({ changes, more, step }: { changes: Channel["changes"]; more: number; step?: string }) {
  return (
    <ul className="files">
      {changes.map((c, i) => {
        const [what, value] = setting(c.place, c.value);
        return (
          <li key={i}>
            {what}
            {value !== undefined && (
              <>
                {" "}
                <strong className="code wrap">{value === "" ? "empty" : value}</strong>
              </>
            )}
            {c.fixed && <span className="hint">, which nothing can change after it</span>}
          </li>
        );
      })}
      {more > 0 && <li className="hint">And {count(more)} more{step ? `, listed once you choose ${step}` : ""}</li>}
    </ul>
  );
}

/** Find one of many channels by its name, its labels or what it changes. */
export function ChooseChannel({ host, opened, chosen, onChoose, onClose }: { host: Host; opened: Opened; chosen?: string; onChoose: (id: string) => void; onClose: () => void }) {
  const dialog = useRef<HTMLDialogElement>(null);
  const [words, setWords] = useState("");
  const [place, setPlace] = useState("");
  const [page, setPage] = useState<ChannelPage>();
  const [busy, setBusy] = useState(true);
  const [problem, setProblem] = useState("");
  const [tries, setTries] = useState(0);
  useEffect(() => dialog.current?.showModal(), []);
  const query = useMemo(() => ({ words, place: place || undefined }), [words, place]);
  const current = useRef(query);
  current.current = query;
  useEffect(() => {
    const stop = new AbortController();
    setBusy(true);
    const wait = setTimeout(
      () =>
        host
          .channels(opened, query, stop.signal)
          .then((next) => {
            setPage(next);
            setProblem("");
            setBusy(false);
          })
          .catch((e) => {
            if (stop.signal.aborted) return;
            setProblem(explain(e));
            setBusy(false);
          }),
      page ? 200 : 0,
    );
    return () => {
      clearTimeout(wait);
      stop.abort();
    };
  }, [host, opened, query, tries]);
  const more = () => {
    if (!page?.channels) return;
    setBusy(true);
    host
      .channels(opened, { ...query, after: page.channels.at(-1)!.id })
      .then((next) => {
        if (current.current !== query) return;
        setPage({ ...next, channels: [...page.channels!, ...(next.channels ?? [])] });
        setProblem("");
        setBusy(false);
      })
      .catch((e) => {
        if (current.current !== query) return;
        setProblem(explain(e));
        setBusy(false);
      });
  };
  const { pipeline, channels = [], total = 0, matched = 0, problems = 0, places = [] } = page ?? { pipeline: undefined };
  const narrowed = !!words.trim() || !!place;
  return (
    <dialog ref={dialog} className="tall" aria-labelledby="channels" onClose={onClose}>
      <div className="row">
        <h2 id="channels" className="grow">
          Choose a channel
        </h2>
        <button onClick={() => dialog.current?.close()}>Close</button>
      </div>
      {page && pipeline === null ? (
        <p>The workspace file, clinker.toml, does not list this pipeline, so no channel can run it.</p>
      ) : page && !total ? (
        <p>No channel runs this pipeline yet. A channel is one customer, site or account that runs it with settings of its own.</p>
      ) : (
        <>
          <p className="hint">Klinx then shows and tests this pipeline with the settings of that channel.</p>
          <div className="row">
            <input
              className="grow"
              type="search"
              aria-label="Find a channel by its name or a label"
              placeholder="Name or label"
              autoFocus
              value={words}
              onChange={(e) => setWords(e.target.value)}
            />
            {(places.length > 0 || place) && (
              <select aria-label="Only channels that change" value={place} onChange={(e) => setPlace(e.target.value)}>
                <option value="">Any change</option>
                {place && !places.some(([p]) => p === place) && <option value={place}>{setting(place)[0]}</option>}
                {places.map(([p, n]) => (
                  <option key={p} value={p}>
                    {setting(p)[0]} ({count(n)})
                  </option>
                ))}
              </select>
            )}
          </div>
          <p role="status" className="hint">
            {!page
              ? "Reading the channels…"
              : `${narrowed ? `${count(matched)} of ${count(total)}` : count(total)} ${total === 1 ? "channel" : "channels"}${problems ? `. ${count(problems)} of all ${problems === 1 ? "has" : "have"} a problem` : ""}${busy ? ". Searching…" : ""}`}
          </p>
          <ul className="channels" aria-label="Channels">
            {channels.map((c) => (
              <li key={c.id}>
                <button
                  className="link code"
                  aria-current={c.id === chosen || undefined}
                  onClick={() => {
                    onChoose(c.id);
                    dialog.current?.close();
                  }}
                >
                  {c.id}
                </button>
                {c.labels.length > 0 && <span className="hint">{labelled(c.labels)}</span>}
                {c.problem ? <p className="stage-problem">{c.problem}</p> : c.total > 0 ? <Changed changes={c.changes} more={c.total - c.changes.length} step={c.id} /> : <span className="hint">Changes nothing in its own files</span>}
              </li>
            ))}
          </ul>
          {page?.more && (
            <button disabled={busy} onClick={more}>
              Show more
            </button>
          )}
        </>
      )}
      {problem && (
        <p role="alert" className="row">
          <span className="grow">The channels could not be listed. {problem}</span>
          <button onClick={() => setTries((n) => n + 1)}>Try again</button>
        </p>
      )}
    </dialog>
  );
}

/** Says which channel the screen is about, and what differs for it. */
export function ForChannel({
  channel,
  groups,
  byGroup,
  unknown,
  added,
  gone,
  problem,
  editable,
  onAnother,
  onLeave,
}: {
  channel: Channel;
  groups: string[];
  /** Variables whose value comes from a group. */
  byGroup: { key: string; source: string }[];
  unknown: string[];
  /** Steps it runs that are not in the pipeline, and those it does not run. */
  added: string[];
  gone: string[];
  problem?: string;
  editable: boolean;
  onAnother: () => void;
  onLeave: () => void;
}) {
  const { id, labels, changes, more } = channel;
  const total = changes.length + more;
  return (
    <section className="for-channel" aria-label="Channel">
      <div className="row">
        <span className="grow wrap">
          Shown for <strong className="code">{id}</strong>
          {labels.length > 0 && <span className="hint"> ({labelled(labels)})</span>}
          {editable && ". Your edits change the pipeline for every channel."}
        </span>
        <button onClick={onAnother}>Another channel</button>
        <button onClick={onLeave}>Show the pipeline alone</button>
      </div>
      {(gone.length > 0 || added.length > 0) && (
        <p>
          {gone.length > 0 && `${list(gone)} ${gone.length === 1 ? "does" : "do"} not run for it. `}
          {added.length > 0 && `It also runs ${list(added)}, which ${added.length === 1 ? "is not a step" : "are not steps"} of this pipeline.`}
        </p>
      )}
      {unknown.length > 0 && (
        <p className="problem-text">
          Its file sets {list(unknown)}, but this pipeline has no {unknown.length === 1 ? "variable of that name" : "variables of those names"}. Clinker passes over {unknown.length === 1 ? "it" : "them"}.
        </p>
      )}
      {problem && <p className="problem-text wrap">{problem}</p>}
      {total + groups.length > 0 && (
        <details>
          <summary>
            {total ? `${count(total)} ${total === 1 ? "change" : "changes"} of its own` : "No changes of its own"}
            {groups.length > 0 && `. In the ${groups.length === 1 ? "group" : "groups"} ${list(groups)}`}
          </summary>
          <Changed changes={changes} more={more} />
          {byGroup.length > 0 && (
            <ul className="files">
              {byGroup.map((o) => (
                <li key={o.key}>
                  Variable {o.key}, set by the group {o.source}
                </li>
              ))}
            </ul>
          )}
        </details>
      )}
    </section>
  );
}
