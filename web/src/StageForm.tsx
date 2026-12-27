import { Fragment, useRef, useState } from "react";
import type { Counted, Used } from "./api";
import { Conditions, Cut } from "./Conditions";
import type { Field } from "./Conditions";
import { AddStep } from "./AddStep";
import { Formula } from "./Formula";
import type { Try } from "./Formula";
import { note, option, removable, remove, setting } from "./edits";
import type { Edit } from "./edits";
import { FileSettings, Format, covered } from "./FileSettings";
import { PLACES, SchemaFields, SourceFields } from "./SchemaFields";
import { KeyForm } from "./KeyForm";
import type { Asked } from "./Correlation";
import type { Schemas, Shared } from "./schemas";
import { KINDS } from "./outputs";
import { MOST_BYTES, contentOf } from "./start";
import { Entry, Line, Pick, usePanel } from "./parts";
import { apart, crowded, driver, following, matches, nameable, rename, sets, setStatement, statements } from "./pipeline";
import type { Pipeline, Setting, Stage, Statement } from "./pipeline";
import type { Data } from "./host";
import { addValue, at, dropValue, setLiteral, setScalar, stated, string, strings } from "./yaml";
import type { Scalar, Yaml } from "./yaml";
import { count, list, namesFile } from "./words";

export type FormProps = {
  text: string;
  pipeline: Pipeline;
  stage: Stage;
  /** Absent if the run failed, because its counts stop where it did. */
  counted?: Counted;
  /** The counts are from before the latest change. */
  stale: boolean;
  fieldsOf: (stage: string) => Field[];
  assigned: { [stage: string]: string };
  mine: { [stage: string]: { name: string; data: Data } };
  /** What this source read in the test that is shown. */
  used?: Used;
  /** Tries a draft that is not applied yet, where tests are quick enough. */
  run?: Try;
  /** The pipeline can be started as it is. */
  fine?: boolean;
  /** Later steps that use a field of this step, or of another one, once they are known. */
  uses: (field: string, stage?: string, next?: string[]) => string[] | undefined;
  /** Apply a change, or say that it could not be made. `done` tells what went. */
  onEdit: (next: Edit, select?: string, done?: string) => void;
  onData: (stage: string, file?: { name: string; data: Data }) => void;
  onYaml: () => void;
  /** The shared lists of fields that the draft names, once they are read. */
  schemas?: Schemas;
  folder?: string;
  shared?: Shared;
  /** The run that tells what a correlation key would cost. */
  groups?: Asked;
};

const TOTALS: [string, string][] = [
  ["count", "Count of records"],
  ["sum", "Total of"],
  ["avg", "Average of"],
  ["min", "Smallest"],
  ["max", "Largest"],
];

const nameCheck = (taken: string[]) => (value: string) =>
  !/^[A-Za-z_]\w*$/.test(value)
    ? "Use letters, numbers and _ only."
    : taken.includes(value)
      ? `${value} is already used here.`
      : undefined;

function useCxl({ text, stage, onEdit }: FormProps) {
  const node = at(stage.config, "cxl");
  const block = node?.kind === "scalar" && !crowded(node.value) ? node : undefined;
  const all = statements(block?.value ?? "");
  const written = (value: string) => block && (block.style === "literal" ? setLiteral(text, block, value) : setScalar(text, block, value));
  const write = (value: string, done?: string) => block && onEdit(written(value), undefined, done);
  const added = (line: string) => (block?.value ? `${block.value}\n${line}` : line);
  return {
    block,
    all,
    put: (s: Statement, next: string | null, done?: string) => block && write(setStatement(block.value, s, next), done),
    /** The whole file with another statement in place, or one more. */
    draft: (next: string, s?: Statement) => block && written(s ? setStatement(block.value, s, next) : added(next)),
    name: (s: Statement, next: string) => block && write(rename(block.value, s, next)),
    add: (line: string) => write(added(line)),
  };
}

const focused = (box: HTMLElement | null) => box?.focus();

/** Said where a grouping reads several files. */
export const APART = "These records come from more than one file. Each file gets groups of its own, so one value can appear several times.";

function Beyond({ what, onYaml }: { what: string; onYaml: () => void }) {
  return (
    <p className="hint">
      {what} written in a way that the form cannot change.{" "}
      <button className="link" onClick={onYaml}>
        Edit it in the YAML
      </button>
    </p>
  );
}

/** What removing a field means for the steps after it. */
export function removed(field: string, users: string[] | undefined, arrives = false) {
  if (arrives) return `${field} is no longer set here and goes on as it arrives.`;
  if (!users) return `${field} removed. Which steps use it is not known yet.`;
  return `${field} removed.${users.length ? ` ${list(users)} ${users.length === 1 ? "uses" : "use"} it.` : ""}`;
}

