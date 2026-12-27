// Set up a file with several kinds of record: what tells them apart, what each
// is for, and its values.
import { useMemo, useState } from "react";
import type { Lines } from "./formats";
import { linesSaid, sort } from "./mixed";
import type { Kind, Mark, Role, Rows, Said } from "./mixed";
import { Marks, PRESS } from "./Marks";
import { Entry, Pick } from "./parts";
import type { Layout } from "./start";
import { count } from "./words";

const FOR: { [r in Role]: string } = {
  records: "Records",
  header: "A header that rules can read",
  trailer: "The end, with the number of records",
  names: "Names of the columns",
};
const SAYS: { [r in Role]?: string } = {
  header: "It is not a record itself.",
  trailer: "Clinker checks that number. It is not a record itself.",
  names: "Clinker skips it.",
};
const number = (v: string) => (/^[1-9]\d{0,5}$/.test(v.trim()) ? undefined : "Enter a whole number from 1 up.");

export function Kinds({ file, suggested, onUse }: { file: { lines: Lines } | { rows: Rows }; suggested?: Mark; onUse: (layout: Layout) => void }) {
  const rows = "rows" in file ? file.rows : undefined;
  const [mark, setMark] = useState<Mark>(suggested ?? { start: 0, width: 1 });
  const [said, setSaid] = useState<{ [tag: string]: Said }>({});
  const [unread, setUnread] = useState<string[]>([]);
  const { kinds, unmarked, problem, layout } = useMemo(() => sort(file, mark, said), [file, mark, said]);
  const say = (tag: string, more: Said) => setSaid((old) => ({ ...old, [tag]: { ...old[tag], ...more } }));
  // What was said about the kinds before is about other lines now.
  const move = (to: Mark) => {
    setMark(to);
    setSaid({});
    setUnread([]);
  };
  const shortest = rows ? Math.min(...rows.rows.map((r) => r.length), 10) : 0;
  return (
    <>
      <div className="row">
        {rows ? (
          <label className="row">
            <span>The kind of a row is in column</span>
            <Pick label="Column with the kind of a row" value={String(mark.start)} options={Array.from({ length: Math.max(shortest, mark.start + 1) }, (_, i) => [String(i), count(i + 1)] as const)} onChange={(v) => move({ start: Number(v), width: 1 })} />
          </label>
        ) : (
          <span className="place">
            <span>The kind of a line is at place</span>
            <Entry label="First place of the kind of a line" value={String(mark.start + 1)} code check={number} onApply={(v) => move({ ...mark, start: Number(v) - 1 })} />
            <span>length</span>
            <Entry label="Length of the kind of a line" value={String(mark.width)} code check={number} onApply={(v) => move({ ...mark, width: Number(v) })} />
          </span>
        )}
      </div>
      {unmarked > 0 && kinds.length > 0 && (
        <p>
          {linesSaid(unmarked, !!rows)} {unmarked === 1 ? "has" : "have"} nothing there. Clinker rejects {unmarked === 1 ? "it" : "them"}.
        </p>
      )}
      {!rows && kinds.length > 0 && <p>{PRESS}</p>}
      {kinds.map((kind) => (
        <OneKind
          key={`${mark.start} ${mark.width} ${kind.tag}`}
          kind={kind}
          file={file}
          mark={mark}
          onSay={(more) => say(kind.tag, more)}
          names={said[kind.tag]?.names ?? {}}
          onUnread={(is) => setUnread((old) => (old.includes(kind.tag) === is ? old : is ? [...old, kind.tag] : old.filter((t) => t !== kind.tag)))}
        />
      ))}
      {problem && (
        <p role="alert" className="problem-text">
          {problem}
        </p>
      )}
      <div className="row">
        <button className="primary" disabled={!!problem || unread.length > 0 || kinds.some((k) => k.problem)} onClick={() => onUse(layout)}>
          Use this file
        </button>
      </div>
    </>
  );
}

function OneKind({ kind, file, mark, names, onSay, onUnread }: { kind: Kind; file: { lines: Lines } | { rows: Rows }; mark: Mark; names: { [place: number]: string }; onSay: (more: Said) => void; onUnread: (unread: boolean) => void }) {
  const { tag, id, at, role, roles, columns, starts, count: counts, problem } = kind;
  const rows = "rows" in file ? file.rows : undefined;
  const lines = useMemo(() => {
    if (!("lines" in file)) return;
    const all = file.lines.lines.filter((l) => l.trim());
    return { crlf: file.lines.crlf, lines: at.map((i) => all[i]) };
  }, [file, at]);
  const rename = (place: number, name: string) => onSay({ names: { ...names, [place]: name } });
  const own = columns.length ? columns.map((c) => c.name) : starts.map((s, i) => names[s] ?? `${id}_${i + 1}`.toLowerCase());
  return (
    <section className="stack kind-of" aria-label={`Kind ${tag}`}>
      <h3>
        <span className="code">{tag}</span> <span className="hint">{linesSaid(at.length, !!rows)}</span>
      </h3>
      <div className="row">
        {roles.length > 1 && <Pick label={`What ${tag} is`} value={role} options={roles.map((r) => [r, FOR[r]] as const)} onChange={(v) => onSay({ role: v as Role })} />}
        {role !== "names" && (
          <label className="row">
            <span>Call it</span>
            <input className="code" aria-label={`Name of the kind ${tag}`} value={id} onChange={(e) => onSay({ id: e.target.value })} />
          </label>
        )}
      </div>
      {SAYS[role] && (
        <p className="hint">
          {role === "trailer" && counts && (
            <>
              The number is in <span className="code">{counts}</span>.{" "}
            </>
          )}
          {SAYS[role]}
        </p>
      )}
      {role !== "names" && lines && <Marks lines={lines} starts={starts} names={own} of={tag} onStarts={(next) => onSay({ starts: next })} onUnread={onUnread} onName={rename} />}
      {role !== "names" && rows && (
        <table className="named">
          <thead>
            <tr>
              <th scope="col">Name</th>
              <th scope="col">First values</th>
            </tr>
          </thead>
          <tbody>
            {starts.map((c, i) => (
              <tr key={c}>
                <td>{c === mark.start ? <span className="code">{own[i]}</span> : <input className="code" aria-label={`Name of the value in column ${c + 1} of ${tag}`} value={own[i]} onChange={(e) => rename(c, e.target.value)} />}</td>
                <td className="code">
                  {at
                    .slice(0, 6)
                    .map((r) => (rows.rows[r][c] ?? "").trim())
                    .filter(Boolean)
                    .slice(0, 3)
                    .join(" · ")}
                </td>
              </tr>
            ))}
          </tbody>
        </table>
      )}
      {problem && (
        <p role="alert" className="problem-text">
          {problem}
        </p>
      )}
    </section>
  );
}
