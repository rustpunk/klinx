import { useState } from "react";
import { Cut, TestRow } from "./Conditions";
import { Formula, Trying, useTry } from "./Formula";
import { freeName, insert, insertBefore } from "./edits";
import { APART } from "./StageForm";
import type { FormProps } from "./StageForm";
import { Pick, Tabs, usePanel } from "./parts";
import { apart, expression, following, isNumber, nameable, reserved, typed } from "./pipeline";
import type { Test } from "./pipeline";
import { ASKED, KINDS as FILES, groupOf, isDated, output, placeless, usualWidth } from "./outputs";
import type { Kind as FileKind } from "./outputs";
import { count, list, noValue } from "./words";
import { scalar } from "./yaml";

const KINDS = [
  ["filter", "Keep some records"],
  ["calculate", "Calculate a field"],
  ["look_up", "Look up"],
  ["total", "Group and total"],
  ["output", "Write an output"],
] as const;
type Kind = (typeof KINDS)[number][0];

const BASE: { [k in Kind]: string } = {
  filter: "keep_some",
  calculate: "calculate",
  look_up: "look_up",
  total: "totals",
  output: "new_output",
};

/** What to do about a field that expressions cannot name. */
const PLAIN = "Give it a name of letters, numbers and _ in the fields of its input first. There, source_name can say what the file calls it.";
/** Bring a panel that opened below the edge into view, and the keyboard to it. */
const shown = (panel: HTMLElement | null) => {
  panel?.scrollIntoView({ block: "nearest" });
  panel?.querySelector("button")?.focus({ preventScroll: true });
};

/** Every record in one group, which no field name can be taken for. */
const ALL = "\0";
/** So many totals are offered at first. */
const FEW = 8;

/** A formula of several lines stays inside its setting. */
const indented = (formula: string) => formula.trim().replace(/\r?\n/g, "\n    ");

