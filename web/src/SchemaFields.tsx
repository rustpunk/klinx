import { useState } from "react";
import type { Edit } from "./edits";
import { Entry, Line, Pick } from "./parts";
import { fieldList, findsBy, located, nameFile, naming, placesOf, putIn, recordKinds, setEmpty, setNames, setPlace, takeOut } from "./schemas";
import type { Finds, RecordKind, Schemas, Shared } from "./schemas";
import { count } from "./words";
import { at, insertItem, parse, removeItem, scalar, setScalar, stated, string } from "./yaml";
import type { Mapping, Sequence, Yaml } from "./yaml";

const TYPES = ["string", "int", "float", "decimal", "bool", "date", "date_time"];
/** What a row has a control for. */
const SHOWN = ["name", "source_name", "type", "multiple", "start", "width", "end"];

const number = (v: string) => (/^[1-9]\d{0,5}$/.test(v.trim()) ? undefined : "Enter a whole number from 1 up.");

/** What else the list says about a field, which only the YAML can change. */
function besides(item: Mapping, split?: string) {
  const several = string(item, "multiple") === "true" ? [split === undefined ? "a list of values" : `a list of values, split at ${split}`] : [];
  const more = item.pairs.filter((p) => !SHOWN.includes(p.key));
  return [...several, ...more.map((p) => (p.value?.kind === "scalar" ? `${p.key} ${p.value.value}` : `${p.key} in the YAML`))].join(", ");
}

type Rows = {
  schema: Sequence;
  text: string;
  /** Also says which field went. */
  onEdit: (next: Edit, removed?: string) => void;
  readOnly?: boolean;
  finds?: Finds;
  /** What stands between the values of a field that has several. */
  splits?: { [field: string]: string };
  /** Fields that number the records which one record is split into. */
  numbering?: string[];
  /** Fields that other settings of the file name, so they keep their names. */
  kept?: (string | undefined)[];
  /** Whether names in the file can lead further in, and so are always shown. */
  nested?: boolean;
  /** Tells apart lists that stand in one form. */
  of?: string;
};

/** The fields of a file, in its own list or in one that pipelines share. */
export function SchemaFields({ schema, text, onEdit, readOnly = false, finds = "any", splits = {}, numbering = [], kept = numbering, nested = false, of }: Rows) {
  const names = fieldList(schema).map((f) => f.name);
  if (readOnly) return <FieldNames schema={schema} />;
  const places = finds === "place" ? placesOf(schema) : undefined;
  const at_ = of ? ` of ${of}` : "";
  return (
    <>
      <div className="schema">
        {schema.items.map((item, i) => {
          const name = at(item.value, "name");
          const whole = at(item.value, "type");
          // A field that may be empty wraps its type.
          const inner = at(whole, "nullable");
          const type = inner ?? whole;
          if (name?.kind !== "scalar" || item.value?.kind !== "map") return null;
          const field = item.value;
          const plain = type?.kind === "scalar";
          const inFile = stated(field, name.value, "source_name");
          const place = places?.[i];
          const more = besides(field, splits[inFile ?? name.value] ?? splits[name.value]);
          const numbers = numbering.includes(name.value);
          return (
            <div key={i} className="schema-row">
              <Entry
                label={`Name of ${name.value}${at_}`}
                value={name.value}
                code
                check={(v) => (!v.trim() ? "Enter a name." : kept.includes(name.value) ? `Another setting of this file uses ${name.value}. Change both in the YAML.` : v !== name.value && names.includes(v) ? `${v} is already listed.` : undefined)}
                // The file still has the old name, so the field is read from that.
                onApply={(v) => onEdit(finds === "name" && inFile !== undefined && !numbers ? setNames(text, field, v, inFile) : setScalar(text, name, v, true))}
              />
              {finds === "name" && inFile !== undefined && !numbers && (nested || inFile !== name.value) && (
                <label className="in-file">
                  <span>from</span>
                  <Entry label={`Name of ${name.value} in the file`} value={inFile} code check={(v) => (v.trim() ? undefined : "Enter the name in the file.")} onApply={(v) => onEdit(setNames(text, field, name.value, v))} />
                </label>
              )}
              {place && (
                <span className="place">
                  <span>from</span>
                  <Entry
                    label={`First place of ${name.value}${at_}`}
                    value={place.start === undefined ? "" : String(place.start + 1)}
                    code
                    check={number}
                    onApply={(v) => onEdit(setPlace(text, field, { start: Number(v) - 1, width: place.width ?? 1 }))}
                  />
                  <span>length</span>
                  <Entry
                    label={`Length of ${name.value}${at_}`}
                    value={place.width === undefined ? "" : String(place.width)}
                    code
                    check={number}
                    onApply={(v) => onEdit(setPlace(text, field, { start: place.start ?? 0, width: Number(v) }))}
                  />
                </span>
              )}
              {plain && <Pick label={`Type of ${name.value}${at_}`} value={type.value} options={TYPES} onChange={(v) => onEdit(setScalar(text, type, v))} />}
              {plain && (type.value !== "string" || inner) ? (
                <label className="check">
                  <input type="checkbox" aria-label={`${name.value}${at_} can be empty`} checked={!!inner} onChange={(e) => onEdit(setEmpty(text, field, e.target.checked))} />
                  or empty
                </label>
              ) : (
                <span className="no-check" />
              )}
              <button
                className="link remove"
                aria-label={`Remove ${name.value}${at_}`}
                disabled={schema.items.length < 2 || kept.includes(name.value)}
                onClick={(e) => {
                  // The next row takes this place, unless it was the last.
                  if (i === schema.items.length - 1) e.currentTarget.parentElement?.previousElementSibling?.querySelector<HTMLElement>(".remove")?.focus();
                  onEdit(removeItem(text, schema, i), name.value);
                }}
              >
                Remove
              </button>
              {more && <span className="besides hint">{more}</span>}
            </div>
          );
        })}
      </div>
      <NewField schema={schema} text={text} onEdit={onEdit} places={places} of={of} />
    </>
  );
}

