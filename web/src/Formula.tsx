import { useEffect, useId, useRef, useState } from "react";
import type { ReactNode } from "react";
import type { Record_, Refused, Sample } from "./api";
import type { Field } from "./Conditions";
import { cause, failing, fault, stopped } from "./faults";
import { TOTALS, isDate, isNumber, reserved } from "./pipeline";
import { outcome, count, show } from "./words";

/** Run a draft and look at one of its steps, without keeping anything. */
export type Try = (text: string, step: string, signal: AbortSignal) => Promise<{ sample: Sample } | Refused>;
/** Without a sample or a reason, no answer could be had. */
export type Tried = { text: string; run: Try; sample?: Sample; refused?: string };

/** The answer for a draft that is still being written, once it rests. */
export function useTry(run: Try | undefined, text: string | undefined, step: string): Tried | undefined {
  const [tried, setTried] = useState<Tried>();
  useEffect(() => {
    if (!run || text === undefined) return;
    const stop = new AbortController();
    const wait = setTimeout(() => {
      run(text, step, stop.signal)
        .then((r) => {
          if (stop.signal.aborted) return;
          if ("sample" in r) return setTried({ text, run, sample: r.sample });
          const why = typeof r.refused === "object" && "invalid" in r.refused ? r.refused.invalid : undefined;
          // Data that cannot be prepared says nothing about the draft.
          setTried({ text, run, refused: why && !why.startsWith("The test ") ? why : undefined });
        })
        // Without an answer the form works as it does without test runs.
        .catch(() => {
          if (!stop.signal.aborted) setTried({ text, run });
        });
    }, 450);
    return () => {
      clearTimeout(wait);
      stop.abort();
    };
  }, [run, text, step]);
  // The same text can give something else with other test data.
  return tried && tried.text === text && tried.run === run ? tried : undefined;
}

const quiet = (source: string) => source.replace(/"(?:[^"\\]|\\.)*"|'(?:[^'\\]|\\.)*'|#\d[^#\n]*#|#[^\n]*/g, " ");