/** A field given the value it already has, with or without its input's name. */
const copies = (s: Statement) => !!s.name && new RegExp(`^(\\w+\\.)?${s.name.replace(/\W/g, "\\$&")}$`).test(s.body);

function Fields_({ props, group = false }: { props: FormProps; group?: boolean }) {
  const { all, put, name: setNameOf, add, draft, block } = useCxl(props);
  const { open: adding, setOpen: setAdding, button } = usePanel();
  const heading = useRef<HTMLHeadingElement>(null);
  const [name, setName] = useState("");
  const [body, setBody] = useState("");
  const [hold, setHold] = useState(false);
  const [how, setHow] = useState("count");
  const [of, setOf] = useState("");
  const made = all.filter((s) => s.word === "emit" && s.name && !copies(s));
  const kept = all.filter((s) => s.word === "emit" && s.name && copies(s));
  const arriving = props.stage.inputs.flatMap((i) => props.fieldsOf(i.stage));
  // A look-up names the input that a field comes from.
  const usable = props.stage.inputs.flatMap((i) =>
    props.fieldsOf(i.stage).flatMap((f) => (nameable(f.name) ? [{ ...f, name: props.stage.kind === "combine" ? `${i.role ?? i.stage}.${f.name}` : f.name }] : [])),
  );
  const taken = all.flatMap((s) => s.name ?? []);
  const reading = {
    settings: props.pipeline.settings.map((s) => s.name),
    inputs: props.stage.kind === "combine" ? props.stage.inputs.map((i) => ({ name: i.role ?? i.stage, stage: i.stage })) : undefined,
  };
  /** Names that are given to other values above a statement. */
  const lets = (before?: Statement) => all.slice(0, before && all.indexOf(before)).flatMap((s) => (s.word === "let" && s.name ? [s.name] : []));
  const problem = name ? nameCheck(taken)(name) : undefined;
  const source = group ? (how === "count" ? "count(*)" : of ? `${how}(${of})` : "") : body.trim();
  if (!block) return at(props.stage.config, "cxl") ? <Beyond what="The expression of this step is" onYaml={props.onYaml} /> : null;
  return (
    <div className="stack">
      <h3 ref={heading} tabIndex={-1}>
        {group ? "Fields of each group" : "Fields it sets"}
      </h3>
      {made.map((s) => {
        const total = group ? /^(count|sum|avg|min|max)\((\*|[A-Za-z_]\w*)\)$/.exec(s.body) : null;
        const set = (fn: string, field: string) => put(s, `emit ${s.name} = ${fn}(${fn === "count" ? "*" : field})`);
        const other = total && total[2] !== "*" ? total[2] : (arriving[0]?.name ?? "");
        return (
          <Fragment key={s.name}>
          <div className="assign">
            <Entry
              label={`Name of ${s.name}`}
              value={s.name!}
              code
              check={nameCheck(taken.filter((t) => t !== s.name))}
              onApply={(next) => setNameOf(s, next)}
            />
            <span aria-hidden="true">=</span>
            {total && (total[1] !== "count" || total[2] === "*") ? (
              <span className="row grow">
                <Pick label={`How ${s.name} is worked out`} value={total[1]} options={TOTALS} onChange={(fn) => set(fn, other)} />
                {total[1] !== "count" && (
                  <Pick label={`Field for ${s.name}`} value={other} options={arriving.map((f) => f.name)} onChange={(f) => set(total[1], f)} code />
                )}
              </span>
            ) : (
              <Formula
                label={`Value of ${s.name}`}
                value={s.body}
                fields={usable}
                name={s.name!}
                step={props.stage.name}
                text={(next) => draft(`emit ${s.name} = ${next}`, s)}
                run={props.run}
                fine={props.fine}
                {...reading}
                group={group}
                taken={lets(s)}
                again={all.slice(all.indexOf(s) + 1).some((next) => next.word === "emit" && next.name === s.name)}
                onApply={(next) => put(s, `emit ${s.name} = ${next}`)}
              />
            )}
            <button
              className="link remove"
              aria-label={`Remove ${s.name}`}
              onClick={() => {
                heading.current?.focus();
                put(s, null, removed(s.name!, props.uses(s.name!), props.stage.kind === "transform" && arriving.some((f) => f.name === s.name)));
              }}
            >
              Remove
            </button>
          </div>
          {!group && <Cut source={s.body} fields={arriving} />}
          </Fragment>
        );
      })}
      {!made.length && <span className="hint">None yet.</span>}
      {kept.length > 0 && (
        <details>
          <summary>
            Also passes on {count(kept.length)} {kept.length === 1 ? "field" : "fields"} as they are
          </summary>
          <p className="code wrap">{kept.map((s) => s.name).join(", ")}</p>
        </details>
      )}
      {adding ? (
        <div className="panel">
          <div className="assign">
            <input ref={focused} aria-label="New field" placeholder="new field" className="code" value={name} onChange={(e) => setName(e.target.value)} />
            <span aria-hidden="true">=</span>
            {group ? (
              <span className="row grow">
                <Pick label="How it is worked out" value={how} options={TOTALS} onChange={setHow} />
                {how !== "count" && <Pick label="Field" value={of} options={arriving.map((f) => f.name)} onChange={setOf} code />}
              </span>
            ) : (
              <Formula
                label="Value"
                live
                value={body}
                fields={usable}
                name={problem ? "" : name || "result"}
                step={props.stage.name}
                text={(next) => draft(`emit ${name || "result"} = ${next.trim()}`)}
                run={props.run}
                fine={props.fine}
                {...reading}
                taken={lets()}
                placeholder={usable.find((f) => /int|float|dec/.test(f.type ?? ""))?.name.concat(" * 2") ?? '"text"'}
                onHold={setHold}
                onApply={setBody}
              />
            )}
          </div>
          {problem && <span className="problem-text">{problem}</span>}
          <div className="row">
            <button
              className="primary"
              disabled={!name || !!problem || !source || (!group && hold)}
              onClick={() => {
                add(`emit ${name} = ${source}`);
                setAdding(false);
                setName("");
                setBody("");
              }}
            >
              Add field
            </button>
            <button onClick={() => setAdding(false)}>Cancel</button>
          </div>
        </div>
      ) : (
        <div className="row">
          <button ref={button} onClick={() => setAdding(true)}>
            Add a field
          </button>
        </div>
      )}
    </div>
  );
}

