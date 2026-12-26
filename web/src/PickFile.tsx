import { useEffect, useMemo, useRef, useState } from "react";
import { fixedLayout, recognise, suggestedStarts } from "./formats";
import type { Found, Lines, Reading } from "./formats";
import { Kinds } from "./Kinds";
import { Marks } from "./Marks";
import { Pick } from "./parts";
import { MOST_BYTES, contentOf } from "./start";
import type { Given, Layout } from "./start";
import { count, unit } from "./words";

type Asked = { file: string; found: Found; given: Given };

/** Takes one file, finds out how its records are laid out, and hands both on.
 * Asks only what the file leaves open. */
export function PickFile({ label, primary, onPick }: { label: string; primary?: boolean; onPick: (file: string, layout: Layout, given: Given) => void }) {
  const [problem, setProblem] = useState("");
  const [asked, setAsked] = useState<Asked>();
  const load = async (file?: File) => {
    if (!file) return;
    if (file.size > MOST_BYTES) return setProblem("Choose a file smaller than 24 MB.");
    try {
      const sent = await contentOf(file);
      const found = recognise(file.name, sent.text, sent.latin1);
      const given = { name: file.name, data: { files: [sent] } };
      setProblem("");
      if (found.lines || found.rows || found.readings.length !== 1 || !found.readings[0].layout().columns.length) setAsked({ file: file.name, found, given });
      else onPick(file.name, found.readings[0].layout(), given);
    } catch (e) {
      setProblem((e as Error).message);
    }
  };
  return (
    <>
      <label className={primary ? "button primary" : "button"}>
        {label}
        <input
          type="file"
          className="visually-hidden"
          onChange={(e) => {
            void load(e.target.files?.[0]);
            // The same file can be chosen again after it was corrected.
            e.target.value = "";
          }}
        />
      </label>
      {problem && (
        <span role="alert" className="problem-text">
          {problem}
        </span>
      )}
      {asked && (
        <Ask
          {...asked}
          onClose={() => setAsked(undefined)}
          onUse={(layout) => {
            setAsked(undefined);
            onPick(asked.file, layout, asked.given);
          }}
        />
      )}
    </>
  );
}

function Ask({ file, found, onUse, onClose }: Asked & { onUse: (layout: Layout) => void; onClose: () => void }) {
  const dialog = useRef<HTMLDialogElement>(null);
  useEffect(() => dialog.current?.showModal(), []);
  const { lines, rows, mark, readings } = found;
  type Way = "kinds" | "columns" | "single";
  const [way, setWay] = useState<Way>(mark ? "kinds" : lines ? "columns" : "single");
  const ways: [Way, string][] = [
    ...(lines ? [["columns", "Each value starts at a fixed place in its line"] as [Way, string]] : []),
    ...(lines || rows ? [["kinds", `It has several kinds of ${rows ? "row" : "line"}`] as [Way, string]] : []),
    ...(readings.length ? [["single", rows ? "All rows are alike, and the first one names the columns" : "Each line is one value, and the first line names it"] as [Way, string]] : []),
  ];
  return (
    // The dialog that this one opens from must not close with it.
    <dialog
      ref={dialog}
      aria-labelledby="file-records"
      className={lines || rows ? "wide" : undefined}
      onClose={(e) => {
        e.stopPropagation();
        onClose();
      }}
    >
      <div className="row">
        <h2 id="file-records" className="grow">
          Records of <span className="code">{file}</span>
        </h2>
        <button onClick={() => dialog.current?.close()}>Cancel</button>
      </div>
      {(lines || rows) && ways.length > 1 && <Pick label="How the file is laid out" value={way} options={ways} onChange={(v) => setWay(v as Way)} />}
      {way === "kinds" && (lines || rows) ? (
        <Kinds file={rows ? { rows } : { lines: lines! }} suggested={mark} onUse={onUse} />
      ) : lines && way === "columns" ? (
        <Columns lines={lines} onUse={onUse} />
      ) : (
        <Choose readings={readings} onUse={onUse} />
      )}
    </dialog>
  );
}

const MOST_NAMED = 12;

function Choose({ readings, onUse }: { readings: Reading[]; onUse: (layout: Layout) => void }) {
  const [chosen, setChosen] = useState(0);
  const layout = useMemo(() => readings[chosen].layout(), [readings, chosen]);
  const names = layout.columns.map((c) => c.name);
  return (
    <>
      {readings.length > 1 && (
        <fieldset className="stack tight">
          <legend>The file has lists inside each other. Make one record for each</legend>
          {readings.map((r, i) => (
            <label key={r.each} className="row">
              <input type="radio" name="reading" checked={i === chosen} onChange={() => setChosen(i)} />
              <span>
                {r.each} <span className="hint">({count(r.records)} {unit("source", r.records)})</span>
              </span>
            </label>
          ))}
        </fieldset>
      )}
      <p>
        {layout.split && "The values around it are repeated in each of its records. "}
        {names.length ? "Fields: " : "These records have no fields."}
        <span className="code">{names.slice(0, MOST_NAMED).join(", ")}</span>
        {names.length > MOST_NAMED && ` and ${count(names.length - MOST_NAMED)} more`}
      </p>
      <div className="row">
        <button className="primary" disabled={!names.length} onClick={() => onUse(layout)}>
          Use this file
        </button>
      </div>
    </>
  );
}

const fits = /^[A-Za-z_]\w*$/;

/** Mark where the values of each line start, and name them. */
function Columns({ lines, onUse }: { lines: Lines; onUse: (layout: Layout) => void }) {
  const [starts, setStarts] = useState(() => suggestedStarts(lines));
  const [unread, setUnread] = useState(false);
  // Names stay with the place where a column starts.
  const [names, setNames] = useState<{ [start: number]: string }>({});
  const shown = starts.map((s, i) => names[s] ?? `field_${i + 1}`);
  const layout = useMemo(() => fixedLayout(lines, starts, starts.map(String)), [lines, starts]);
  const unnamed = shown.find((n) => !fits.test(n));
  const twice = shown.find((n, i) => shown.indexOf(n) < i);
  const naming = unnamed !== undefined ? "Use letters, numbers and _ in the names of fields." : twice && `Two fields are called ${twice}.`;
  return (
    <>
      <Marks lines={lines} starts={starts} names={shown} problem={typeof layout === "string" ? layout : undefined} onStarts={setStarts} onUnread={setUnread} onName={(start, name) => setNames({ ...names, [start]: name })} />
      {naming && (
        <p role="alert" className="problem-text">
          {naming}
        </p>
      )}
      <div className="row">
        <button className="primary" disabled={unread || typeof layout === "string" || !!naming} onClick={() => typeof layout !== "string" && onUse({ ...layout, columns: layout.columns.map((c, i) => ({ ...c, name: shown[i] })) })}>
          Use this file
        </button>
      </div>
    </>
  );
}