export function AddStep(props: FormProps) {
  const { pipeline, stage, text, fieldsOf, onEdit } = props;
  const { open, setOpen, button } = usePanel();
  const [kind, setKind] = useState<Kind>("filter");
  const [chosen, setName] = useState("");
  const [port, setPort] = useState(stage.ports[0] ?? "");
  const [test, setTest] = useState<Test>({ field: "", op: "==", value: "", text: true });
  const [out, setOut] = useState("");
  const [value, setValue] = useState("");
  /** The formula names something that may not arrive. */
  const [hold, setHold] = useState(false);
  const [by, setBy] = useState("");
  const [totals, setTotals] = useState<string[]>([ALL]);
  const [every, setEvery] = useState(false);
  const [other, setOther] = useState("");
  const [left, setLeft] = useState("");
  const [right, setRight] = useState("");
  const [file, setFile] = useState<FileKind>("csv");
  const [told, setTold] = useState<{ [label: string]: string }>({});
  const [widths, setWidths] = useState<{ [field: string]: string }>({});

  const before = stage.kind === "sink";
  const at = before ? stage.inputs[0]?.stage : stage.name;
  const fields = fieldsOf(at ?? "").filter((f) => !f.name.startsWith("$"));
  const later = new Set(following(pipeline, stage.name).map((s) => s.name));
  // A step cannot read from one that comes after it.
  const sources = pipeline.stages.filter((s) => s !== stage && !later.has(s.name) && !s.ports.length && s.kind !== "sink");
  const kinds = KINDS.filter(([k]) => (k !== "output" || !before) && (k !== "look_up" || sources.length > 0));
  function plan() {
    const name = chosen || freeName(pipeline, BASE[kind]);
    // Expressions can only name fields that are written as one word.
    const known = fields.filter((f) => nameable(f.name));
    const field = test.field || known[0]?.name;
    const type = fields.find((f) => f.name === field)?.type;
    const lookFrom = other || sources[0]?.name;
    const theirs = fieldsOf(lookFrom ?? "").filter((f) => !f.name.startsWith("$") && nameable(f.name));
    const shared = known.find((f) => theirs.some((t) => t.name === f.name))?.name;
    const mine = left || shared || known[0]?.name;
    const lost = fields.filter((f) => !nameable(f.name)).map((f) => f.name);
    const its = right || shared || theirs[0]?.name;

    const numbers = known.filter((f) => isNumber(f.type) && f.name !== by);

    let body = "";
    let missing = "";
    if (reserved(name)) missing = `Clinker uses the word ${name} itself. Give the step another name.`;
    else if (!nameable(name)) missing = "Use letters, numbers and _ in the step name.";
    else if (pipeline.stages.some((s) => s.name === name)) missing = `Another step is already called ${name}.`;
    else if (kind === "filter") {
      if (!field) missing = `A condition cannot name ${list(lost)}. ${PLAIN}`;
      else if (!noValue(test.op) && !test.value.trim()) missing = "Enter a value to compare with.";
      else body = `cxl: |\n  filter ${expression({ tests: [typed({ ...test, field }, type)], join: "and" })}`;
    } else if (kind === "calculate") {
      if (reserved(out)) missing = `Clinker uses the word ${out} itself. Give the field another name.`;
      else if (!nameable(out)) missing = "Name the new field.";
      else if (!value.trim()) missing = "Enter how it is worked out.";
      else body = `cxl: |\n  emit ${out} = ${indented(value)}`;
    } else if (kind === "total") {
      const sums = numbers.filter((f) => totals.includes(f.name));
      const made = [...(totals.includes(ALL) ? ["emit record_count = count(*)"] : []), ...sums.map((f) => `emit total_${f.name} = sum(${f.name})`)];
      if (!by) missing = "Choose which records belong to one group.";
      else if (!made.length) missing = "Choose at least one total.";
      else body = `group_by: [${by === ALL ? "" : scalar(by)}]\ncxl: |\n${made.map((line) => `  ${line}`).join("\n")}`;
    } else if (kind === "look_up") {
      // A look-up hands on only the fields that it names.
      if (lost.length) missing = `A look-up cannot name ${list(lost)}, so ${lost.length === 1 ? "that field" : "those fields"} would be missing after it. ${PLAIN}`;
      else if (!its) missing = `Nothing is known about the fields of ${lookFrom} yet.`;
      else {
        const extra = theirs.filter((t) => !fields.some((f) => f.name === t.name));
        body = [
          `where: "records.${mine} == found.${its}"`,
          "match: first",
          "on_miss: null_fields",
          "cxl: |",
          ...fields.map((f) => `  emit ${f.name} = records.${f.name}`),
          ...extra.map((f) => `  emit ${f.name} = found.${f.name}`),
          "propagate_ck: driver",
        ].join("\n");
      }
    } else {
      const made = output(file, name, fields, told, widths);
      if ("missing" in made) missing = made.missing;
      else body = made.body;
    }

    const engine = { filter: "transform", calculate: "transform", look_up: "combine", total: "aggregate", output: "sink" }[kind];
    /** The whole file with this step in it. */
    const build = (body: string) => {
      const step = { name, kind: engine, body, lookup: kind === "look_up" ? lookFrom : undefined };
      return before ? insertBefore(text, pipeline, stage, step) : insert(text, pipeline, stage, port || undefined, step);
    };
    return { name, body, missing, build, known, field, lookFrom, theirs, mine, its, numbers };
  }

  const possible = !!at && fields.length > 0;
  const { name, body, missing, build, known, field, lookFrom, theirs, mine, its, numbers } = plan();
  // A formula tells what it gives beside its box.
  const tried = useTry(props.run, open && possible && !missing && kind !== "calculate" ? build(body) : undefined, name);
  if (!possible) return null;
  if (!open)
    return (
      <div className="row">
        <button ref={button} onClick={() => setOpen(true)}>{before ? "Add a step before this one" : "Add a step after this one"}</button>
      </div>
    );

  const apply = () => {
    onEdit(build(body), name);
    setOpen(false);
  };
  // Only the fields that make a group go on from it.
  const next = pipeline.stages.filter((s) => s.inputs.some((i) => i.stage === at && i.port === (port || undefined))).map((s) => s.name);
  const made = [...body.matchAll(/^\s*emit (\w+) =/gm)].map((m) => m[1]);
  const needed = kind === "total" && by && !before ? fields.filter((f) => f.name !== by && !made.includes(f.name)).flatMap((f) => { const users = props.uses(f.name, at, next) ?? []; return users.length ? [`${list(users)} ${users.length === 1 ? "uses" : "use"} ${f.name}, which will no longer arrive from here.`] : []; }) : [];

  return (
    <section className="panel" aria-label="New step" ref={shown}>
      <Tabs label="Kind of step" options={kinds} value={kind} onChange={setKind} />
      {stage.ports.length > 0 && (
        <label className="row">
          <span className="line-label">After</span>
          <Pick
            label="Which records"
            value={port}
            options={[...(stage.kind === "cull" ? [["", "the records it keeps"] as const] : []), ...stage.ports.map((p) => [p, `records sent to ${p}`] as const)]}
            onChange={setPort}
          />
        </label>
      )}
      <label className="row">
        <span className="line-label">Step name</span>
        <input className="code" value={name} onChange={(e) => setName(e.target.value)} />
      </label>
      {kind === "filter" && (
        <TestRow test={{ ...test, field: field ?? "" }} fields={fields} settings={pipeline.settings} onChange={setTest} live />
      )}
      {kind === "calculate" && (
        <div className="assign">
          <input aria-label="New field" className="code" placeholder="new field" value={out} onChange={(e) => setOut(e.target.value)} />
          <span aria-hidden="true">=</span>
          <Formula
            label="How it is worked out"
            live
            value={value}
            fields={known}
            name={nameable(out) ? out : "result"}
            step={name}
            text={(next) => build(`cxl: |\n  emit ${nameable(out) ? out : "result"} = ${indented(next)}`)}
            run={props.run}
            fine={props.fine}
            settings={pipeline.settings.map((s) => s.name)}
            placeholder={`${fields.find((f) => isNumber(f.type))?.name ?? "amount"} * 2`}
            onHold={setHold}
            onApply={setValue}
          />
        </div>
      )}
      {kind === "calculate" && <Cut source={value} fields={fields} />}
      {kind === "total" && (
        <label className="row">
          <span className="line-label">One group for each</span>
          <Pick label="One group for each" value={by} options={[...fields.map((f) => [f.name, f.name] as const), [ALL, "(all records together)"]]} onChange={setBy} code />
        </label>
      )}
      {kind === "total" && by && apart(pipeline, [{ stage: at! }], by === ALL ? [] : [by]) && <p className="hint">{APART}</p>}
      {kind === "total" && (
        <fieldset>
          <legend>Work out for each group</legend>
          {[ALL, ...numbers.slice(0, every ? undefined : FEW).map((f) => f.name)].map((of) => (
            <label key={of} className="check">
              <input type="checkbox" checked={totals.includes(of)} onChange={(e) => setTotals(e.target.checked ? [...totals, of] : totals.filter((t) => t !== of))} />
              <span>{of === ALL ? "Count of records" : <>Total of <span className="code">{of}</span></>}</span>
            </label>
          ))}
          {!every && numbers.length > FEW && (
            <button type="button" className="link" onClick={() => setEvery(true)}>
              {count(numbers.length - FEW)} more
            </button>
          )}
        </fieldset>
      )}
      {kind === "look_up" && (
        <>
          <label className="row">
            <span className="line-label">Look up in</span>
            <Pick label="Look up in" value={lookFrom} options={sources.map((s) => s.name)} onChange={(v) => { setOther(v); setRight(""); }} code />
          </label>
          <div className="test">
            <span>where</span>
            <Pick label={`Field from ${at}`} value={mine ?? ""} options={known.map((f) => f.name)} onChange={setLeft} code />
            <span>is the same as</span>
            <Pick label={`Field from ${lookFrom}`} value={its ?? ""} options={theirs.map((f) => f.name)} onChange={setRight} code />
          </div>
        </>
      )}
      {kind === "output" && (
        <>
          <label className="row">
            <span className="line-label">Kind of file</span>
            <Pick label="Kind of file" value={file} options={FILES} onChange={(v) => { setFile(v as FileKind); setTold({}); }} />
          </label>
          {Object.entries(ASKED[file] ?? {}).map(([label, usual]) => (
            <label key={label} className="row">
              <span className="line-label">{label}</span>
              <input
                className="code"
                value={told[label] ?? (label === "Functional group" ? groupOf(told["Transaction set"] ?? "") : usual)}
                placeholder={file === "swift" ? "optional" : undefined}
                onChange={(e) => setTold({ ...told, [label]: e.target.value })}
              />
            </label>
          ))}
          {file === "fixed_width" && (
            <fieldset>
              <legend>Width of each field, in bytes</legend>
              {fields.map((f) => (
                <label key={f.name} className="row">
                  <span className="line-label code">{f.name}</span>
                  <input className="code places" inputMode="numeric" value={widths[f.name] ?? usualWidth(f.type)} onChange={(e) => setWidths({ ...widths, [f.name]: e.target.value })} />
                </label>
              ))}
            </fieldset>
          )}
          {file === "fixed_width" && <p className="hint">Letters such as é take up two bytes or more, others one. Longer text is cut off, and a real run says how often. A number that does not fit makes the run fail.</p>}
          {isDated(file) && !missing && <p className="hint">The file says that it was made today. You can change that and its control number in the YAML.</p>}
          {!missing && placeless(file, fields).length > 0 && <p className="hint">Such a file has no place for {list(placeless(file, fields))}, so {placeless(file, fields).length > 1 ? "they are" : "it is"} left out.</p>}
        </>
      )}
      {(kind === "total" || kind === "output") && !before && (
        <p className="hint">
          {kind === "output"
            ? "It writes a copy. The steps that follow stay as they are."
            : later.size > 0
              ? "Later steps will receive the groups instead of single records. Only the field of the group and what is worked out here go on."
              : "You can add averages and other totals in its form."}
        </p>
      )}
      {needed.length > 0 && !tried?.refused && <p className="problem-text">{needed.slice(0, 4).join(" ")}{needed.length > 4 && ` ${count(needed.length - 4)} more fields are used later too.`}</p>}
      <div role="status">{missing ? <p className="hint">{missing}</p> : <Trying tried={tried} step={name} />}</div>
      <div className="row">
        <button className="primary" disabled={!!missing || (kind === "calculate" && hold)} onClick={apply}>
          Add step
        </button>
        <button onClick={() => setOpen(false)}>Cancel</button>
      </div>
    </section>
  );
}
