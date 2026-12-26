// Lines without separators, and where the values in them start.
import { useMemo, useState } from "react";
import { cells } from "./formats";
import type { Lines } from "./formats";
import { count } from "./words";

const SHOWN = 6;
export const PRESS = "Press the first letter of each value, in any line. Press it again to join the value with the one before.";

/** Whole numbers from 1 up, as the bytes of a line that they stand for. */
function placesIn(text: string) {
  const all = text.split(/[\s,;]+/).filter(Boolean).map(Number);
  return all.length && all.every((n, i) => Number.isSafeInteger(n) && n > (i ? all[i - 1] : 0)) ? all.map((n) => n - 1) : undefined;
}

export function Marks({ lines, starts, names, problem, of, onStarts, onUnread, onName }: {
  lines: Lines;
  starts: number[];
  names: string[];
  problem?: string;
  /** Tells several of these apart. */
  of?: string;
  onStarts: (starts: number[]) => void;
  /** Whether the places that someone types are not used yet. */
  onUnread: (unread: boolean) => void;
  onName: (start: number, name: string) => void;
}) {
  const [typed, setTyped] = useState<string>();
  const wrong = typed !== undefined && !placesIn(typed) ? "Enter whole numbers from 1 up, each larger than the one before." : problem;
  const rows = useMemo(() => lines.lines.filter((l) => l.trim()).slice(0, SHOWN).map(cells), [lines]);
  const at_ = of ? ` of ${of}` : "";
  const toggle = (at: number) => {
    setTyped(undefined);
    onUnread(false);
    onStarts(starts.includes(at) ? (starts.length > 1 ? starts.filter((s) => s !== at) : starts) : [...starts, at].sort((a, b) => a - b));
  };
  return (
    <>
      {!of && <p>{PRESS}</p>}
      <div className="scroll" role="group" aria-label={`First lines${at_ || " of the file"}`} tabIndex={0}>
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
        <span>
          Values start at these places in a line<span className="visually-hidden">{at_}</span>
        </span>
        <input
          className="code"
          inputMode="numeric"
          value={typed ?? starts.map((s) => s + 1).join(", ")}
          aria-invalid={!!wrong || undefined}
          onChange={(e) => {
            setTyped(e.target.value);
            const next = placesIn(e.target.value);
            onUnread(!next);
            if (next) onStarts(next);
          }}
          onBlur={() => placesIn(typed ?? "") && setTyped(undefined)}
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
                  <input className="code" aria-label={`Name of the value at ${start + 1}${at_}`} value={names[i]} onChange={(e) => onName(start, e.target.value)} />
                </td>
                <td>{end === Infinity ? `${count(start + 1)} on` : end === start + 1 ? count(end) : `${count(start + 1)} to ${count(end)}`}</td>
                <td className="code">{rows.map(value).filter(Boolean).slice(0, 3).join(" · ")}</td>
              </tr>
            );
          })}
        </tbody>
      </table>
    </>
  );
}
