import { useEffect, useMemo, useRef, useState } from "react";
import { cells, fixedLayout, recognise, suggestedStarts } from "./formats";
import type { Found, Lines, Reading } from "./formats";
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
      if (found.lines || found.readings.length !== 1 || !found.readings[0].layout().columns.length) setAsked({ file: file.name, found, given });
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
  const { lines, readings } = found;
  const [columns, setColumns] = useState(!!lines);
  return (
    // The dialog that this one opens from must not close with it.
    <dialog
      ref={dialog}
      aria-labelledby="file-records"
      className={lines ? "wide" : undefined}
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
      {lines && readings.length > 0 && (
        <Pick
          label="How the file is laid out"
          value={columns ? "columns" : "single"}
          options={[
            ["columns", "Each value starts at a fixed place in its line"],
            ["single", "Each line is one value, and the first line names it"],
          ]}
          onChange={(v) => setColumns(v === "columns")}
        />
      )}
      {lines && columns ? <Columns lines={lines} onUse={onUse} /> : <Choose readings={readings} onUse={onUse} />}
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

const SHOWN = 6;
const fits = /^[A-Za-z_]\w*$/;

/** Mark where the values of each line start, and name them. */
function Columns({ lines, onUse }: { lines: Lines; onUse: (layout: Layout) => void }) {
  const [starts, setStarts] = useState(() => suggestedStarts(lines));
  const [typed, setTyped] = useState<string>();
  // Names stay with the place where a column starts.
  const [names, setNames] = useState<{ [start: number]: string }>({});
  const shown = starts.map((s, i) => names[s] ?? `field_${i + 1}`);
  const layout = useMemo(() => fixedLayout(lines, starts, starts.map(String)), [lines, starts]);
  const from = (text: string) => {
    const all = text.split(/[\s,;]+/).filter(Boolean).map(Number);
    return all.length && all.every((n, i) => Number.isSafeInteger(n) && n > (i ? all[i - 1] : 0)) ? all.map((n) => n - 1) : undefined;
  };
  const wrong = typed !== undefined && !from(typed) ? "Enter whole numbers from 1 up, each larger than the one before." : typeof layout === "string" ? layout : undefined;
  const unnamed = shown.find((n) => !fits.test(n));
  const twice = shown.find((n, i) => shown.indexOf(n) < i);
  const naming = unnamed !== undefined ? "Use letters, numbers and _ in the names of fields." : twice && `Two fields are called ${twice}.`;
  const rows = useMemo(() => lines.lines.filter((l) => l.trim()).slice(0, SHOWN).map(cells), [lines]);
  const toggle = (at: number) => {
    setTyped(undefined);
    setStarts((old) => (old.includes(at) ? (old.length > 1 ? old.filter((s) => s !== at) : old) : [...old, at].sort((a, b) => a - b)));
  };
  return (
    <>
      <p>Press the first letter of each value, in any line. Press it again to join the value with the one before.</p>
      <div className="scroll" role="group" aria-label="First lines of the file" tabIndex={0}>
        <div className="lines code">
          {rows.map((row, r) => (
            <div key={r}>
              {row.map((c) => {
                const column = starts.filter((s) => s <= c.at).length - 1;
                return (
                  // The box below does the same from the keyboard.
                  <span key={c.at} style={{ width: `${c.size}ch` }} className={`${column < 0 ? "outside" : column % 2 ? "odd" : "even"}${starts.includes(c.at) ? " start" : ""}`} onClick={() => toggle(c.at)}>
                    {c.c}
                  </span>
                );
              })}
            </div>
          ))}
        </div>
      </div>
      <label className="stack tight">
        <span>Values start at these places in a line</span>
        <input
          className="code"
          inputMode="numeric"
          value={typed ?? starts.map((s) => s + 1).join(", ")}
          aria-invalid={!!wrong || undefined}
          onChange={(e) => {
            setTyped(e.target.value);
            const next = from(e.target.value);
            if (next) setStarts(next);
          }}
          onBlur={() => from(typed ?? "") && setTyped(undefined)}
        />
      </label>
      {wrong && (
        <p role="alert" className="problem-text">
          {wrong}
        </p>
      )}
      <table className="named">
        <thead>
          <tr>
            <th scope="col">Name</th>
            <th scope="col">Places</th>
            <th scope="col">First values</th>
          </tr>
        </thead>
        <tbody>
          {starts.map((start, i) => {
            const end = starts[i + 1] ?? Infinity;
            const value = (row: ReturnType<typeof cells>) => row.filter((c) => c.at >= start && c.at < end).map((c) => c.c).join("").trim();
            return (
              <tr key={start}>
                <td>
                  <input className="code" aria-label={`Name of the value at ${start + 1}`} value={shown[i]} onChange={(e) => setNames({ ...names, [start]: e.target.value })} />
                </td>
                <td>{end === Infinity ? `${count(start + 1)} on` : end === start + 1 ? count(end) : `${count(start + 1)} to ${count(end)}`}</td>
                <td className="code">{rows.map(value).filter(Boolean).slice(0, 3).join(" · ")}</td>
              </tr>
            );
          })}
        </tbody>
      </table>
      {naming && (
        <p role="alert" className="problem-text">
          {naming}
        </p>
      )}
      <div className="row">
        <button className="primary" disabled={!!wrong || !!naming} onClick={() => typeof layout !== "string" && onUse({ ...layout, columns: layout.columns.map((c, i) => ({ ...c, name: shown[i] })) })}>
          Use this file
        </button>
      </div>
    </>
  );
}
