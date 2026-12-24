import { expect, test } from "@playwright/test";
import { readdirSync, readFileSync } from "node:fs";
import { insert, insertBefore, note, option, remove, setting } from "../src/edits";
import { condition, expression, read, setStatement, statements, typed } from "../src/pipeline";
import { at, setList, setLiteral, setScalar, string } from "../src/yaml";
import type { Scalar, Sequence } from "../src/yaml";
import { lanes } from "../src/lanes";

const folder = new URL("../../examples/pipelines/", import.meta.url);
const examples = readdirSync(folder)
  .filter((f) => f.endsWith(".yaml"))
  .map((f) => [f, readFileSync(new URL(f, folder), "utf8")] as const);
const orders = examples.find(([f]) => f === "order_fulfillment.yaml")![1];

/** Lines only in one side, in order. */
function changed(before: string, after: string) {
  const [a, b] = [before.split("\n"), after.split("\n")];
  let head = 0;
  while (head < a.length && a[head] === b[head]) head++;
  let tail = 0;
  while (tail < Math.min(a.length, b.length) - head && a.at(-1 - tail) === b.at(-1 - tail)) tail++;
  return [a.slice(head, a.length - tail), b.slice(head, b.length - tail)];
}

test("every example is listed with its line range", () => {
  expect(examples.length).toBeGreaterThan(8);
  for (const [file, text] of examples) {
    const pipeline = read(text);
    expect(pipeline, file).toBeTruthy();
    for (const s of pipeline!.stages) {
      const lines = text.split("\n").slice(s.firstLine - 1, s.lastLine);
      expect(lines[0], file).toMatch(/^\s*- /);
      expect(lines.join("\n"), file).toContain(s.name);
      expect(lines.at(-1)!.trim(), file).not.toBe("");
      expect(lines.at(-1)!.trim(), file).not.toMatch(/^#/);
    }
    const { rails } = lanes(pipeline!);
    for (const [i, s] of pipeline!.stages.entries()) {
      const linked = s.inputs.length > 0;
      expect(rails[i].joins.length > 0 || rails[i].above.includes(rails[i].lane), `${file} ${s.name}`).toBe(linked);
    }
  }
});

for (const eol of ["\n", "\r\n"]) {
  const text = orders.replaceAll("\n", eol);
  const label = eol === "\n" ? "LF" : "CRLF";

  test(`changing one option changes one line (${label})`, () => {
    const lookup = read(text)!.stages.find((s) => s.name === "product_lookup")!;
    const next = option(text, lookup, "on_miss", "skip")!;
    expect(changed(text, next)).toEqual([
      [`      on_miss: null_fields${eol.slice(0, -1)}`],
      [`      on_miss: skip${eol.slice(0, -1)}`],
    ]);
  });

  test(`an option the file leaves out is added once (${label})`, () => {
    const lookup = read(text)!.stages.find((s) => s.name === "product_lookup")!;
    const next = option(text, lookup, "max_output_rows", "10")!;
    const [gone, came] = changed(text, next);
    expect(gone).toEqual([]);
    expect(came.map((l) => l.trim())).toEqual(["max_output_rows: 10"]);
    expect(string(read(next)!.stages.find((s) => s.name === "product_lookup")!.config, "max_output_rows")).toBe("10");
  });

  test(`editing one expression keeps comments and other lines (${label})`, () => {
    const lookup = read(text)!.stages.find((s) => s.name === "product_lookup")!;
    const block = at(lookup.config, "cxl") as Scalar;
    const s = statements(block.value).find((x) => x.name === "is_high_value")!;
    const next = setLiteral(text, block, setStatement(block.value, s, "emit is_high_value = false"));
    const [gone, came] = changed(text, next);
    expect(gone).toHaveLength(1);
    expect(came).toEqual([`        emit is_high_value = false${eol.slice(0, -1)}`]);
    const without = setLiteral(text, block, setStatement(block.value, s, null));
    expect(changed(text, without)[1]).toEqual([]);
    expect(setLiteral(text, block, block.value)).toBe(text);
  });

  test(`adding and then removing a step restores the file (${label})`, () => {
    const pipeline = read(text)!;
    const after = pipeline.stages.find((s) => s.name === "normalize_fields")!;
    const step = { name: "keep_some", kind: "transform", body: "cxl: |\n  filter quantity > 2" };
    const next = insert(text, pipeline, after, undefined, step)!;
    const now = read(next)!;
    expect(now.stages.find((s) => s.name === "product_lookup")!.inputs[0].stage).toBe("keep_some");
    expect(now.stages.find((s) => s.name === "keep_some")!.inputs[0].stage).toBe("normalize_fields");
    expect(next.includes("\r\n")).toBe(eol === "\r\n");
    if (eol === "\r\n") expect(next.replaceAll("\r\n", "")).not.toContain("\n");
    const back = remove(next, now, now.stages.find((s) => s.name === "keep_some")!)!;
    expect(back).toBe(text);
  });
}

test("a step can join one branch of a split, or go before an output", () => {
  const pipeline = read(orders)!;
  const split = pipeline.stages.find((s) => s.name === "route_priority")!;
  const step = { name: "extra", kind: "transform", body: "cxl: |\n  emit a = 1" };
  const next = read(insert(orders, pipeline, split, "priority_report", step)!)!;
  expect(next.stages.find((s) => s.name === "priority_report")!.inputs[0]).toMatchObject({ stage: "extra" });
  expect(next.stages.find((s) => s.name === "fulfilled_orders")!.inputs[0]).toMatchObject({ port: "fulfilled_orders" });
  const sink = pipeline.stages.find((s) => s.name === "fulfilled_orders")!;
  const before = read(insertBefore(orders, pipeline, sink, step)!)!;
  expect(before.stages.find((s) => s.name === "extra")!.inputs[0]).toMatchObject({
    stage: "route_priority",
    port: "fulfilled_orders",
  });
  // An output reads a copy. Nothing that was there reads from it.
  const copy = read(insert(orders, pipeline, pipeline.stages[0], undefined, { name: "copy", kind: "sink", body: "name: copy" })!)!;
  expect(copy.stages.find((s) => s.name === "normalize_fields")!.inputs[0].stage).toBe("orders");
});

test("shared settings name every stage that reads them", () => {
  const pipeline = read(orders)!;
  const limit = pipeline.settings.find((s) => s.name === "high_value_threshold")!;
  expect(limit.uses).toEqual(["product_lookup"]);
  const [gone, came] = changed(orders, setting(orders, limit, "200")!);
  expect(gone).toHaveLength(1);
  expect(came).toEqual(["    high_value_threshold: { type: int, default: 200 }"]);
});

test("written values read back as the same text", () => {
  const stage = read(orders)!.stages[2];
  for (const value of [
    "plain words", "true", "12", "", " led", "a: b", "# no", "it's", 'say "hi"', "[x]", "- a", "ünï", "a\\b", "*", "null", "1e5",
  ]) {
    const next = note(orders, stage, value)!;
    expect(read(next)!.stages[2].note, JSON.stringify(value)).toBe(value);
  }
  const flow = "a: [1, 'x y']\nb: 'it''s'\n";
  const root = read(`nodes:\n  - { name: a, type: source }\n${flow}`)!.root;
  const text = `nodes:\n  - { name: a, type: source }\n${flow}`;
  const next = setList(text, at(root, "a") as Sequence, ["p", "q: r"]);
  expect(next).toContain('a: [p, "q: r"]');
  expect(setScalar(text, at(root, "b") as Scalar, "z")).toContain("b: 'z'");
});

test("simple conditions survive a round trip and others are left alone", () => {
  for (const source of [
    'a == "x"',
    'a == "x" or b.c != "y"',
    "n >= 5 and n < 10.5",
    "n > $vars.limit",
    'name.contains("a \\"b\\"")',
    "a.is_empty()",
    "ok == true",
  ])
    expect(expression(condition(source)!)).toBe(source);
  for (const source of [
    "",
    "a",
    "a == b",
    "a > 1 and",
    "a > 1 and b > 1 or c > 1",
    "(a > 1)",
    "upper(a) == \"X\"",
    "a + 1 > 2",
  ])
    expect(condition(source), source).toBeUndefined();
  const t = { field: "f", op: "==", value: "7", text: false };
  expect(expression({ tests: [typed(t, "string")], join: "and" })).toBe('f == "7"');
  expect(expression({ tests: [typed({ ...t, text: true }, "int")], join: "and" })).toBe("f == 7");
});

test("broken YAML is not guessed at", () => {
  expect(read("nodes: [")).toBeUndefined();
  expect(read("a: 1\n---\nb: 2\n")).toBeUndefined();
  expect(read(orders.replace("name: products", "name: orders"))).toBeUndefined();
});