/** The fields that a formula reads, each with the input that it names. */
export function reads(source: string): { of?: string; field: string }[] {
  return [...quiet(source).matchAll(/(?<![\w.$])([A-Za-z_]\w*)(?:\s*\.\s*([A-Za-z_]\w*))?(?!\w)(\s*\()?/g)].flatMap(([, first, second, call]) => {
    // A function of a value, or one without a value before it.
    if (call) return second ? [{ field: first }] : [];
    return second ? [{ of: first, field: second }] : [{ field: first }];
  });
}

type Reading = { /** The inputs of a look-up, by the names its formulas give them. */ inputs?: { name: string; stage: string }[]; /** Names that stand for something else by then. */ taken?: string[]; /** It makes groups, not records. */ group?: boolean };

/** Whether a formula names something that may not arrive. */
function strange(source: string, fields: Field[], settings: string[], { inputs = [], taken = [], group }: Reading) {
  const bare = quiet(source);
  if ([...bare.matchAll(/\$vars\.(\w+)/g)].some(([, name]) => !settings.includes(name))) return true;
  return [...bare.matchAll(/(?<![\w.$])([A-Za-z_]\w*)(?!\w)(?:\s*\.\s*([A-Za-z_]\w*))?(\s*\()?/g)].some(([, word, next, call]) => {
    if (reserved(word) || taken.includes(word)) return false;
    // Only a grouping has functions without a value before them.
    if (call && !next) return !group || !TOTALS.has(word);
    return !fields.some((f) => f.name === (next && inputs.some((i) => i.name === word) ? `${word}.${next}` : word));
  });
}

/** One of the first records, with the values that a formula reads, as far as
 * they are known, and the one it gives. */
function First({ sample, source, name, inputs, taken = [], group }: Reading & { sample: Sample; source: string; name: string }) {
  const { records, stage } = sample;
  const given = (r: Record_) => {
    // A record that is left out keeps the value it came with.
    if (stage.outcomes.some((o) => o.key === r.after.outcome && o.ends)) return;
    const value = r.after.cells[r.fields.indexOf(name)];
    return value === undefined || (typeof value === "object" && value && "missing" in value) ? undefined : value;
  };
  const at = records.findIndex((r) => given(r) !== undefined);
  if (at < 0) return null;
  const record = records[at];
  // A look-up tells only the values of the record that it is for.
  const own = inputs?.filter((i) => i.stage === record.from);
  const read = reads(source).flatMap(({ of, field }) => {
    const i = record.before_fields?.indexOf(field) ?? -1;
    if (i < 0 || (inputs ? own!.length !== 1 || of !== own![0].name : of || taken.includes(field))) return [];
    return [{ f: of ? `${of}.${field}` : field, v: record.before!.cells[i] }];
  });
  const once = read.filter(({ f }, i) => read.findIndex((r) => r.f === f) === i);
  return (
    <span>
      {at ? `${group ? "Group" : "Record"} ${count(record.after.from.number)}` : group ? "First group" : "First record"}: {once.map(({ f, v }, i) => (
        <span key={f}>
          {i > 0 && ", "}
          {f} <span className="code">{show(v)}</span>
        </span>
      ))}
      {once.length > 0 && " gives "}
      <strong className="code">{show(given(record)!)}</strong>
    </span>
  );
}

/** Ways to begin a formula, for the fields at hand. */
function starts(fields: Field[]): [string, string][] {
  const [numbers, texts, date] = [fields.filter((f) => isNumber(f.type)), fields.filter((f) => f.type && /^string\??$/i.test(f.type)), fields.find((f) => f.type && /^string\??$/i.test(f.type) && /date|day/i.test(f.name))];
  const all: [string, string][] = [];
  if (numbers.length > 1) all.push(["Multiply two numbers", `${numbers[0].name} * ${numbers[1].name}`]);
  if (numbers.length) all.push(["Round a number", `${numbers[0].name}.round(2)`], ["Choose by a number", `if ${numbers[0].name} > 10 then "many" else "few"`]);
  if (texts.length > 1) all.push(["Join two texts", `${texts[0].name}.concat(" ", ${texts[1].name})`]);
  if (date) all.push(["Read a date", `${date.name}.to_date("%Y-%m-%d")`]);
  if (fields.some((f) => isDate(f.type))) all.push(["Year of a date", `${fields.find((f) => isDate(f.type))!.name}.year()`]);
  return all;
}

const FEW = 12;

/** A box for an expression, with the fields it can use, a few ways to begin,
 * and what it gives for the test data before it is applied. */
export function Formula({
  label,
  value,
  onApply,
  live = false,
  onHold,
  fields,
  name,
  step,
  text: next,
  run,
  fine,
  settings,
  placeholder,
  again = false,
  children,
  ...reading
}: Reading & {
  label: string;
  value: string;
  onApply: (value: string) => void;
  /** Hand on each keystroke. Something else applies it. */
  live?: boolean;
  /** Told when it must not be applied yet, or no longer. */
  onHold?: (hold: boolean) => void;
  fields: Field[];
  /** The field that it sets. */
  name: string;
  /** The step it is tried in. */
  step: string;
  /** The pipeline with this value in place. */
  text: (value: string) => string | undefined;
  run?: Try;
  /** The pipeline has no problem without this value. Not set while that is not known. */
  fine?: boolean;
  /** The names of the settings of the pipeline. */
  settings: string[];
  placeholder?: string;
  /** The step sets the field once more later, so what it ends up with is not from here. */
  again?: boolean;
  children?: (value: string) => ReactNode;
}) {
  const id = useId();
  const box = useRef<HTMLTextAreaElement>(null);
  const [own, setOwn] = useState(value);
  const [open, setOpen] = useState(false);
  // A press that takes the focus away must still end on what it began on, so
  // nothing below moves until it is over.
  const pressed = useRef(false);
  const left = useRef(false);
  useEffect(() => {
    if (!open) return;
    const down = () => void (pressed.current = true);
    const up = () => {
      pressed.current = false;
      if (left.current) setTimeout(() => left.current && setOpen(false));
    };
    window.addEventListener("pointerdown", down, true);
    window.addEventListener("pointerup", up);
    window.addEventListener("pointercancel", up);
    return () => {
      window.removeEventListener("pointerdown", down, true);
      window.removeEventListener("pointerup", up);
      window.removeEventListener("pointercancel", up);
    };
  }, [open]);
  const [all, setAll] = useState(false);
  const [held, setHeld] = useState(false);
  useEffect(() => {
    setOwn(value);
    setHeld(false);
  }, [value]);
  const now = live ? value : own;
  const draft = (open || held || now !== value) && now.trim() && name ? next(now) : undefined;
  const tried = useTry(run, draft, step);
  // Files that cannot be read are no fault of the formula.
  const wrong = tried?.refused && /^(\[?E\d|YAML)/.test(tried.refused) ? fault(tried.refused, () => fields.map((f) => f.name)) : undefined;
  const here = !!wrong && (wrong.step ?? step) === step;
  // A fault in this step keeps a formula from being applied, unless there was
  // one before: two of them can only be put right one after the other. A later
  // step may be changed next.
  const bad = !now.trim() ? "Enter a value, or remove the field." : here && fine && !live && now !== value ? `Not applied. ${wrong.says}` : undefined;
  // Someone can move on before the answer is there. Nothing typed is lost then,
  // and a problem is told where it stands.
  const waiting = useRef<() => void>(undefined);
  waiting.current = held ? () => onApply(now) : undefined;
  useEffect(() => () => waiting.current?.(), []);
  const change = (text: string) => {
    setHeld(false);
    if (live) onApply(text);
    else setOwn(text);
  };
  // A name that is not known here waits for the answer of the engine.
  const unsure = (fine === undefined && here) || (!!run && fine !== false && draft !== undefined && !tried && strange(now, fields, settings, reading));
  const apply = () => {
    if (live || now === value || bad) return;
    if (unsure) return setHeld(true);
    setHeld(false);
    onApply(now);
  };
  useEffect(() => {
    if (!held || unsure) return;
    setHeld(false);
    apply();
  }, [held, unsure]);
  const hold = live && ((here && fine === true) || unsure);
  useEffect(() => onHold?.(hold), [hold]);
  const insert = (piece: string) => {
    const at = box.current!;
    const [from, to] = [at.selectionStart, at.selectionEnd];
    change(now.slice(0, from) + piece + now.slice(to));
    requestAnimationFrame(() => {
      at.focus();
      at.setSelectionRange(from + piece.length, from + piece.length);
    });
  };
  const offered = fields.slice(0, all ? undefined : FEW);
  const halt = tried?.sample && stopped(tried.sample.stage);
  const failure = tried?.sample?.failure;
  const told = !bad && (wrong ? (here ? wrong.says : fine && `This would stop the pipeline from running. ${wrong.says}`) : halt ? `${halt} ${cause(tried!.sample!.records.find((r) => r.after.detail)?.after.detail) ?? ""}` : failure ? `The run would fail. ${failing(failure, draft)}` : "");
  return (
    <span
      className="entry formula"
      onFocus={() => {
        left.current = false;
        setOpen(true);
      }}
      onBlur={(e) => {
        if (e.currentTarget.contains(e.relatedTarget)) return;
        left.current = true;
        if (!pressed.current) setOpen(false);
        apply();
      }}
    >
      <textarea
        ref={box}
        id={id}
        className="code"
        aria-label={label}
        aria-invalid={(!live && !!bad) || undefined}
        aria-describedby={`${id}-says`}
        spellCheck={false}
        autoComplete="off"
        placeholder={placeholder}
        rows={Math.min(8, now.split("\n").length + Math.floor(now.length / 70))}
        value={now}
        onChange={(e) => change(e.target.value)}
        onKeyDown={(e) => {
          if (e.key === "Escape" && !live) change(value);
          if (e.key === "Enter" && !e.shiftKey) {
            e.preventDefault();
            apply();
          }
        }}
      />
      <span id={`${id}-says`} role="status" className="says">
        {bad && (now.trim() || !live) ? <span className="problem-text">{bad}</span> : told ? <span className="problem-text">{told}{" "}</span> : held || (live && unsure) ? <span className="hint">Checking this before it is applied…</span> : null}
        {/* A later step can fail although this gives a value. */}
        {open && !bad && !halt && !held && !(live && unsure) && tried?.sample && !again && <First sample={tried.sample} source={now} name={name} {...reading} />}
      </span>
      {children?.(now)}
      {open && (
        <span className="helps">
          <span className="row" role="group" aria-label="Fields to use">
            <span className="hint">Fields</span>
            {offered.map((f) => (
              <button key={f.name} type="button" className="chip code" title={f.type} onMouseDown={(e) => e.preventDefault()} onClick={() => insert(f.name)}>
                {f.name}
              </button>
            ))}
            {fields.length > offered.length && (
              <button type="button" className="link" onClick={() => setAll(true)}>
                {count(fields.length - offered.length)} more
              </button>
            )}
          </span>
          {!now.trim() && starts(fields).length > 0 && (
            <span className="row" role="group" aria-label="Ways to begin">
              <span className="hint">Begin with</span>
              {starts(fields).map(([says, source]) => (
                <button key={says} type="button" className="link" onMouseDown={(e) => e.preventDefault()} onClick={() => insert(source)}>
                  {says}
                </button>
              ))}
            </span>
          )}
        </span>
      )}
    </span>
  );
}

/** What a new step would do to the test data, or break. */
export function Trying({ tried, step }: { tried?: Tried; step: string }) {
  if (!tried) return null;
  if (tried.refused) {
    const { step: at = step, says } = fault(tried.refused);
    return <p className="problem-text">{at === step ? says : `Adding this would stop the pipeline from running. ${says}`}</p>;
  }
  if (!tried.sample) return null;
  const { stage, failure } = tried.sample;
  const parts = stage.outcomes.filter((o) => o.total || stage.outcomes.length < 3).map((o) => `${count(o.total)} ${outcome(o, stage.kind)}`);
  return (
    <p className="hint">
      With the test data: {parts.join(", ")}.{failure && " The run would fail."}
    </p>
  );
}
