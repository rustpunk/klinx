import { useState } from "react";
import type { Edit } from "./edits";
import { Entry, Pick } from "./parts";
import { fieldsIn, fieldList, located, nameFile, naming, putIn, setEmpty, takeOut } from "./schemas";
import type { Schemas, Shared } from "./schemas";
import { at, insertItem, removeItem, scalar, setScalar } from "./yaml";
import type { Mapping, Sequence } from "./yaml";

const TYPES = ["string", "int", "float", "decimal", "bool", "date", "date_time"];

/** The fields of a file, in its own list or in one that pipelines share. */
export function SchemaFields({ schema, text, onEdit, readOnly = false }: { schema: Sequence; text: string; /** Also says which field went. */ onEdit: (next: Edit, removed?: string) => void; readOnly?: boolean }) {
  const names = fieldList(schema).map((f) => f.name);
  if (readOnly) return <FieldNames fields={fieldList(schema)} />;
  return (
    <>
      <div className="schema">
        {schema.items.map((item, i) => {
          const name = at(item.value, "name");
          const whole = at(item.value, "type");
          // A field that may be empty wraps its type.
          const inner = at(whole, "nullable");
          const type = inner ?? whole;
          if (name?.kind !== "scalar") return null;
          const plain = type?.kind === "scalar";
          return (
            <div key={i} className="schema-row">
              <Entry
                label={`Name of ${name.value}`}
                value={name.value}
                code
                check={(v) => (!v.trim() ? "Enter a name." : v !== name.value && names.includes(v) ? `${v} is already listed.` : undefined)}
                onApply={(v) => onEdit(setScalar(text, name, v, true))}
              />
              {plain && <Pick label={`Type of ${name.value}`} value={type.value} options={TYPES} onChange={(v) => onEdit(setScalar(text, type, v))} />}
              {plain && (type.value !== "string" || inner) && (
                <label className="check">
                  <input type="checkbox" aria-label={`${name.value} can be empty`} checked={!!inner} onChange={(e) => onEdit(setEmpty(text, item.value, e.target.checked))} />
                  or empty
                </label>
              )}
              <button
                className="link remove"
                aria-label={`Remove ${name.value}`}
                disabled={schema.items.length < 2}
                onClick={(e) => {
                  // The next row takes this place, unless it was the last.
                  if (i === schema.items.length - 1) e.currentTarget.parentElement?.previousElementSibling?.querySelector<HTMLElement>(".remove")?.focus();
                  onEdit(removeItem(text, schema, i), name.value);
                }}
              >
                Remove
              </button>
            </div>
          );
        })}
      </div>
      <NewField schema={schema} text={text} onEdit={onEdit} />
    </>
  );
}

function FieldNames({ fields }: { fields: { name: string; type?: string }[] }) {
  return (
    <ul className="schema">
      {fields.map((f) => (
        <li key={f.name} className="schema-row">
          <span className="code">{f.name}</span>
          <span className="hint">{f.type}</span>
        </li>
      ))}
    </ul>
  );
}

function NewField({ schema, text, onEdit }: { schema: Sequence; text: string; onEdit: (next: Edit) => void }) {
  const [name, setName] = useState("");
  const taken = fieldList(schema).map((f) => f.name);
  const problem = name && taken.includes(name.trim()) ? `${name.trim()} is already listed.` : "";
  return (
    <form
      className="row"
      onSubmit={(e) => {
        e.preventDefault();
        if (!name.trim() || problem) return;
        onEdit(insertItem(text, schema, schema.items.length - 1, `${schema.flow ? "" : "- "}{ name: ${scalar(name.trim(), true)}, type: string }`));
        setName("");
      }}
    >
      <input aria-label="Name of another field in the file" placeholder="another field" className="code" value={name} onChange={(e) => setName(e.target.value)} />
      <button disabled={!name.trim() || !!problem}>Add a field</button>
      {problem && <span className="problem-text">{problem}</span>}
    </form>
  );
}