function Option({
  props,
  name,
  label,
  options,
  usual,
}: {
  props: FormProps;
  name: string;
  label: string;
  options: readonly (readonly [string, string])[];
  usual: string;
}) {
  const { stage, text, onEdit } = props;
  if (stage.locked) return null;
  return (
    <Line label={label}>
      <Pick label={label} value={stated(stage.config, usual, name)} options={options} onChange={(v) => onEdit(option(text, stage, name, v))} />
    </Line>
  );
}

function TextOption({ props, name, label }: { props: FormProps; name: string; label: string }) {
  const { stage, text, onEdit } = props;
  const value = string(stage.config, name);
  if (value === undefined) return at(stage.config, name) ? <Beyond what={`“${label}” is`} onYaml={props.onYaml} /> : null;
  const check = (v: string) => {
    if (!v.trim()) return "This cannot be blank.";
    return name === "path" && !namesFile(v) ? "Name a file, not only a folder." : undefined;
  };
  return (
    <Line label={label}>
      <Entry label={label} value={value} code onApply={(v) => onEdit(option(text, stage, name, v))} check={check} />
      {name === "path" && /^([/\\]|[A-Za-z]:)/.test(value) && (
        <span className="hint">
          This is outside the pipeline's folder. A real run uses it only when started with <span className="code">--allow-absolute-paths</span>.
        </span>
      )}
    </Line>
  );
}