function FieldNames({ schema }: { schema: Yaml | null | undefined }) {
  const kinds = recordKinds(schema);
  if (kinds)
    return (
      <>
        {kinds.map((k) => (
          <div key={k.id} className="stack">
            <h4 className="code">{k.id}</h4>
            <FieldNames schema={k.columns} />
          </div>
        ))}
      </>
    );
  if (schema?.kind !== "seq") return null;
  const places = schema.items.some((i) => at(i.value, "width") || at(i.value, "end")) ? placesOf(schema) : undefined;
  return (
    <ul className="schema">
      {schema.items.flatMap(({ value }, i) => {
        const name = string(value, "name");
        const from = string(value, "source_name");
        const place = places?.[i];
        return name === undefined
          ? []
          : [
              <li key={name} className="schema-row">
                <span className="code">{name}</span>
                {from !== undefined && <span className="hint">from <span className="code">{from}</span></span>}
                {place?.start !== undefined && place.width !== undefined && <span className="hint">from {count(place.start + 1)}, length {count(place.width)}</span>}
                <span className="hint">{string(value, "type") ?? string(value, "type", "nullable")}</span>
              </li>,
            ];
      })}
    </ul>
  );
}

function NewField({ schema, text, onEdit, places, of }: { schema: Sequence; text: string; onEdit: (next: Edit) => void; places?: ReturnType<typeof placesOf>; of?: string }) {
  const [name, setName] = useState("");
  const [length, setLength] = useState("");
  const taken = fieldList(schema).map((f) => f.name);
  // It takes the places after all others.
  const start = places?.reduce<number | undefined>((end, p) => (end === undefined || p.start === undefined || p.width === undefined ? undefined : Math.max(end, p.start + p.width)), 0);
  const twice = name && taken.includes(name.trim()) ? `${name.trim()} is already listed.` : "";
  const problem = twice || (places && length ? number(length) : "") || "";
  const ready = !!name.trim() && !problem && (!places || !!length);
  const at_ = of ? ` of ${of}` : "";
  return (
    <form
      className="row"
      onSubmit={(e) => {
        e.preventDefault();
        if (!ready) return;
        const place = places ? `${start === undefined ? "" : `, start: ${start}`}, width: ${Number(length)}` : "";
        onEdit(insertItem(text, schema, schema.items.length - 1, `${schema.flow ? "" : "- "}{ name: ${scalar(name.trim(), true)}, type: string${place} }`));
        setName("");
        setLength("");
      }}
    >
      <input aria-label={`Name of another field in the file${at_}`} placeholder="another field" className="code" value={name} onChange={(e) => setName(e.target.value)} />
      {places && (
        <label className="place">
          {start === undefined ? "length" : `from ${count(start + 1)}, length`}
          <input aria-label={`Length of the other field${at_}`} className="code" inputMode="numeric" value={length} onChange={(e) => setLength(e.target.value)} />
        </label>
      )}
      <button disabled={!ready}>Add a field</button>
      {problem && <span className="problem-text">{problem}</span>}
    </form>
  );
}

export const PLACES = "Places in a line count from 1, and a letter such as é takes up two. The YAML counts them from 0.";

/** What to know about the fields, by how they are found. */
function Finding({ finds, format }: { finds: Finds; format?: string }) {
  if (finds === "place") return <p className="hint">{PLACES}</p>;
  if (finds === "order") return <p className="hint">Fields are in the order of the values in a row.</p>;
  if (format !== "json" && format !== "xml") return null;
  return (
    <p className="hint">
      A dot in a name of the file goes one step further in, as in <span className="code">customer.city</span>.
    </p>
  );
}

