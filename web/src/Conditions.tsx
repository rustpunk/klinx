import { DATE, besides, condition, expression, isDate, isNumber, nameable, typed, uncut } from "./pipeline";
import type { Condition, Setting, Test } from "./pipeline";
import { Entry, Pick } from "./parts";
import { OPS, noValue } from "./words";

export type Field = { name: string; type?: string };

const ORDERED = new Set([">=", ">", "<=", "<"]);

export function Cut({ source, fields }: { source: string; fields: Field[] }) {
  const better = uncut(source, fields);
  if (!better) return null;
  return (
    <p className="hint">
      A whole number divided by a whole number loses its decimals. To keep them, write <span className="code">{better}</span>.
    </p>
  );
}

export function TestRow({
  test,
  fields,
  settings,
  onChange,
  onRemove,
  live,
}: {
  test: Test;
  fields: Field[];
  settings: Setting[];
  onChange: (test: Test) => void;
  onRemove?: () => void;
  live?: boolean;
}) {
  const type = fields.find((f) => f.name === test.field)?.type;
  const shared = settings.find((s) => test.value === `$vars.${s.name}` && !test.text);
  const put = (part: Partial<Test>) => onChange(typed({ ...test, ...part }, typeOf(part.field) ?? type));
  const other = noValue(test.op) || test.op === "contains" || test.op === "starts_with" || shared ? undefined : besides(test.value, type);
  const typeOf = (name?: string) => fields.find((f) => f.name === name)?.type;
  return (
    <div className="test">
      <Pick label="Field" value={test.field} options={fields.map((f) => f.name).filter((f) => f === test.field || nameable(f))} onChange={(field) => put({ field })} code />
      <Pick label="Comparison" value={test.op} options={OPS} onChange={(op) => put({ op })} />
      {noValue(test.op) ? null : shared ? (
        <span className="shared">
          <span className="code">{shared.name}</span> ({shared.value})
          <button className="link" onClick={() => put({ value: shared.value ?? "", text: /^string/i.test(shared.type) })}>
            Use a fixed value here
          </button>
        </span>
      ) : (
        <Entry
          label="Value"
          value={test.value}
          live={live}
          onApply={(value) => put({ value })}
          check={(v) =>
            ORDERED.has(test.op) && isNumber(type) && !/^-?\d+(\.\d+)?$/.test(v.trim())
              ? `${test.field} is a number. Enter a number.`
              : isDate(type) && !noValue(test.op) && !DATE.test(v.trim())
                ? `${test.field} is a date. Enter it as year-month-day, such as 2026-01-31.`
                : undefined
          }
        />
      )}
      {other && (
        <Pick
          label="Compare as"
          value={test.text ? "text" : "other"}
          options={[
            ["text", "Text"],
            ["other", other[0].toUpperCase() + other.slice(1)],
          ]}
          onChange={(as) => put({ text: as === "text" })}
        />
      )}
      {onRemove && (
        <button onClick={onRemove} aria-label={`Remove the condition on ${test.field}`}>
          Remove
        </button>
      )}
    </div>
  );
}

export function Conditions({
  source,
  fields,
  settings,
  onChange,
}: {
  source: string;
  fields: Field[];
  settings: Setting[];
  onChange: (source: string) => void;
}) {
  const rule = condition(source);
  if (!rule)
    return (
      <div className="stack">
        <Entry label="Condition" value={source} onApply={onChange} code lines />
        <span className="hint">This rule is written as an expression.</span>
      </div>
    );
  const put = (next: Condition) => onChange(expression(next));
  const first = fields[0];
  return (
    <div className="stack">
      {rule.tests.map((test, i) => (
        <TestRow
          key={i}
          test={test}
          fields={fields}
          settings={settings}
          onChange={(t) => put({ ...rule, tests: rule.tests.map((old, j) => (j === i ? t : old)) })}
          onRemove={
            rule.tests.length > 1 ? () => put({ ...rule, tests: rule.tests.filter((_, j) => j !== i) }) : undefined
          }
        />
      ))}
      <div className="row">
        {rule.tests.length > 1 && (
          <Pick
            label="How the conditions combine"
            value={rule.join}
            options={[
              ["and", "All of these must be true"],
              ["or", "Any one of these is enough"],
            ]}
            onChange={(join) => put({ ...rule, join: join as "and" | "or" })}
          />
        )}
        {first && (
          <button
            onClick={() =>
              put({
                ...rule,
                tests: [...rule.tests, typed({ field: first.name, op: "==", value: isNumber(first.type) ? "0" : isDate(first.type) ? new Date().toISOString().slice(0, 10) : "", text: true }, first.type)],
              })
            }
          >
            Add a condition
          </button>
        )}
      </div>
    </div>
  );
}