/** The fields that a source reads, wherever they are listed. */
export function SourceFields({
  config,
  text,
  onEdit,
  schemas,
  folder,
  shared,
}: {
  config?: Mapping;
  text: string;
  onEdit: (next: Edit, removed?: string) => void;
  schemas?: Schemas;
  /** The folder that file names start from. */
  folder?: string;
  shared?: Shared;
}) {
  const schema = at(config, "schema");
  const [place, setPlace] = useState("");
  const [problem, setProblem] = useState("");
  const [busy, setBusy] = useState(false);
  if (schema?.kind === "scalar") {
    const path = located(folder, schema.value);
    const fields = schemas?.[schema.value];
    const known = path && shared?.files.includes(path);
    const listed = config && fields !== undefined ? putIn(text, config, fields) : undefined;
    return (
      <div className="stack">
        <h3>Fields</h3>
        <p>
          Listed in <span className="code">{schema.value}</span>, which other pipelines can use too.
        </p>
        {schemas && fields === undefined ? (
          <p className="problem-text">That file could not be opened.</p>
        ) : (
          <FieldNames fields={fieldsIn(fields)} />
        )}
        <div className="row">
          {known && <button onClick={() => shared!.open(path)}>Open {schema.value}</button>}
          {listed !== undefined && <button onClick={() => onEdit(listed)}>List the fields here instead</button>}
        </div>
        {fields !== undefined && listed === undefined && <p className="hint">These fields cannot be listed here by a button. Copy them in the YAML view.</p>}
        {shared && shared.files.length > 1 && (
          <OtherList shared={shared} folder={folder} now={path} onPick={(named) => onEdit(setScalar(text, schema, named, true))} />
        )}
      </div>
    );
  }
  if (schema?.kind !== "seq" || !config) return null;
  const own = takeOut(text, schema);
  // Klinx cannot take them away while something else repeats them.
  const free = nameFile(text, config, "x") !== undefined;
  const places = (shared?.places ?? []).filter((p) => naming(folder, p));
  const to = places.includes(place) ? place : places[0];
  return (
    <div className="stack">
      <h3>Fields</h3>
      <SchemaFields schema={schema} text={text} onEdit={onEdit} />
      {shared && (shared.files.length > 0 || to) && (
        <details>
          <summary>Share the fields with other pipelines</summary>
          <div className="stack tight">
            {!(free && own) && <p className="hint">These fields share a value with another part of the YAML, by <span className="code">&amp;</span> and <span className="code">*</span>. Write it out in both places first.</p>}
            {free && shared.files.length > 0 && <OtherList shared={shared} folder={folder} onPick={(named) => onEdit(nameFile(text, config, named))} />}
            {to && own && free && (
              <div className="row">
                {places.length > 1 && <Pick label="File for these fields" value={to} options={places} onChange={setPlace} code />}
                <button
                  disabled={busy}
                  onClick={() => {
                    setBusy(true);
                    setProblem("");
                    shared.create(to, own).then(
                      () => onEdit(nameFile(text, config, naming(folder, to)!)),
                      (e: Error) => setProblem(e.message),
                    ).finally(() => setBusy(false));
                  }}
                >
                  Move these fields to {places.length > 1 ? "that file" : to}
                </button>
              </div>
            )}
            {problem && (
              <span role="alert" className="problem-text">
                {problem}
              </span>
            )}
          </div>
        </details>
      )}
    </div>
  );
}

/** Choose a shared list. There can be many, so the choice is typed. */
function OtherList({ shared, folder, now, onPick }: { shared: Shared; folder?: string; now?: string; onPick: (named: string) => void }) {
  const [typed, setTyped] = useState("");
  const names = shared.files.flatMap((f) => (f === now ? [] : (naming(folder, f) ?? [])));
  const known = names.includes(typed.trim());
  if (!names.length) return null;
  return (
    <form
      className="row"
      onSubmit={(e) => {
        e.preventDefault();
        if (!known) return;
        onPick(typed.trim());
        setTyped("");
      }}
    >
      <input aria-label="Shared list of fields" placeholder={names[0]} list="shared-lists" className="code" value={typed} onChange={(e) => setTyped(e.target.value)} />
      <datalist id="shared-lists">
        {names.map((n) => (
          <option key={n} value={n} />
        ))}
      </datalist>
      <button disabled={!known}>Use this list</button>
    </form>
  );
}