/** A file with several kinds of record, each with fields of its own. */
function Kinds({ config, schema, kinds, text, onEdit, finds }: { config: Mapping; schema: Mapping; kinds: RecordKind[]; text: string; onEdit: Rows["onEdit"]; finds: Finds }) {
  const mark = at(schema, "discriminator");
  const [field, start, width] = ["field", "start", "width"].map((key) => at(mark, key));
  const counted = at(schema, "structure");
  const sections = at(config, "envelope", "sections");
  const checks = counted?.kind === "seq" ? counted.items.map((i) => ({ record: string(i.value, "record"), count: string(i.value, "count") })) : [];
  const taken = sections?.kind === "map" ? sections.pairs.map((p) => ({ name: p.key, tag: string(p.value, "extract", "record_type") })) : [];
  return (
    <div className="stack kinds">
      <h3>Kinds of record</h3>
      {field?.kind === "scalar" ? (
        <Line label="Told apart by">
          <Entry label="Field that tells the kinds of record apart" value={field.value} code check={(v) => (kinds.every((k) => fieldList(k.columns).some((f) => f.name === v)) ? undefined : "Enter a field that every kind has.")} onApply={(v) => onEdit(setScalar(text, field, v, true))} />
          <span className="hint">Every kind of record needs this field in the same position.</span>
        </Line>
      ) : (
        start?.kind === "scalar" &&
        mark?.kind === "map" && (
          <Line label="Told apart by">
            <span className="place">
              <span>the text from</span>
              <Entry label="First place of the text that tells the kinds of record apart" value={String(Number(start.value) + 1)} code check={number} onApply={(v) => onEdit(setScalar(text, start, String(Number(v) - 1)))} />
              {width?.kind === "scalar" && (
                <>
                  <span>length</span>
                  <Entry label="Length of the text that tells the kinds of record apart" value={width.value} code check={number} onApply={(v) => onEdit(setScalar(text, width, v))} />
                </>
              )}
            </span>
          </Line>
        )
      )}
      <p className="hint">
        The field <span className="code">record_type</span> holds the name of the kind, for the steps after this one.
      </p>
      <Finding finds={finds} />
      {kinds.map(({ id, tag, columns }) => {
        const check = checks.find((c) => c.record === id);
        const section = taken.find((s) => s.tag !== undefined && s.tag === tag?.value);
        return (
          <section key={id} className="stack kind-of" aria-label={`Records of the kind ${id}`}>
            <h4>
              <span className="code">{id}</span>
            </h4>
            {tag && (
              <Line label="Marked by">
                <Entry label={`Mark of ${id}`} value={tag.value} code check={(v) => (!v ? "Enter the text that marks it." : kinds.some((k) => k.tag !== tag && k.tag?.value === v) ? `${v} marks another kind.` : undefined)} onApply={(v) => onEdit(setScalar(text, tag, v, true))} />
              </Line>
            )}
            {check && (
              <p className="hint">
                Ends the file. {check.count && <>Clinker checks its <span className="code">{check.count}</span> against the number of records. </>}It is not a record itself.
              </p>
            )}
            {section && (
              <p className="hint">
                Rules read it as <span className="code">$doc.{section.name}</span>. It is not a record itself.
              </p>
            )}
            {columns ? <SchemaFields schema={columns} text={text} onEdit={onEdit} finds={finds} kept={[field?.kind === "scalar" ? field.value : undefined, check?.count]} of={id} /> : <p className="hint">Its fields can only be changed in the YAML.</p>}
          </section>
        );
      })}
    </div>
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
          <FieldNames schema={fields === undefined ? undefined : parse(fields)} />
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
  if (!config || !schema) return null;
  const format = string(config, "type");
  const finds = findsBy(config, format, schema);
  const kinds = recordKinds(schema);
  if (kinds && schema.kind === "map") return <Kinds config={config} schema={schema} kinds={kinds} text={text} onEdit={onEdit} finds={finds} />;
  if (at(schema, "generated"))
    return (
      <div className="stack">
        <h3>Fields</h3>
        <p className="hint">Clinker names them by their position in a segment. The Fields tab lists them.</p>
      </div>
    );
  if (schema.kind !== "seq") return null;
  const rows = at(config, "split_to_rows");
  const numbering = rows?.kind === "seq" ? rows.items.flatMap((i) => string(i.value, "position_column") ?? []) : [];
  const parts = at(config, "split_values");
  const splits = parts?.kind === "seq" ? Object.fromEntries(parts.items.map((i) => [string(i.value, "field") ?? "", string(i.value, "delimiter") ?? ""])) : {};
  const own = takeOut(text, schema);
  // Klinx cannot take them away while something else repeats them.
  const free = nameFile(text, config, "x") !== undefined;
  const places = (shared?.places ?? []).filter((p) => naming(folder, p));
  const to = places.includes(place) ? place : places[0];
  return (
    <div className="stack">
      <h3>Fields</h3>
      <Finding finds={finds} format={format} />
      <SchemaFields schema={schema} text={text} onEdit={onEdit} finds={finds} splits={splits} numbering={numbering} nested={format === "json" || format === "xml"} />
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