/** The one folder that a pattern looks in, and the names it finds there. */
function Folder(props: FormProps) {
  const { stage, text, onEdit } = props;
  const glob = string(stage.config, "glob");
  // Windows also puts a backslash between folders.
  const cut = (glob?.search(/[^/\\]*$/) ?? 0);
  // Clinker takes `[ab]` for one of the characters, and `[[]` for the bracket.
  // Windows allows it in the name of a folder.
  const plain = glob?.slice(0, cut).replaceAll("[[]", "\0") ?? "";
  // A folder that is itself a pattern stays in one piece.
  if (!glob || /[*?[]/.test(plain)) return <TextOption props={props} name="glob" label="Real runs read files like" />;
  const [folder, names] = [plain.replaceAll("\0", "["), glob.slice(cut)];
  const written = (path: string) => path.replaceAll("[", "[[]");
  const put = (next: string) => onEdit(option(text, stage, "glob", next));
  const top = /^([A-Za-z]:)?[/\\]$/;
  const slash = (path: string) => (/^[A-Za-z]:(?!\/)|\\/.test(path) ? "\\" : "/");
  return (
    <>
      <Line label="Real runs look in">
        <Entry
          label="Real runs look in"
          value={(top.test(folder) ? folder : folder.slice(0, -1)) || "."}
          code
          check={(v) => (!v.trim() ? "Name a folder. A dot stands for the folder of the pipeline." : undefined)}
          onApply={(v) => put(`${written(v.trim().replace(/[/\\]+$/, ""))}${slash(v)}${names}`)}
        />
        <span className="hint">One folder, without those inside it.</span>
      </Line>
      <Line label="For files like">
        <Entry label="For files like" value={names} code check={(v) => (!v.trim() ? "This cannot be blank." : /[/\\]/.test(v) ? "Only the name of the files. Their folder has a field of its own." : undefined)} onApply={(v) => put(written(folder) + v.trim())} />
        <span className="hint">
          <span className="code">*</span> stands for any text and <span className="code">?</span> for one character.
        </span>
      </Line>
    </>
  );
}

/** Pick any number of fields, kept in the order they were chosen. */
function FieldList({ props, name, label, fields }: { props: FormProps; name: string; label: string; fields: Field[] }) {
  const { stage, text, onEdit } = props;
  const node = at(stage.config, name);
  if (node?.kind !== "seq") return node ? <Beyond what={`“${label}” is`} onYaml={props.onYaml} /> : null;
  const chosen = strings(node);
  const free = fields.map((f) => f.name).filter((f) => !chosen.includes(f));
  return (
    <Line label={label}>
      <div className="row">
        {chosen.map((f) => (
          <button key={f} className="chip code" disabled={chosen.length < 2} onClick={() => onEdit(dropValue(text, node, f))} aria-label={chosen.length < 2 ? `${f}. At least one is needed` : `Remove ${f}`}>
            {f}
            {chosen.length > 1 && <span aria-hidden="true"> ×</span>}
          </button>
        ))}
        {free.length > 0 && <Pick label={`Add to ${label.toLowerCase()}`} value="" options={free} onChange={(f) => f && onEdit(addValue(text, node, f))} code />}
      </div>
    </Line>
  );
}

/** The most files that the server takes for one test. */
const MOST_FILES = 500;
const SHOWN_FILES = 10;

function Source(props: FormProps) {
  const { pipeline, stage, text, onEdit, onData, mine, assigned, used, counted, stale } = props;
  const [problem, setProblem] = useState("");
  const own = mine[stage.name];
  const rows = at(stage.config, "split_to_rows");
  const paths = strings(at(stage.config, "paths"));
  const pattern = !!at(stage.config, "regex");
  const several = paths.length > 1 || !!at(stage.config, "glob") || pattern;
  const load = async (chosen: File[]) => {
    if (!chosen.length) return;
    if (chosen.length > MOST_FILES) return setProblem(`Choose at most ${count(MOST_FILES)} files.`);
    if (chosen.reduce((n, f) => n + f.size, 0) > MOST_BYTES) return setProblem(chosen.length > 1 ? "Choose files smaller than 24 MB together." : "Choose a file smaller than 24 MB.");
    const files = await Promise.all(chosen.map(contentOf));
    setProblem("");
    onData(stage.name, { name: files.length > 1 ? `${count(files.length)} files` : files[0].name, data: { files } });
  };
  return (
    <>
      {!pipeline.stages.some((s) => s.hidden) && !following(pipeline, stage.name).length && <p className="hint">No step uses these records yet. Open a step of another input, choose “Add a step after this one”, then “Look up”.</p>}
      <Line label="Test with">
        <div className="row">
          <span>
            {own ? <span className="code">{own.name}</span> : assigned[stage.name] ? <span className="code">{assigned[stage.name]}</span> : "No file chosen"}
            {counted && !stale && `, ${count(counted.received)} ${counted.received === 1 ? "record" : "records"}`}
          </span>
          <label className="button">
            {own || assigned[stage.name] ? (several ? "Use other files" : "Use another file") : several ? "Choose files" : "Choose a file"}
            <input type="file" multiple={several} className="visually-hidden" onChange={(e) => void load([...(e.target.files ?? [])])} />
          </label>
          {own && assigned[stage.name] && <button onClick={() => onData(stage.name)}>Go back to {assigned[stage.name]}</button>}
        </div>
        {problem ? <span className="problem-text">{problem}</span> : <span className="hint">Only this test uses it. The pipeline and its real input stay as they are.</span>}
      </Line>
      {used && (used.files.length > 1 || used.left_out.length > 0 || used.guessed || used.by_start) && (
        <Line label="Read in this test">
          <ol className="files code">
            {used.files.slice(0, SHOWN_FILES).map((f) => (
              <li key={f}>{f}</li>
            ))}
          </ol>
          {used.files.length > SHOWN_FILES && <span className="hint">and {count(used.files.length - SHOWN_FILES)} more.</span>}
          {used.guessed && <span className="hint">A browser does not tell which folder a file is in, so this one is a guess.</span>}
          {used.by_start && pattern && (
            <span className="hint">
              Clinker finds the files of this kind of pattern only when the pipeline is started as <span className="code">./name.yaml</span> or from another folder. Started as <span className="code">name.yaml</span>, a real run finds no files and stops.
            </span>
          )}
          {used.by_start && !pattern && (
            <span className="hint">
              This is for a run that is started in the folder of the pipeline. Started in another way, such as from the folder above, its <span className="code">exclude</span> can leave out other files. One that begins with <span className="code">**/</span> is the same for all.
            </span>
          )}
          {used.tied && <span className="hint">Some of the files were changed in the same millisecond. A real run may take them in another order.</span>}
          {used.left_out.length > 0 && (
            <span className="hint">
              Not read, because {used.guessed ? `no folder was found in which ${used.left_out.length === 1 ? "it fits" : "they fit"}` : used.left_out.length === 1 ? "it does not fit" : "they do not fit"} the settings of this source: {list(used.left_out.length > SHOWN_FILES ? [...used.left_out.slice(0, SHOWN_FILES), `${count(used.left_out.length - SHOWN_FILES)} more`] : used.left_out)}.
            </span>
          )}
        </Line>
      )}
      <TextOption props={props} name="path" label="Real runs read" />
      <Folder {...props} />
      <TextOption props={props} name="regex" label="Real runs read files that match" />
      {pattern && (
        <p className="hint">
          Clinker looks for these files only in the folder of the pipeline and the folders in it. For files anywhere else, such as on a drive, the pipeline needs a wildcard instead: <span className="code">glob: Z:/orders/*.csv</span>.
        </p>
      )}
      {paths.length > 0 && (
        <Line label="Real runs read">
          <ul className="files code">
            {paths.map((p) => (
              <li key={p}>{p}</li>
            ))}
          </ul>
        </Line>
      )}
      <Format config={stage.config} />
      <KeyForm {...props} />
      <FileSettings {...props} />
      {rows?.kind === "seq" &&
        rows.items.map(({ value }) => {
          const [field, position] = [string(value, "field"), string(value, "position_column")];
          return (
            field && (
              <p key={field} className="hint">
                Each value in <span className="code">{field}</span> gives a record of its own
                {position && (
                  <>
                    , numbered in <span className="code">{position}</span>
                  </>
                )}
                .
              </p>
            )
          );
        })}
      <SourceFields config={stage.config} text={text} onEdit={(next, field) => onEdit(next, undefined, field === undefined ? undefined : removed(field, props.uses(field)))} schemas={props.schemas} folder={props.folder} shared={props.shared} />
    </>
  );
}

const SIMPLE = ["csv", "json", "xml"];

/** What kind of file an output writes. Settings of one kind do not fit another. */
function FileKind({ stage, text, onEdit }: FormProps) {
  const type = at(stage.config, "type");
  const path = at(stage.config, "path");
  if (type?.kind !== "scalar") return null;
  const kind = type.value;
  const free = SIMPLE.includes(kind) && !["options", "schema", "join_values", "split"].some((k) => at(stage.config, k));
  if (!free) return <Line label="Kind of file">{KINDS.find(([k]) => k === kind)?.[1].split(",")[0] ?? kind}</Line>;
  const put = (next: string) => {
    const changes = [{ node: type, value: next }];
    if (path?.kind === "scalar" && path.value.endsWith(`.${kind}`)) changes.push({ node: path, value: path.value.slice(0, -kind.length) + next });
    // From the end, so that the places of the others stay right.
    changes.sort((a, b) => b.node.from - a.node.from);
    onEdit(changes.reduce((all, { node, value }) => setScalar(all, node, value), text));
  };
  return (
    <Line label="Kind of file">
      <Pick label="Kind of file" value={kind} options={SIMPLE.map((k) => [k, k.toUpperCase()] as const)} onChange={put} />
    </Line>
  );
}

/** Which fields the file of an output gets. */
function Written(props: FormProps) {
  const { stage, pipeline } = props;
  const listed = !!at(stage.config, "mapping");
  const { step, fields } = sets(pipeline, stage);
  const only = stated(stage.config, "true", "include_unmapped") === "false" && !listed;
  const out = strings(stage.config, "exclude");
  const kept = fields?.filter((f) => !out.includes(f));
  // These make a new record of only the fields they set.
  const whole = step?.kind === "combine" || step?.kind === "aggregate";
  return (
    <>
      <Option
        props={props}
        name="include_unmapped"
        label="Fields it writes"
        usual="true"
        options={
          listed
            ? [
                ["true", "The fields listed in the YAML, then the rest"],
                ["false", "Only the fields listed in the YAML"],
              ]
            : [
                ["true", "Every field that arrives"],
                ["false", "Only fields that the step before it sets"],
              ]
        }
      />
      {only && kept && !!fields?.length && (
        <p className="hint">
          {kept.length ? `The file gets only ${list(kept)}, from ${step!.name}.` : `The file gets no fields, because the YAML leaves out all that ${step!.name} sets.`} Fields that only an earlier step sets are left out.
        </p>
      )}
      {only && fields?.length === 0 && (
        <p className={whole ? "hint" : "problem-text"}>
          {step!.kind === "transform" ? `${step!.name} sets no field, so the file gets every field that arrives` : `The file gets every field that ${step!.name} passes on`}
          {out.length ? `, except ${list(out)}` : ""}.{!whole && " To leave fields out, add a step before this output that sets the ones to keep."}
        </p>
      )}
      {only && !fields && <p className="problem-text">{step ? `What ${step.name} sets cannot be read here` : "The step before it cannot be read here"}. If it sets no field, the file gets every field that arrives.</p>}
    </>
  );
}

function LookUp(props: FormProps) {
  const { stage, text, onEdit, stale, fieldsOf } = props;
  // What an older version did says nothing about the choices of this one.
  const counted = stale ? undefined : props.counted;
  const main = driver(stage);
  const others = stage.inputs.filter((i) => i !== main);
  const names = list(others.map((i) => i.stage));
  const where = at(stage.config, "where");
  const rule = where?.kind === "scalar" ? matches(where.value) : undefined;
  const missing = counted?.outcomes.find((o) => o.kind === "unmatched" || o.reason === "no_match")?.total ?? 0;
  const now = stated(stage.config, "null_fields", "on_miss");
  // A rule of the look-up's own can also leave out records without a match.
  const known = counted?.traced && counted.seen && !counted.outcomes.some((o) => o.kind === "passed" || (o.reason && o.reason !== "no_match"));
  // The engine looks several up one after the other, and this rule is for the last.
  const several = others.length > 1;
  const earlier = "A record that finds nothing in an earlier look-up is always left out.";
  const choices: [string, string, string, string][] = [
    ["null_fields", "Keep the record.", several ? `The fields of the last look-up stay empty. ${earlier}` : `Fields from ${names} stay empty.`, `${count(missing)} kept`],
    ["skip", "Leave the record out.", "It goes no further from here and is not listed as an error.", `${count(missing)} left out`],
    ["error", "Fail the whole run.", several ? `Only if the last look-up finds nothing. ${earlier}` : "Nothing is finished, even for records that matched.", missing ? "this data would fail" : "this data is fine"],
  ];
  const sideFields = (side: string) => fieldsOf(stage.inputs.find((i) => i.role === side.split(".")[0])?.stage ?? "");
  return (
    <>
      <div className="stack">
        <h3>Records match when</h3>
        {rule && where?.kind === "scalar" ? (
          rule.map(([a, b], i) => {
            const put = (left: string, right: string) =>
              onEdit(setScalar(text, where, rule.map((r, j) => (j === i ? `${left} == ${right}` : `${r[0]} == ${r[1]}`)).join(" and ")));
            const [left, right] = [a.split(".")[0], b.split(".")[0]];
            return (
              <div className="matching" key={i}>
                <Pick label={`Field from ${left}`} value={a} options={sideFields(a).map((f) => [`${left}.${f.name}`, f.name] as const)} onChange={(v) => put(v, b)} code />
                <span>
                  from {stage.inputs.find((n) => n.role === left)?.stage ?? left} is the same as
                </span>
                <Pick label={`Field from ${right}`} value={b} options={sideFields(b).map((f) => [`${right}.${f.name}`, f.name] as const)} onChange={(v) => put(a, v)} code />
                <span>from {stage.inputs.find((n) => n.role === right)?.stage ?? right}</span>
              </div>
            );
          })
        ) : (
          <TextOption props={props} name="where" label="Condition" />
        )}
      </div>
      <fieldset>
        <legend>If no match is found</legend>
        {now === undefined && <Beyond what="This is" onYaml={props.onYaml} />}
        {choices.map(([value, title, more, effect]) => (
          <label key={value} className="choice">
            <input type="radio" name={`miss-${stage.name}`} checked={now === value} onChange={() => onEdit(option(text, stage, "on_miss", value))} />
            <span className="grow">
              <strong>{title}</strong> {more}
            </span>
            {known && <span className="hint">{effect}</span>}
          </label>
        ))}
      </fieldset>
      <Option
        props={props}
        name="match"
        label="If several match"
        usual="first"
        options={[
          ["first", "Use the first one"],
          ["all", "Make one record for each"],
          ["collect", "Collect them in a list"],
        ]}
      />
      <Fields_ props={props} />
    </>
  );
}

function Split(props: FormProps & { settings: Setting[] }) {
  const { stage, text, onEdit, stale, fieldsOf } = props;
  const counted = stale ? undefined : props.counted;
  const conditions = at(stage.config, "conditions");
  const fields = fieldsOf(stage.inputs[0]?.stage ?? "");
  const n = (port: string) => {
    const o = counted?.outcomes.find((x) => x.port === port);
    return o && `${count(o.total)} ${o.total === 1 ? "record" : "records"}`;
  };
  const rest = string(stage.config, "default");
  const all = counted?.outcomes.reduce((n, o) => n + o.total, 0);
  /** What part of the records goes to a port. */
  const bar = (port: string) => {
    const taken = counted?.outcomes.find((x) => x.port === port)?.total;
    return (
      <span className="takes" aria-hidden="true">
        <i style={{ width: taken && all ? `max(3px, ${(taken / all) * 100}%)` : 0 }} />
      </span>
    );
  };
  return (
    <>
      {conditions?.kind === "map" &&
        conditions.pairs.map((p) =>
          p.value?.kind === "scalar" ? (
            <div className="stack rule" key={p.key}>
              <div className="rule-head">
                <h3 className="grow">
                  Send to <span className="code">{p.key}</span> where
                </h3>
                <span className="hint">{n(p.key)}</span>
                {bar(p.key)}
              </div>
              <Conditions source={p.value.value} fields={fields} settings={props.settings} onChange={(v) => onEdit(setScalar(text, p.value as Scalar, v))} />
            </div>
          ) : null,
        )}
      {rest && (
        <div className="rule-head">
          <h3>
            The rest go to <span className="code">{rest}</span>
          </h3>
          <span className="hint">{n(rest)}</span>
          {bar(rest)}
        </div>
      )}
      <Option
        props={props}
        name="mode"
        label="If several fit"
        usual="exclusive"
        options={[
          ["exclusive", "Use the first one that fits"],
          ["inclusive", "Send a copy to each"],
        ]}
      />
    </>
  );
}

/** Every plain value under a step's settings, for kinds with no own form. */
function Plain({ props, skip, known = [] }: { props: FormProps; skip: readonly string[]; /** Settings of the file that are shown elsewhere. */ known?: readonly string[] }) {
  const { stage, text, onEdit } = props;
  const found: { path: string; node: Scalar }[] = [];
  const walk = (node: Yaml | null | undefined, path: string[]) => {
    if (node?.kind === "scalar") found.push({ path: path.join(" › "), node });
    if (node?.kind === "map")
      for (const p of node.pairs) if (path.length ? path.length > 1 || path[0] !== "options" || !known.includes(p.key) : !skip.includes(p.key)) walk(p.value, [...path, p.key.replaceAll("_", " ")]);
    if (node?.kind === "seq")
      node.items.forEach((i, n) => walk(i.value, [...path.slice(0, -1), `${path.at(-1)} ${string(i.value, "name") ?? n + 1}`]));
  };
  walk(stage.config, []);
  if (!found.length) return null;
  return (
    <>
      {found.map(({ path, node }) => (
        <Line key={path} label={path}>
          <Entry label={path} value={node.value} code lines={node.style === "literal"} onApply={(v) => onEdit(setScalar(text, node, v))} />
        </Line>
      ))}
    </>
  );
}

function Shared({ props, setting: s }: { props: FormProps; setting: Setting }) {
  const reached = new Set(s.uses.flatMap((u) => following(props.pipeline, u).map((x) => x.name)));
  const later = [...reached].filter((n) => !s.uses.includes(n));
  return (
    <div className="stack">
      <Line label={s.name}>
        <Entry
          label={s.name}
          value={s.value ?? ""}
          code
          onApply={(v) => props.onEdit(setting(props.text, s, v))}
          check={(v) =>
            (/^int/.test(s.type) && !/^-?\d+$/.test(v.trim())) || (/^(float|decimal|number)/.test(s.type) && !/^-?\d+(\.\d+)?$/.test(v.trim()))
              ? "Enter a number."
              : undefined
          }
        />
        <span className="hint">
          Shared by the whole pipeline. Used by {list(s.uses)}
          {later.length > 0 && `, which also affects ${list(later)}`}.
        </span>
      </Line>
    </div>
  );
}

const OWN = {
  source: ["name", "type", "path", "glob", "schema", "correlation_key"],
  transform: ["cxl"],
  aggregate: ["cxl", "group_by"],
  route: ["conditions", "default", "mode"],
  merge: ["mode"],
  combine: ["cxl", "where", "match", "on_miss", "drive", "propagate_ck"],
  sink: ["name", "type", "path", "include_unmapped"],
  reshape: ["partition_by"],
  cull: ["partition_by", "removed_to"],
} as { [kind: string]: string[] | undefined };

export function StageForm(props: FormProps) {
  const { text, pipeline, stage, onEdit, fieldsOf } = props;
  const used = pipeline.settings.filter((s) => s.uses.includes(stage.name));
  const { all, put } = useCxl(props);
  const filters = all.filter((s) => s.word === "filter");
  const arriving = fieldsOf(stage.inputs[0]?.stage ?? "");
  const format = string(stage.config, "type");
  const known = covered(stage.kind, format);
  const options = at(stage.config, "options");
  const list = at(stage.config, "schema");
  // A layout has a table of its own, so that its places can be seen.
  const placed = stage.kind === "sink" && format === "fixed_width" && list?.kind === "seq" ? list : undefined;
  const skip = [...(OWN[stage.kind] ?? []), ...(placed ? ["schema"] : [])];
  const hasMore = stage.config?.pairs.some((p) => (p.key === "options" && options?.kind === "map" ? options.pairs.some((o) => !known.includes(o.key)) : !skip.includes(p.key)));
  return (
    <div className="form">
      {stage.locked && <Beyond what="The settings of this step are" onYaml={props.onYaml} />}
      {stage.kind === "source" && <Source {...props} />}
      {filters.map((filter, i) => (
        <div key={i} className="stack">
          <h3>Keep records where</h3>
          <Conditions source={filter.body} fields={arriving} settings={pipeline.settings} onChange={(v) => put(filter, `filter ${v}`)} />
          <span className="hint">The rest are left out. They go no further from here.</span>
        </div>
      ))}
      {stage.kind === "transform" && (!filters.length || all.length > filters.length) && <Fields_ props={props} />}
      {stage.kind === "aggregate" && (
        <>
          <FieldList props={props} name="group_by" label="One group for each" fields={arriving} />
          {!at(stage.config, "time_window") && apart(pipeline, stage.inputs, strings(stage.config, "group_by")) && <p className="hint">{APART}</p>}
          <Fields_ props={props} group />
        </>
      )}
      {stage.kind === "route" && <Split {...props} settings={pipeline.settings} />}
      {stage.kind === "merge" && (
        <Option
          props={props}
          name="mode"
          label="Order"
          usual="concat"
          options={[
            ["concat", "One list after the other"],
            ["interleave", "Mixed together"],
          ]}
        />
      )}
      {stage.kind === "combine" && !stage.locked && <LookUp {...props} />}
      {stage.kind === "sink" && (
        <>
          <TextOption props={props} name="path" label="Real runs write" />
          <FileKind {...props} />
          <FileSettings {...props} />
          <Written {...props} />
          {placed && (
            <div className="stack">
              <h3>Places in a line</h3>
              <p className="hint">{PLACES}</p>
              <SchemaFields schema={placed} text={text} onEdit={(next) => onEdit(next)} finds="place" />
            </div>
          )}
          <p className="hint">This test does not write the file, and cannot check that a real run finds its folder.</p>
        </>
      )}
      {(stage.kind === "reshape" || stage.kind === "cull") && (
        <FieldList props={props} name="partition_by" label="Records with the same" fields={arriving} />
      )}
      {!OWN[stage.kind] || stage.kind === "reshape" || stage.kind === "cull" ? (
        <Plain props={props} skip={skip} />
      ) : hasMore ? (
        <details>
          <summary>Other settings</summary>
          <div className="stack">
            <Plain props={props} skip={skip} known={known} />
          </div>
        </details>
      ) : null}
      {used.length > 0 && (
        <div className="stack">
          <h3>Shared settings</h3>
          {used.map((s) => (
            <Shared key={s.name} props={props} setting={s} />
          ))}
        </div>
      )}
      <Line label="Note">
        <Entry label="Note" lines={!!stage.note?.includes("\n")} value={stage.note ?? ""} placeholder="What this step is for" onApply={(v) => onEdit(note(text, stage, v))} />
      </Line>
      <AddStep {...props} />
      <div className="row">
        <button className="link" onClick={props.onYaml}>
          Show this step in the YAML
        </button>
        {removable(pipeline, stage) && pipeline.stages.length > 1 && (
          <button className="link remove" onClick={() => onEdit(remove(text, pipeline, stage), (driver(stage) ?? stage.inputs[0])?.stage, `${stage.name} removed.`)}>
            Remove this step
          </button>
        )}
      </div>
    </div>
  );
}
