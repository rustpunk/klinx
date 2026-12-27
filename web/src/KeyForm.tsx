// The fields that make a correlation group of a source, each with what it
// would cost on the records of the last test.
import { useState } from "react";
import type { Cost } from "./api";
import { costOf, keyOf, records, sayGroups } from "./correlation";
import { Cost as CostBar, KeyFields, Sizes } from "./Correlation";
import type { Asked } from "./Correlation";
import { tie } from "./edits";
import { Line } from "./parts";
import type { FormProps } from "./StageForm";
import { useAnswer } from "./useRuns";
import { count, list } from "./words";
import { at, string, strings } from "./yaml";

/** The fields that are offered before the rest is asked for. */
const SOME = 6;
/** The server works out no more keys at once. */
const MOST = 99;

export function KeyForm(props: FormProps) {
  const { stage, text, pipeline, fieldsOf, groups, onEdit, onYaml } = props;
  const [every, setEvery] = useState(false);
  const node = at(stage.config, "correlation_key");
  const one = string(stage.config, "correlation_key");
  const now = one !== undefined ? [one] : strings(stage.config, "correlation_key");
  if (stage.locked || !stage.config) return null;
  // A template, or something else that does not name its fields.
  if (node && (!now.length || (node.kind === "seq" && node.items.length !== now.length)))
    return (
      <Line label="Correlation group">
        <p className="hint">
          Its fields are written in a way that the form cannot change.{" "}
          <button className="link" onClick={onYaml}>
            Edit it in the YAML
          </button>
        </p>
      </Line>
    );
  const known = fieldsOf(stage.name).map((f) => f.name);
  const all = [...now, ...known.filter((f) => !now.includes(f))];
  const shown = all.slice(0, every ? undefined : Math.max(SOME, now.length));
  const same = pipeline.stages.filter((s) => {
    const key = string(s.config, "correlation_key");
    const other = key !== undefined ? [key] : strings(s.config, "correlation_key");
    return s.kind === "source" && s.name !== stage.name && now.length > 0 && other.join("\0") === now.join("\0");
  });
  const fields: Fields = { source: stage.name, now, shown, onChange: (f, on) => onEdit(tie(text, stage, f, on)) };
  return (
    <Line label="Correlation group">
      <div className="key-form">
        <fieldset>
          <legend className="visually-hidden">Fields that make a correlation group</legend>
          {groups ? <Costed asked={groups} {...fields} /> : <Choices {...fields} />}
          {all.length > shown.length && (
            <p>
              <button className="link" onClick={() => setEvery(true)}>
                Show all {count(all.length)} fields
              </button>
            </p>
          )}
        </fieldset>
        <div className="stack tight">
          {now.length ? (
            <p>
              Records with the same <KeyFields fields={now} /> in <span className="code">{stage.name}</span> are one correlation group. <strong>If one of them fails, none of them is written.</strong>
            </p>
          ) : (
            <p>
              <strong>A record that fails is left out alone.</strong> Choose one or more fields to keep records together that belong together. If one of them fails, none of them is written.
            </p>
          )}
          {same.length > 0 && (
            <p className="hint">
              {list(same.map((s) => s.name))} {same.length === 1 ? "goes" : "go"} by the same {now.length === 1 ? "field" : "fields"}. The correlation groups stay apart: a record that fails in one source holds nothing back in another.
            </p>
          )}
          <Tested asked={groups} source={stage.name} now={now} />
        </div>
      </div>
    </Line>
  );
}

type Fields = { source: string; now: string[]; shown: string[]; onChange: (field: string, on: boolean) => void };

/** The fields to choose from, with what each choice would have cost in the last test. */
function Costed({ asked, ...fields }: Fields & { asked: Asked }) {
  const { source, now, shown } = fields;
  const by = shown.slice(0, MOST).map((f) => (now.includes(f) ? now.filter((n) => n !== f) : [...now, f]));
  const { value } = useAnswer<Cost[]>(asked.host, asked.opened, asked.trial, by.length ? { keyed: { stage: source, by } } : undefined, [], asked.gone);
  return <Choices {...fields} costs={value?.length === by.length ? value : undefined} of={keyOf(asked.all, source)?.records} />;
}

function Choices({ now, shown, onChange, costs, of }: Fields & { costs?: Cost[]; /** The records of the source, where they are known. */ of?: number }) {
  const most = of ?? Math.max(1, ...(costs ?? []).map((c) => (c ? costOf(c) : 0)));
  return shown.map((f, i) => {
    const on = now.includes(f);
    const cost = costs?.[i];
    return (
      <label key={f} className="tie">
        <input type="checkbox" checked={on} onChange={() => onChange(f, !on)} />
        <span className={on ? "keyed" : "code"}>{f}</span>
        {cost && (
          <>
            <small>
              {on ? "Without it" : now.length ? "With it too" : "With it"}, <strong>{records(costOf(cost))}</strong> left out
            </small>
            <CostBar failed={cost.failed} held={cost.held} of={most} />
          </>
        )}
      </label>
    );
  });
}

/** What the key does to the records of the last test, once that ran with it. */
function Tested({ asked, source, now }: { asked?: Asked; source: string; now: string[] }) {
  const key = keyOf(asked?.all, source);
  if (!key || key.fields.join("\0") !== now.join("\0")) return null;
  return (
    <>
      <p>
        This makes {sayGroups(key.groups)} of up to {records(key.largest)}. <strong>{records(costOf(key))}</strong> of this test {costOf(key) === 1 ? "is" : "are"} left out.
      </p>
      {key.alone > 0 && <p className="hint">{records(key.alone)} without a value for it {key.alone === 1 ? "is a correlation group of its own" : "are correlation groups of their own"}.</p>}
      <Sizes source={key} />
    </>
  );
}
