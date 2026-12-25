// See and test a pipeline as it runs for one channel. A workspace can have
// thousands of them, so the server searches and sends a page at a time.
import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { Failed } from "./api";
import type { Channel, ChannelPage } from "./api";
import { explain } from "./host";
import type { ChannelQuery, Host, Opened } from "./host";
import { blank, give, own, release } from "./overlay";
import { Entry, Line } from "./parts";
import type { Setting } from "./pipeline";
import { count, list, setting } from "./words";
import { retyped } from "./yaml";

/** A changed file of one channel, and the one it was made from. */
type Draft = { id: string; text: string; hash: string | null; from: string };

/** The pipeline as it runs for the chosen channel, or alone. */
export function useChannel(host: Host, opened: Opened) {
  const [chosen, setChosen] = useState<Channel>();
  const [problem, setProblem] = useState("");
  const [unopened, setUnopened] = useState("");
  const [draft, setDraft] = useState<Draft>();
  const [saving, setSaving] = useState(false);
  const asked = useRef(0);
  const changed = useRef<string>(undefined);
  changed.current = draft?.id;
  const choose = useCallback(
    (id?: string, refresh = false) => {
      // Changes belong to the channel they were made for. They can also have
      // been made while the other one was on its way.
      const kept = () => {
        if (changed.current === undefined || changed.current === id) return false;
        setProblem(`You have unsaved changes for ${changed.current}. Save or discard them before you ${id === undefined ? "leave it" : `choose ${id}`}.`);
        return true;
      };
      if (kept()) return;
      const turn = ++asked.current;
      // What the user was told stays until they do something. A change that
      // stopped a save also is what brings the refresh.
      if (!refresh) setProblem("");
      setUnopened("");
      if (id === undefined) return setChosen(undefined);
      host
        .channel(opened, id)
        .then((next) => {
          if (turn === asked.current && !kept()) setChosen((was) => (was?.id === id && was.inputs_revision === next.inputs_revision ? was : next));
        })
        .catch((e) => {
          if (turn === asked.current) setUnopened(`${id} could not be opened. ${explain(e)}`);
        });
    },
    [host, opened],
  );
  const id = chosen?.id;
  const again = useCallback(() => choose(id, true), [choose, id]);
  const revision = chosen?.inputs_revision;
  const edited = draft?.text;
  const run = useMemo(() => (id && revision ? { ...opened, channel: id, inputs_revision: revision, channel_text: edited } : opened), [opened, id, revision, edited]);
  const file = chosen?.file;
  const change = (text: string) => {
    if (!file || !id) return;
    // What it was made from stays the same while others change the file.
    const from = draft ?? { hash: file.hash, from: file.text ?? blank(file.target) };
    // While it is being saved, going back to the old text is a change too.
    setDraft(text === from.from && !saving ? undefined : { id, hash: from.hash, from: from.from, text });
  };
  const save = async () => {
    if (!id || !draft) return;
    setSaving(true);
    setProblem("");
    setUnopened("");
    let written = false;
    try {
      // A reply can be lost, or report a problem, after the file was written.
      // The file itself says whether that happened.
      const unsure = await host.saveChannel(opened, id, draft.text, draft.hash).then(
        () => void (written = true),
        (e) => {
          if (e instanceof Failed && e.status !== 409 && e.status < 500) throw e;
          return { e };
        },
      );
      const next = await host.channel(opened, id).catch((e) => {
        throw unsure ? unsure.e : e;
      });
      if (unsure && next.file?.text !== draft.text) throw unsure.e;
      asked.current++;
      // Both at once, so nothing is tested with the old file in between.
      setChosen(next);
      setUnopened("");
      setDraft((now) => {
        if (!now || now.text === draft.text) return undefined;
        // It was changed further meanwhile, and goes on from what was saved
        // unless someone else has written the file since.
        const { text, hash } = next.file ?? {};
        return text === draft.text ? { ...now, hash: hash ?? null, from: text } : now;
      });
    } catch (e) {
      setDraft((now) => (now?.text === now?.from ? undefined : now));
      const status = e instanceof Failed ? e.status : 0;
      if (written) setProblem(`The settings of ${id} were saved, but could not be read again. Save once more to go on.`);
      else setProblem(
        `The settings of ${id} were not saved. ${
          status === 409 ? "Someone else changed them since you started. Copy what you need, discard your changes and start again." : status === 400 ? "Its file must be complete and name this pipeline as its target." : explain(e)
        }`,
      );
    }
    setSaving(false);
  };
  return { chosen, choose, again, problem: problem || unopened, run, draft, change, save, saving, discard: () => (setDraft(undefined), setProblem(""), setUnopened("")) };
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
export function ChooseChannel({ host, opened, chosen, onChoose, onCheck, onClose }: { host: Host; opened: Opened; chosen?: string; onChoose: (id: string) => void; onCheck?: (query: ChannelQuery) => void; onClose: () => void }) {
  const dialog = useRef<HTMLDialogElement>(null);
  const [words, setWords] = useState("");
  const [place, setPlace] = useState("");
  const [value, setValue] = useState<string>();
  const [page, setPage] = useState<ChannelPage>();
  const [busy, setBusy] = useState(true);
  const [problem, setProblem] = useState("");
  const [tries, setTries] = useState(0);
  const [adding, setAdding] = useState(false);
  const search = useRef<HTMLInputElement>(null);
  useEffect(() => {
    dialog.current?.showModal();
    // Opening moves the focus to the first button.
    search.current?.focus();
  }, []);
  const query = useMemo(() => ({ words, place: place || undefined, value }), [words, place, value]);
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
      // Not one request for every letter, also while the first list is read.
      page || words ? 200 : 0,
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
  const { pipeline, channels = [], total = 0, matched = 0, problems = 0, places = [], values = [], hidden_values = 0 } = page ?? { pipeline: undefined };
  const narrowed = !!words.trim() || !!place;
  return (
    <dialog ref={dialog} className="tall" aria-labelledby="channels" onClose={onClose}>
      <div className="row">
        <h2 id="channels" className="grow">
          {adding ? "New channel" : "Choose a channel"}
        </h2>
        {opened.edit_channels && pipeline && !adding && !page?.full && <button onClick={() => setAdding(true)}>New channel</button>}
        <button onClick={() => dialog.current?.close()}>Close</button>
      </div>
      {adding ? (
        <NewChannel
          host={host}
          opened={opened}
          onBack={() => setAdding(false)}
          onMade={(id) => {
            onChoose(id);
            dialog.current?.close();
          }}
        />
      ) : null}
      {page?.stopped && !adding && <p className="problem-text wrap">{page.stopped}</p>}
      {opened.edit_channels && page?.full && !page.stopped && !adding && (
        <p className="hint">No channel can be added. clinker.toml lists {count(page.full)} channels, pipelines and other files, and this version of Clinker accepts no more.</p>
      )}
      {adding || (page?.stopped && pipeline === null) ? null : page && pipeline === null ? (
        <p>The workspace file, clinker.toml, does not list this pipeline, so no channel can run it.</p>
      ) : page && !total ? (
        <p>No channel runs this pipeline yet. A channel is one customer, site or account that runs it with settings of its own.</p>
      ) : (
        <>
          <p className="hint">Klinx then shows and tests this pipeline with the settings of that channel.</p>
          <div className="row">
            <input
              ref={search}
              className="grow"
              type="search"
              aria-label="Find a channel by its name or a label"
              placeholder="Name or label"
              value={words}
              onChange={(e) => setWords(e.target.value)}
            />
            {(places.length > 0 || place) && (
              <select aria-label="Only channels that change" value={place} onChange={(e) => {
                  setPlace(e.target.value);
                  setValue(undefined);
                }}
              >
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
          {place && values.length > 0 && (
            <div className="values" role="group" aria-label={`Values of ${setting(place)[0]}`}>
              {values.map(([v, n]) => (
                <button key={v} aria-pressed={v === value} onClick={() => setValue(v === value ? undefined : v)}>
                  <span className="code">{setting(place, v)[1] || (v ? "changed" : "empty")}</span> in {count(n)} {n === 1 ? "channel" : "channels"}
                </button>
              ))}
              {hidden_values > 0 && <span className="hint">and {count(hidden_values)} other values</span>}
              {values[0][1] > 1 && <span className="hint">Channels that belong together can get a value from a group, so it is written only once.</span>}
            </div>
          )}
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
          <div className="row">
            {page?.more && (
              <button disabled={busy} onClick={more}>
                Show more
              </button>
            )}
            {onCheck && matched > 0 && (
              <button
                disabled={busy}
                onClick={() => {
                  onCheck(query);
                  dialog.current?.close();
                }}
              >
                {`Check the pipeline for ${narrowed ? `these ${count(matched)}` : `all ${count(matched)}`}`}
              </button>
            )}
          </div>
        </>
      )}
      {problem && !adding && (
        <p role="alert" className="row">
          <span className="grow">The channels could not be listed. {problem}</span>
          <button onClick={() => setTries((n) => n + 1)}>Try again</button>
        </p>
      )}
    </dialog>
  );
}

const NAME = /^[A-Za-z0-9_-]+(\.[A-Za-z0-9_-]+)*$/;
/** Windows keeps these for devices, also with an ending. */
const KEPT = /^(con|prn|aux|nul|com[1-9]|lpt[1-9])(\.|$)/i;

/** Name a new channel for this pipeline, and say what is known about it. */
function NewChannel({ host, opened, onBack, onMade }: { host: Host; opened: Opened; onBack: () => void; onMade: (id: string) => void }) {
  const [id, setId] = useState("");
  const [labels, setLabels] = useState<[string, string][]>([["", ""]]);
  const [busy, setBusy] = useState(false);
  const [problem, setProblem] = useState("");
  const name = id.trim();
  const given = labels.map(([k, v]): [string, string] => [k.trim(), v.trim()]).filter(([k, v]) => k || v);
  const wrong = name && !NAME.test(name) ? "Use letters without accents, numbers, _ and -. A dot can stand between two parts." : KEPT.test(name) ? "Windows does not allow a folder of this name." : undefined;
  const half = given.some(([k, v]) => !k || !v);
  const twice = given.find(([k], i) => given.findIndex(([other]) => other === k) < i)?.[0];
  const put = (at: number, next: [string, string]) => setLabels((all) => all.map((l, i) => (i === at ? next : l)));
  const add = async (e: React.FormEvent) => {
    e.preventDefault();
    if (!name || wrong || half || twice) return;
    setBusy(true);
    setProblem("");
    try {
      await host.createChannel(opened, name, given);
      onMade(name);
    } catch (error) {
      const status = error instanceof Failed ? error.status : 0;
      setProblem(
        status === 409
          ? `${name} was not added. There is a channel or a folder of that name already.`
          : status === 400
            ? `${name} was not added. The workspace file, clinker.toml, is written in a way that Klinx cannot add to.`
            : `${name} was not added. ${explain(error)}`,
      );
      setBusy(false);
    }
  };
  return (
    <form className="stack" onSubmit={add}>
      <p>A channel is one customer, site or account that runs this pipeline with settings of its own. You can change those once it is there.</p>
      <label className="stack tight">
        <span>Name</span>
        <input className="code" value={id} autoFocus autoComplete="off" spellCheck={false} aria-invalid={!!wrong || undefined} aria-describedby={wrong ? "channel-name" : undefined} onChange={(e) => setId(e.target.value)} />
      </label>
      {wrong && (
        <p id="channel-name" className="problem-text">
          {wrong}
        </p>
      )}
      <fieldset className="stack tight">
        <legend>Labels</legend>
        <span className="hint">For example region: north. Groups of channels that share settings are chosen by their labels, and you can search for them.</span>
        {labels.map(([k, v], i) => (
          <div key={i} className="row label-row">
            <input aria-label={`Label ${i + 1}`} value={k} onChange={(e) => put(i, [e.target.value, v])} />
            <input aria-label={`Value of label ${i + 1}`} value={v} onChange={(e) => put(i, [k, e.target.value])} />
            <button type="button" aria-label={`Remove label ${i + 1}`} disabled={labels.length === 1} onClick={() => setLabels((all) => all.filter((_, n) => n !== i))}>
              Remove
            </button>
          </div>
        ))}
        <div className="row">
          <button type="button" disabled={labels.length >= 20} onClick={() => setLabels((all) => [...all, ["", ""]])}>
            Another label
          </button>
        </div>
      </fieldset>
      {(half || twice) && <p className="hint">{twice ? `Two labels are called ${twice}.` : "A label needs a name and a value."}</p>}
      {problem && (
        <p role="alert" className="problem-text">
          {problem}
        </p>
      )}
      <div className="row">
        <button className="primary" disabled={busy || !name || !!wrong || half || !!twice}>
          {busy ? "Adding…" : "Add channel"}
        </button>
        <button type="button" disabled={busy} onClick={onBack}>
          Back
        </button>
      </div>
    </form>
  );
}

const numeric = (type: string) => (/^int/.test(type) ? /^-?\d+$/ : /^(float|decimal|number)/.test(type) ? /^-?\d+(\.\d+)?$/ : undefined);

/** What one channel sets for this pipeline: a form, and its file. */
function Settings({ channel, text, settings, byGroup, onChange, onRefused }: { channel: Channel; text: string; settings: Setting[]; byGroup: { key: string; source: string }[]; onChange: (text: string) => void; onRefused: () => void }) {
  const [raw, setRaw] = useState(false);
  const make = (next?: string) => (next === undefined ? onRefused() : onChange(next));
  return (
    <div className="channel-settings stack">
      {settings.map((s) => {
        const mine = own(text, s.name);
        const wide = channel.changes.find((c) => c.shared && c.place === `vars.static.${s.name}`);
        const group = byGroup.find((o) => o.key === s.name)?.source;
        const usual = wide ? `All pipelines of ${channel.id} use ${wide.value}.` : group ? `The group ${group} sets it.` : `The pipeline uses ${s.value ?? "no value"}.`;
        const number = numeric(s.type);
        return (
          <Line key={s.name} label={s.name}>
            <div className="row">
              <Entry
                label={`${s.name} for ${channel.id}`}
                value={mine ?? ""}
                placeholder="Not changed"
                code
                check={(v) => (v.trim() && number && !number.test(v.trim()) ? "Enter a number." : undefined)}
                onApply={(v) => make(v.trim() ? give(text, s, v) : mine === undefined ? text : release(text, s.name))}
              />
              {mine !== undefined && <button onClick={() => make(release(text, s.name))}>Remove its own value</button>}
            </div>
            <span className="hint">{mine === undefined ? usual : `Its own value. ${wide || group ? usual : `The pipeline uses ${s.value ?? "no value"}.`}`}</span>
          </Line>
        );
      })}
      {!settings.length && <p className="hint">This pipeline has no shared settings, so there is no value that a channel could change here.</p>}
      <div className="row">
        <button aria-expanded={raw} onClick={() => setRaw(!raw)}>
          {raw ? "Hide its file" : "Edit its file"}
        </button>
        <span className="hint grow wrap">
          {channel.file!.path}
          {channel.file!.text === null && ", which is made when you save"}
        </span>
      </div>
      {raw && <textarea className="code" aria-label={`File of ${channel.id} for this pipeline`} spellCheck={false} rows={Math.min(16, text.split("\n").length + 1)} value={text} onChange={(e) => onChange(retyped(text, e.target.value))} />}
    </div>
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
  settings,
  edit,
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
  /** The shared settings of the pipeline, which a channel can change. */
  settings: Setting[];
  edit: Pick<ReturnType<typeof useChannel>, "draft" | "change" | "save" | "saving" | "discard">;
  onAnother: () => void;
  onLeave: () => void;
}) {
  const { id, labels, changes, more } = channel;
  const total = changes.length + more;
  const { draft, change, save, saving, discard } = edit;
  const file = editable ? channel.file : undefined;
  const [changing, setChanging] = useState(false);
  const [refused, setRefused] = useState(false);
  const text = draft?.text ?? (file ? (file.text ?? blank(file.target)) : "");
  useEffect(() => setRefused(false), [text]);
  useEffect(() => setChanging(false), [id]);
  // The button that was pressed is gone after a choice, a save or a discard.
  const place = useRef<HTMLElement>(null);
  useEffect(() => {
    if (document.activeElement === document.body) place.current?.focus();
  }, [id, !draft]);
  return (
    <section ref={place} tabIndex={-1} className="for-channel" aria-label="Channel">
      <div className="row">
        <span className="grow wrap">
          Shown for <strong className="code">{id}</strong>
          {labels.length > 0 && <span className="hint"> ({labelled(labels)})</span>}
          {editable && ". Edits of steps change the pipeline for every channel."}
        </span>
        {draft ? (
          <>
            <button className="primary" disabled={saving} onClick={() => void save()}>
              {saving ? "Saving…" : `Save for ${id}`}
            </button>
            <button disabled={saving} onClick={discard}>
              Discard
            </button>
          </>
        ) : (
          <>
            <button onClick={onAnother}>Another channel</button>
            <button onClick={onLeave}>Show the pipeline alone</button>
          </>
        )}
        {file && (
          <button aria-expanded={changing} onClick={() => setChanging(!changing)}>
            {changing ? "Hide its settings" : "Change its settings"}
          </button>
        )}
      </div>
      {draft && <p className="hint">The counts below already use your changes for {id}. Other channels keep their settings.</p>}
      {changing && file && <Settings channel={channel} text={text} settings={settings} byGroup={byGroup} onChange={change} onRefused={() => setRefused(true)} />}
      {refused && (
        <p role="alert" className="problem-text">
          Klinx cannot make this change without guessing. Edit the file of {id} instead.
        </p>
      )}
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
            {draft && "Before your changes: "}
            {total ? `${count(total)} ${total === 1 ? "change" : "changes"} of its own` : draft ? "no changes of its own" : "No changes of its own"}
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
