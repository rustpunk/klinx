import { expect, test } from "@playwright/test";
import { readdirSync, readFileSync } from "node:fs";
import { insert, insertBefore, insertSource, note, onError, option, removable, remove, setting } from "../src/edits";
import { besides, condition, crowded, expression, nameable, read, rename, replaced, rewritten, sameFile, setStatement, sets, statements, typed, uncut } from "../src/pipeline";
import { addValue, at, contentEnd, dropValue, insertItem, parse, removeItem, retyped, scalar, setKey, setLiteral, setScalar, string } from "../src/yaml";
import type { Mapping, Scalar, Sequence } from "../src/yaml";
import { lanes } from "../src/lanes";
import { readCsv, records, source, starter, stepName } from "../src/start";
import { fieldsIn, located, nameFile, naming, putIn, setEmpty, takeOut } from "../src/schemas";
import { diff } from "../src/diff";
import { columns, follow, onlyColumn, renames, setColumn, usedBy } from "../src/renames";
import { does, reason, share } from "../src/words";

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

test("a grouping says when it keeps files apart", () => {
  const source = (name: string, more = "path: ./a.csv") => `  - { type: source, name: ${name}, config: { name: ${name}, type: csv, ${more} } }\n`;
  const step = (type: string, name: string, input: string, config = "") => `  - { type: ${type}, name: ${name}, ${input}, config: { ${config} } }\n`;
  const says = (nodes: string) => {
    const pipeline = read(`nodes:\n${nodes}`)!;
    return does(pipeline.stages.at(-1)!, pipeline);
  };
  const merged = source("a") + source("b") + step("merge", "m", "inputs: [a, b]");
  const total = (input: string, config = "") => step("aggregate", "zz", `input: ${input}`, config);
  expect(says(source("a") + total("a", "group_by: [k]"))).toBe("Groups by k");
  expect(says(source("a") + total("a"))).toBe("Totals every record");
  expect(says(merged + total("m", "group_by: [k]"))).toBe("Groups by k, each file on its own");
  expect(says(merged + total("m", "group_by: []"))).toBe("Totals each file on its own");
  for (const many of ["paths: [./a.csv, ./b.csv]", "glob: ./*.csv", "regex: a"]) expect(says(source("a", many) + total("a"))).toBe("Totals each file on its own");
  // What the engine does behind each kind of step, checked with the engine.
  expect(says(merged + step("cull", "s", "input: m") + total("s"))).toBe("Totals each file on its own");
  expect(says(merged + step("route", "s", "input: m", "default: rest") + total("s.rest"))).toBe("Totals each file on its own");
  expect(says(merged + step("envelope", "s", "body: m", "strategy: preserve") + total("s"))).toBe("Totals each file on its own");
  expect(says(merged + step("envelope", "s", "body: m", "strategy: concat") + total("s"))).toBe("Totals every record");
  expect(says(merged + step("reshape", "s", "input: m") + total("s"))).toBe("Totals every record");
  expect(says(merged + step("aggregate", "s", "input: m") + total("s"))).toBe("Totals every record");
  expect(says(merged + total("m", "group_by: [k], time_window: { tumbling: { size: 1h } }"))).toBe("Groups by k and time");
  // Only the files of the input that goes on count in a look-up.
  expect(says(source("a") + source("b") + step("combine", "s", "input: { l: a, r: b }") + total("s"))).toBe("Totals every record");
  // Two branches of one file are still one file.
  const branches = step("transform", "s", "input: a") + step("transform", "t", "input: a") + step("merge", "m", "inputs: [s, t]");
  expect(says(source("a") + branches + total("m"))).toBe("Totals every record");
  // Records tied together by a field that is left out are grouped as one.
  const tied = source("a", "correlation_key: v") + source("b", "correlation_key: [v]") + step("merge", "m", "inputs: [a, b]");
  expect(says(tied + total("m", "group_by: [k]"))).toBe("Groups by k");
  expect(says(tied + total("m", "group_by: [k, v]"))).toBe("Groups by k and v, each file on its own");
});

test("filters one after the other are all told", () => {
  const says = (...lines: string[]) => {
    const pipeline = read(`nodes:\n  - type: transform\n    name: t\n    config:\n      cxl: |\n${lines.map((l) => `        ${l}\n`).join("")}`)!;
    return does(pipeline.stages[0], pipeline);
  };
  expect(says("filter a > 1", "filter b == 2 and c == 3")).toBe("Keeps records where a is more than 1 and b is 2 and c is 3");
  expect(says("filter a > 1 or b == 2")).toBe("Keeps records where a is more than 1 or b is 2");
  expect(says("filter a > 1", "filter b == 2 or c == 3")).toBe("Keeps some of the records");
});

test("a value in single quotes keeps them", () => {
  const put = (was: string, value: string) => {
    const text = `a: ${was}\n`;
    const next = setScalar(text, at(parse(text), "a") as Scalar, value);
    expect(string(parse(next), "a")).toBe(value);
    return next;
  };
  expect(put("'x: 1'", "y: 2")).toBe("a: 'y: 2'\n");
  expect(put("'x'", "it's \\ \"so\"")).toBe("a: 'it''s \\ \"so\"'\n");
  expect(put("'x'", "é")).toBe("a: 'é'\n");
  expect(put("'x'", "a\tb")).toBe('a: "a\\tb"\n');
  expect(put('"x: 1"', "y: 2")).toBe('a: "y: 2"\n');
});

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
  const [gone, came] = changed(orders, setting(orders, limit, "200 ")!);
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
  expect(addValue(text, at(root, "a") as Sequence, "q: r")).toContain("a: [1, 'x y', \"q: r\"]");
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
  // Without a type, a value keeps being what it was.
  for (const type of ["string", "int", "date", "bool?"]) expect(besides("5", type)).toBeUndefined();
  for (const type of [undefined, "any", "date_time"]) {
    const again = (source: string, part = {}) => expression({ tests: [typed({ ...condition(source)!.tests[0], ...part }, type)], join: "and" });
    expect(again("f > 5", { op: ">=" })).toBe("f >= 5");
    expect(again("f > 5", { value: "6" })).toBe("f > 6");
    expect(again("f == true", { op: "!=" })).toBe("f != true");
    expect(again("f > #2024-01-01#", { op: "<" })).toBe("f < #2024-01-01#");
    expect(again('f == "5"', { op: "!=" })).toBe('f != "5"');
    expect(again('f == "true"', { value: "false" })).toBe('f == "false"');
    expect(again("f == 5", { value: "north" })).toBe('f == "north"');
    // Whoever edits it can say which it is.
    expect(besides("5", type)).toBe("a number");
    expect(again('f == "5"', { text: false })).toBe("f == 5");
    expect(again("f == true", { text: true })).toBe('f == "true"');
  }
});

test("broken YAML is not guessed at", () => {
  expect(read("nodes: [")).toBeUndefined();
  expect(read("a: 1\n---\nb: 2\n")).toBeUndefined();
  expect(read(orders.replace("name: products", "name: orders"))).toBeUndefined();
});

/** A pipeline with one step whose settings are given as they are written. */
const step = (config: string, eol = "\n") =>
  `nodes:\n  - type: aggregate\n    name: a\n    input: b\n    config:\n${config}\n  - type: sink\n    name: z\n    input: a\n`.replaceAll("\n", eol);
const settings = (text: string) => read(text)!.stages[0].config!;
const seq = (text: string, key: string) => at(settings(text), key) as Sequence;

test("a list keeps the comments, quotes and references of its other values", () => {
  const text = step('      group_by:\n        - "region" # billing region\n        # then day\n        - day # local\n        - *more\n      cxl: x');
  const added = addValue(text, seq(text, "group_by"), "shop")!;
  expect(added).toBe(text.replace("*more\n", "*more\n        - shop\n"));
  expect(dropValue(added, seq(added, "group_by"), "shop")).toBe(text);
  expect(dropValue(text, seq(text, "group_by"), "day")).toBe(text.replace("        - day # local\n", ""));
  const short = step("      group_by: [\"region\", 'day'] # why");
  expect(addValue(short, seq(short, "group_by"), "shop")).toBe(short.replace("'day'", "'day', shop"));
  const last = step("      group_by:\n        - day # local\n      cxl: x");
  expect(addValue(last, seq(last, "group_by"), "shop")).toBe(last.replace("# local\n", "# local\n        - shop\n"));
});

test("an option added to settings in braces stays outside comments and commas", () => {
  for (const [before, after] of [
    ["{ type: csv, }", "{ type: csv, path: x.csv, }"],
    ["{ type: csv }", "{ type: csv, path: x.csv }"],
    ["{}", "{ path: x.csv }"],
    ["{\n      type: csv,\n      sort: x # why\n    }", "{\n      type: csv,\n      sort: x, path: x.csv # why\n    }"],
  ]) {
    const text = `a: ${before}\n`;
    const map = at(parse(text), "a") as Mapping;
    const next = setKey(text, map, "path", "x.csv")!;
    expect(next).toBe(`a: ${after}\n`);
    expect(string(parse(next), "a", "path")).toBe("x.csv");
  }
});

test("settings that are empty or shared are not written a second time", () => {
  for (const config of ["", " *shared", " # later"]) {
    const text = `nodes:\n  - type: sink\n    name: a\n    input: b\n    config:${config}\n`;
    expect(option(text, read(text)!.stages[0], "path", "x"), config).toBeUndefined();
  }
});

test("a comment inside a block of text stays inside it", () => {
  const text = step("      group_by: [day]\n      cxl: |\n        emit n = count(*)\n        # last word");
  const next = option(text, read(text)!.stages[0], "strategy", "hash")!;
  expect(next).toBe(text.replace("# last word\n", "# last word\n      strategy: hash\n"));
});

test("quoted text over several lines is left alone", () => {
  expect(string(parse("a: 'one\n  two'\n"), "a")).toBeUndefined();
});

test("renaming a field keeps the comments and layout of its value", () => {
  const cxl = "emit size = if n > 3\n    # big ones\n    then 'big'\n  else 'small'\n# after\nemit b = 1";
  const [first] = statements(cxl);
  expect(first.body).toBe("if n > 3\n    # big ones\n    then 'big'\n  else 'small'");
  expect(rename(cxl, first, "scale")).toBe(cxl.replace("size", "scale"));
  expect(setStatement(cxl, first, `emit size = ${first.body}`)).toBe(cxl);
  // Spaces at the end of its line stay.
  expect(setStatement("emit a = 1 \t\nemit b = 2", statements("emit a = 1 \t\nemit b = 2")[0], "emit a = 3")).toBe("emit a = 3 \t\nemit b = 2");
});

test("text in a condition means the same after an edit", () => {
  for (const source of [String.raw`a == "x\ny" and b == 1`, String.raw`a == "C:\\data\\new"`, String.raw`a == "say \"hi\"\t"`]) {
    const rule = condition(source)!;
    expect(expression(rule)).toBe(source);
  }
  // The engine keeps the backslash of an escape it does not know.
  expect(condition(String.raw`a == "C:\data"`)!.tests[0].value).toBe(String.raw`C:\data`);
  expect(expression(condition(String.raw`a == "C:\data"`)!)).toBe(String.raw`a == "C:\\data"`);
});

test("a date is compared as a date", () => {
  const rule = condition("day >= #2024-02-01#")!;
  expect(rule.tests[0].value).toBe("2024-02-01");
  expect(expression(rule)).toBe("day >= #2024-02-01#");
  const write = (value: string, type: string) => expression({ join: "and", tests: [typed({ field: "day", op: ">=", value, text: true }, type)] });
  expect(write("2024-03-09", "date")).toBe("day >= #2024-03-09#");
  expect(write("2024-03-09", "string")).toBe('day >= "2024-03-09"');
});

test("a key added after a folded block does not join its text", () => {
  for (const mark of [">-", ">", "|2"]) {
    const text = `a:\n  b: ${mark}\n    one\n    # two\nc: 1\n`;
    const next = setKey(text, at(parse(text), "a") as Mapping, "d", "2")!;
    expect(next).toBe(`a:\n  b: ${mark}\n    one\n    # two\n  d: 2\nc: 1\n`);
  }
});

test("a value taken out of a list in brackets leaves the comments of others", () => {
  const drop = (text: string, value: string) => dropValue(text, parse(text) as Sequence, value);
  expect(drop("[a,\n # about b\n b]", "a")).toBe("[\n # about b\n b]");
  expect(drop("[a, # about a\n b]", "a")).toBe("[\n b]");
  expect(drop("[a, # about a\n b]", "b")).toBe("[a, # about a\n ]");
  expect(drop("[a,\n # about c\n c,\n]", "c")).toBe("[a,\n # about c\n \n]");
  expect(drop("[a, # one\n b # two, too\n ,]", "b")).toBe("[a, # one\n  # two, too\n ]");
  expect(drop("[a, # one\n b # two, too\n ]", "b")).toBe("[a, # one\n  # two, too\n ]");
  expect(drop("[a # one\n , b]", "a")).toBeUndefined();
  expect(drop("[a, b]", "a")).toBe("[b]");
});

test("blank lines that belong to a text stay in it", () => {
  for (const [mark, blanks] of [["|+", "\n\n"], [">+", "\n\n"], ["|2+", "  \n\n"], ["|+ # all of it", "\n"], ["|", ""], ["|-", ""]]) {
    const text = `a:\n  - b: 1\n    note: ${mark}\n      one\n${blanks}  - c: 2\n\n  - d: 3\n`;
    const list = at(parse(text), "a") as Sequence;
    expect(insertItem(text, list, 0, "- e: 4"), mark).toBe(text.replace("  - c: 2", "  - e: 4\n  - c: 2"));
    expect(setKey(text, list.items[0].value as Mapping, "f", "5"), mark).toBe(text.replace("  - c: 2", "    f: 5\n  - c: 2"));
    // Without the item, the blank line after it must not join the text.
    if (blanks) expect(removeItem(text, list, 1), mark).toBe(text.replace("  - c: 2\n\n", ""));
    expect(removeItem(text, list, 0), mark).toBe("a:\n  - c: 2\n\n  - d: 3\n");
  }
  // Nor may the blank line that sets a new step or section apart.
  const last = "nodes:\n  - type: source\n    name: a\n    config: { name: a }\n\n  - type: sink\n    name: b\n    input: a\n    config: { name: b }\n    description: |+\n      one\n\n";
  const step = { kind: "sink", name: "c", body: "name: c" };
  const all = read(last)!;
  expect(insert(last, all, all.stages[1], undefined, step)!.startsWith(`${last}  - type: sink`)).toBe(true);
  expect(onError(last, parse(last) as Mapping, "strategy", "continue")).toBe(`${last}error_handling:\n  strategy: continue\n`);
  // Without a line break at the end of the file, a text has none either.
  for (const [mark, now] of [["|", "|-"], ["|+", "|-"], [">", ">-"], ["|2", "|2-"], ["|- # why", "|- # why"], ["| # why", "|- # why"]])
    expect(setKey(`a: ${mark}\n  one`, parse(`a: ${mark}\n  one`) as Mapping, "b", "2"), mark).toBe(`a: ${now}\n  one\nb: 2`);
  for (const text of ["a:\n  ? b\n  : 1\n", "? a\n: 1\n"]) {
    const node = parse(text) as Mapping;
    expect(setKey(text, (at(node, "a") as Mapping).kind === "map" ? (at(node, "a") as Mapping) : node, "c", "2"), text).toBeUndefined();
  }
  const end = "a:\r\n  b: |+\r\n    one\r\n\r\n";
  expect(setKey(end, at(parse(end), "a") as Mapping, "c", "2")).toBe(`${end}  c: 2\r\n`);
});

test("a block of text in a CRLF file has no extra first line", () => {
  const text = "a: |\r\n  one\r\n  two\r\nb: 1\r\n";
  const block = at(parse(text), "a") as Scalar;
  expect(block.value).toBe("one\ntwo");
  expect(setLiteral(text, block, "three\ntwo")).toBe("a: |\r\n  three\r\n  two\r\nb: 1\r\n");
  expect(setLiteral(text, block, "one\ntwo\nthree")).toBe("a: |\r\n  one\r\n  two\r\n  three\r\nb: 1\r\n");
  expect(setLiteral(text, block, "one")).toBe("a: |\r\n  one\r\nb: 1\r\n");
  const open = "a: |\r\n  one\r\n  two";
  const last = at(parse(open), "a") as Scalar;
  expect(setLiteral(open, last, "one\ntwo\nthree")).toBe("a: |\r\n  one\r\n  two\r\n  three");
  expect(setLiteral(open, last, "one")).toBe("a: |\r\n  one");
  // Only spaces make a line blank.
  for (const line of ["\u2028", "\t"]) expect(setLiteral(text, block, `one\n${line}\ntwo`)).toBe(`a: |\r\n  one\r\n  ${line}\r\n  two\r\nb: 1\r\n`);
});

test("a long blank line never comes to stand above the first line of a text", () => {
  const block = (text: string) => at(parse(text), "a") as Scalar;
  const text = "a: |\n  one\n      \n  two\nb: 1\n";
  expect(setLiteral(text, block(text), "    \ntwo")).toBe("a: |\n  \n  two\nb: 1\n");
  expect(setLiteral(text, block(text), "    \n\ntwo\nthree")).toBe("a: |\n\n\n  two\n  three\nb: 1\n");
  // Below the first line it is a part of the text.
  expect(setLiteral(text, block(text), "one\n    \nthree")).toBe("a: |\n  one\n      \n  three\nb: 1\n");
  // An edit that ends up with one is refused, as the engine would.
  for (const mark of ["|", ">-"]) expect(parse(`a: ${mark}\n   \n  two\n`), mark).toBeUndefined();
  expect(parse("a: |2\n   \n  two\n")).toBeDefined();
  expect(parse("a: |\r\n  \r\n  two\r\n")).toBeDefined();
});

test("a text that is emptied does not take in the comment below it", () => {
  for (const [text, now] of [
    ["a: |- # why\n  one\n # two\nb: 1\n", 'a: "" # why\n # two\nb: 1\n'],
    ["a: |\r\n  one\r\n\r\n # two\r\n", 'a: ""\r\n\r\n # two\r\n'],
  ]) {
    const next = setLiteral(text, at(parse(text), "a") as Scalar, "");
    expect(next).toBe(now);
    expect(string(parse(next), "a")).toBe("");
  }
});

test("text that starts with a space keeps it", () => {
  for (const [text, now] of [
    ["a: |\n  one\nb: 1\n", "a: |2\n   lead\n  two\nb: 1\n"],
    ["l:\n  - a: |- # why\n      one\n", "l:\n  - a: |2- # why\n       lead\n      two\n"],
    ["a: |\r\n    one\r\n", "a: |4\r\n     lead\r\n    two\r\n"],
  ]) {
    const block = (from: string) => {
      const a = at(parse(from), "a") ?? at(parse(from), "l", 0, "a");
      return a as Scalar;
    };
    const next = setLiteral(text, block(text), " lead\ntwo");
    expect(next).toBe(now);
    // The form can still read it, and change it again.
    expect(block(next).value).toBe(" lead\ntwo");
    expect(block(setLiteral(next, block(next), "  more\ntwo")).value).toBe("  more\ntwo");
    expect(block(setLiteral(next, block(next), "one")).value).toBe("one");
  }
  // YAML has no way to state an indentation of more than nine.
  const deep = `a: |\n${" ".repeat(12)}one\n`;
  expect(setLiteral(deep, at(parse(deep), "a") as Scalar, " lead")).toBe(`a: " lead\\n"\n`);
  const item = "l:\n- |1\n   x\n";
  expect(at(parse(item), "l", 0)).toMatchObject({ value: "  x" });
});

test("a new step reads from a step whose name needs quotes", () => {
  const text = 'nodes:\n  - type: source\n    name: "12"\n    config: { name: in, type: csv, path: ./in.csv }\n  - type: sink\n    name: out\n    input: "12"\n    config: { name: out, type: csv, path: ./out.csv }\n';
  const all = read(text)!;
  const next = insert(text, all, all.stages[0], undefined, { name: "step", kind: "transform", body: "cxl: |\n  emit a = a" })!;
  expect(next).toContain('    name: step\n    input: "12"\n');
  expect(next).toContain('    name: out\n    input: "step"\n');
  // And can have such a name itself.
  const named = insert(text, all, all.stages[0], undefined, { name: "null", kind: "transform", body: "cxl: |\n  emit a = a" })!;
  expect(read(named)!.stages.map((s) => s.name)).toEqual(["12", "null", "out"]);
});

test("text that looks like a number is quoted", () => {
  for (const value of [".5", ".inf", ".NaN", "inf", "Infinity", "nan", "-inf"]) expect(scalar(value, true)).toBe(`"${value}"`);
  expect(scalar(".5")).toBe(".5");
  expect(scalar("./file.csv", true)).toBe("./file.csv");
});

test("a step is not removed while something unnamed may read it", () => {
  const step = (name: string, input: string) => `  - type: transform\n    name: ${name}\n    input: ${input}\n    config:\n      cxl: emit x = 1\n`;
  const text = `nodes:\n  - type: source\n    name: a\n    config: { name: a }\n${step("b", "&from a")}${step("c", "*from")}`;
  const pipeline = read(text)!;
  for (const s of pipeline.stages) expect(removable(pipeline, s)).toBe(false);
  const shared = `nodes:\n  - type: source\n    name: a\n    config: { name: a, schema: &all [x] }\n  - type: source\n    name: b\n    config: { name: b, schema: *all }\n`;
  const two = read(shared)!;
  expect(remove(shared, two, two.stages[0])).toBeUndefined();
  expect(remove(shared, two, two.stages[1])).not.toContain("name: b");
});

test("a step that is read for a header, or named elsewhere, is not removed", () => {
  const start = "nodes:\n  - type: source\n    name: a\n    config: { name: a }\n  - type: source\n    name: spare\n    config: { name: spare }\n";
  const step = (name: string) => `  - type: transform\n    name: ${name}\n    input: a\n    config: { cxl: filter x }\n`;
  const text = `${start}${step("body")}${step("head")}  - type: envelope\n    name: framed\n    body: body\n    header: head # the date\n    config: { strategy: preserve }\n  - type: sink\n    name: out\n    input: framed\n    config: { name: out }\n`;
  const by = (t: string, name: string) => read(t)!.stages.find((s) => s.name === name)!;
  const inputs = (t: string, name: string) => by(t, name).inputs.map((i) => i.stage);
  expect(inputs(text, "framed")).toEqual(["body", "head"]);
  // Its reader takes what it read instead.
  expect(inputs(remove(text, read(text)!, by(text, "head"))!, "framed")).toEqual(["body", "a"]);
  const more = insert(text, read(text)!, by(text, "head"), undefined, { name: "late", kind: "transform", body: "cxl: filter y" })!;
  expect(inputs(more, "framed")).toEqual(["body", "late"]);
  expect(more).toContain("header: late # the date");
  expect(inputs(remove(text, read(text)!, by(text, "framed"))!, "out")).toEqual(["body"]);

  expect(removable(read(text)!, by(text, "spare"))).toBe(true);
  for (const use of ["error_handling: { dlq: { per_source: { spare: { max_rate: 0.1 } } } }\n", `${step("w").replace("cxl: filter x", "analytic_window: { source: spare }, cxl: filter x")}`])
    expect(removable(read(text + use)!, by(text + use, "spare")), use).toBe(false);
});

test("a value that the rest of the file repeats is not removed", () => {
  const list = (text: string) => at(parse(text), "schema") as Sequence;
  const twice = "schema:\n  - { name: id, type: &k string }\n  - { name: g, type: &k int }\n  - { name: v, type: *k }\n";
  expect(removeItem(twice, list(twice), 1)).toBeUndefined();
  expect(removeItem(twice, list(twice), 2)).toBe(twice.replace("  - { name: v, type: *k }\n", ""));
  const once = "schema: [&day.x day, shop]\nother: *day.x\n";
  expect(removeItem(once, list(once), 0)).toBeUndefined();
  expect(removeItem(once, list(once), 1)).toBe("schema: [&day.x day]\nother: *day.x\n");
});

test("what happens to failed records is set without touching other lines", () => {
  const start = "pipeline: { name: t }\nnodes: []\n";
  const set = (text: string, key: "strategy" | "path", value: string) => onError(text, parse(text) as Mapping, key, value)!;
  const carry = set(start, "strategy", "continue");
  expect(carry).toBe(`${start}\nerror_handling:\n  strategy: continue\n`);
  const listed = set(carry, "path", "./e.csv");
  expect(listed).toBe(`${start}\nerror_handling:\n  strategy: continue\n  dlq:\n    path: ./e.csv\n`);
  expect(set(start, "path", "./e.csv")).toBe(listed);
  expect(set(listed, "path", "./other.csv")).toBe(listed.replace("./e.csv", "./other.csv"));
  expect(set(listed, "strategy", "fail_fast")).toBe(listed.replace("continue", "fail_fast"));
  const flow = "error_handling: { strategy: continue }\n";
  expect(set(flow, "path", "./e.csv")).toBe("error_handling: { strategy: continue, dlq: { path: ./e.csv } }\n");
});

test("a renamed field keeps the word in front of it", () => {
  for (const name of ["e", "m", "it"]) {
    const cxl = `filter a > 1\nemit ${name} = ${name}.to_int() * 2\nemit b = 1`;
    const s = statements(cxl).find((s) => s.name === name)!;
    expect(rename(cxl, s, "extra")).toBe(`filter a > 1\nemit extra = ${name}.to_int() * 2\nemit b = 1`);
  }
  expect(rename("emit e = 1", statements("emit e = 1")[0], "x")).toBe("emit x = 1");
});

test("statements that share a line are left to the YAML view", () => {
  for (const cxl of ["emit a = 1 filter b > 2", "emit a = 1\n  filter b > 2", "emit each t in tags { emit t = t }", "let c = \"#\" emit a = c", "filter(b > 2) emit a = 1", "filter d > #2026-01-02# emit a = 1", "emit each t in tags {\nemit t = t\nemit n = 1\n}\nfilter b > 2"]) {
    expect(crowded(cxl), cxl).toBe(true);
    expect(statements(cxl), cxl).toEqual([]);
  }
  for (const cxl of ['emit a = "x filter y"', "emit a = 1 # then filter b", "emit a = b.use + $x.emit", "emit used = reuse", "emit a = 1 #2 filter b", "filter d > #2026-01-02# # emit a", "filter(b > 2)\nemit a =\n  b", "emit a = (\nb)\nemit c = \"{\"\nemit d = 1"]) {
    expect(crowded(cxl), cxl).toBe(false);
    expect(statements(cxl).length, cxl).toBeGreaterThan(0);
  }
});

test("a step is never added inside a text that ends the one before", () => {
  const texts = ['"one\n      # 12 is open"', "'one\n\n      # two'", '&d "one\n      # two"', "!!str 'one\n      # two'", "one\n      two", ">\n      one\n      # two", "|\n      one\n      # two", "[a, # b\n      # c\n      ]"];
  for (const value of texts) {
    const start = `nodes:\n  - type: source\n    name: a\n    config: { name: a }\n    description: ${value}\n  # about b\n  - type: sink\n    name: b\n    input: a\n    config: { name: b }\n`;
    const pipeline = read(start)!;
    const next = insert(start, pipeline, pipeline.stages[0], undefined, { kind: "sink", name: "c", body: "name: c" });
    expect(next, value).toContain(`description: ${value}\n`);
    expect(read(next!)!.stages.map((s) => s.name), value).toEqual(["a", "c", "b"]);
  }
});

/** The engine gives a step that reads a split by its bare name the branch that
 * has the step's name. */
test("steps are joined to the output that a bare name stands for", () => {
  const start = "nodes:\n  - type: source\n    name: a\n    config: { name: a }\n";
  const cull = "  - type: cull\n    name: r\n    input: a\n    config: { removed_to: gone }\n";
  const sink = (name: string, input: string) => `  - type: sink\n    name: ${name}\n    input: ${input}\n    config: { name: ${name} }\n`;
  const reads = (text: string | undefined) => Object.fromEntries(read(text!)!.stages.map((s) => [s.name, s.inputs.map((i) => [i.stage, i.port].filter(Boolean).join(".")).join()]));
  const by = (text: string, name: string) => read(text)!.stages.find((s) => s.name === name)!;
  const step = (name: string) => ({ name, kind: "transform", body: "cxl: filter x" });

  const bare = orders.replace("route_priority.priority_report", "route_priority");
  expect(bare).not.toBe(orders);
  expect(reads(bare)).toEqual(reads(orders));
  const after = insert(bare, read(bare)!, by(bare, "route_priority"), "priority_report", step("fewer"));
  expect(reads(after)).toMatchObject({ fewer: "route_priority.priority_report", priority_report: "fewer" });
  const before = insertBefore(bare, read(bare)!, by(bare, "priority_report"), step("fewer"));
  expect(reads(before)).toEqual(reads(after));

  const text = start + cull + sink("gone", "r") + sink("kept", "r");
  expect(reads(text)).toMatchObject({ gone: "r.gone", kept: "r" });
  const main = insert(text, read(text)!, by(text, "r"), undefined, step("fewer"));
  expect(reads(main)).toMatchObject({ gone: "r.gone", fewer: "r", kept: "fewer" });

  // Here a bare name would come to mean the other output.
  const step2 = "  - type: transform\n    name: t\n    input: r\n    config: { cxl: filter x }\n";
  const between = start + cull + sink("lost", "r.gone") + step2 + sink("gone", "t");
  expect(remove(between, read(between)!, by(between, "t"))).toBeUndefined();
  const free = start + cull + sink("lost", "r.gone") + sink("kept", "r");
  expect(insert(free, read(free)!, by(free, "r"), undefined, step("gone"))).toBeUndefined();
  expect(insert(free, read(free)!, by(free, "r"), undefined, step("fewer"))).toBeTruthy();
});

test("an output that writes its records in another way is found", () => {
  const file = (output: string, rest = "") => `nodes:\n  - type: source\n    name: rows\n    config: { name: rows, type: csv, path: ./in.csv }\n  - type: sink\n    name: out\n    input: rows\n    config: ${output}\n${rest}`;
  const plain = file("{ name: out, type: csv, path: ./out.csv }");
  expect(rewritten(plain, plain)).toEqual([]);
  expect(rewritten(plain, file("\n      name: out # the result\n      type: \"csv\"\n      path: './out.csv'"))).toEqual([]);
  expect(rewritten(plain, plain.replace("./in.csv", "./other.csv"))).toEqual([]);
  for (const other of ["{ name: out, type: json, path: ./out.csv }", "{ name: out, type: csv, path: ./out.csv, exclude: [a] }", "{ name: out, type: csv, path: ./out.csv, options: { delimiter: ; } }"])
    expect(rewritten(plain, file(other)), other).toEqual(["out"]);
  const alias = file("{ name: out, type: csv, path: ./out.csv, exclude: *left }", "x: &left [a]\n");
  if (read(alias)) expect(rewritten(alias, alias.replace("[a]", "[b]"))).toEqual(["out"]);
  expect(rewritten(plain, plain.replace("name: out\n", "name: new\n"))).toEqual([]);
});

// The fields the engine writes for each of these, checked with the engine.
test("an output that leaves fields out goes by the last step before it", () => {
  const source = "  - { type: source, name: rows, config: { name: rows, type: csv, path: ./in.csv, schema: [{ name: id, type: string }, { name: secret, type: string }] } }\n";
  const step = (name: string, input: string, ...cxl: string[]) => `  - type: transform\n    name: ${name}\n    input: ${input}\n    config:\n      cxl: |\n${cxl.map((l) => `        ${l}\n`).join("")}`;
  const file = (input: string, steps: string, more = "include_unmapped: false") =>
    `nodes:\n${source}${steps}  - { type: sink, name: out, input: ${input}, config: { name: out, type: csv, path: ./out.csv, ${more} } }\n`;
  const found = (input: string, steps: string) => {
    const pipeline = read(file(input, steps))!;
    const { step, fields } = sets(pipeline, pipeline.stages.at(-1)!);
    return [step?.name, fields];
  };
  const one = step("one", "rows", "emit a = id", "let b = id", "emit $record.c = id", "emit id = id");
  const two = one + step("two", "one", "emit z = a");
  const sift = (input: string) => step("sift", input, 'filter id != "0"');
  const split = "  - { type: route, name: split, input: one, config: { conditions: { some: 'id == \"1\"' }, default: rest } }\n";
  expect(found("one", one)).toEqual(["one", ["a", "id"]]);
  expect(found("two", two)).toEqual(["two", ["z"]]);
  expect(found("split.rest", one + split)).toEqual(["one", ["a", "id"]]);
  expect(found("sift", one + sift("one"))).toEqual(["sift", []]);
  expect(found("rows", "")).toEqual(["rows", []]);
  expect(found("odd", step("odd", "rows", "emit a = 1 emit b = 2"))).toEqual(["odd", undefined]);

  // More is written once the last step sets nothing, or less once it sets some.
  const [before, after] = [file("one", one), file("sift", one + sift("one"))];
  expect(rewritten(before, after)).toEqual(["out"]);
  expect(rewritten(after, before)).toEqual(["out"]);
  expect(rewritten(before, file("two", two))).toEqual(["out"]);
  expect(rewritten(before, before.replace("emit a = id", "emit a = secret"))).toEqual([]);
  // Every field is written, or only those the output lists, whatever comes before.
  for (const more of ["include_unmapped: true", "include_unmapped: false, mapping: [{ a: a }]"])
    expect(rewritten(file("one", one, more), file("sift", one + sift("one"), more)).length, more).toBe(0);
});

// Two spaces at the end of a line, and a longer line of nothing but spaces,
// are part of a text.
for (const eol of ["\n", "\r\n"])
  for (const end of ["emit b = 2  ", "emit b = 2\n          ", "emit b = 2\n\n          "])
    test(`an addition after a text leaves the end of it alone (${JSON.stringify([end, eol])})`, () => {
      const lines = (...all: string[]) => all.join("\n").replaceAll("\n", eol);
      const before = `nodes:
  - type: source
    name: a
    config: { name: a, type: csv, path: ./a.csv }
  - type: transform
    name: t
    input: a
    config:
      cxl: |
        emit a = 1
        ${end}`;
      const after = `  - type: sink
    name: out
    input: t
    config: { name: out, type: csv, path: ./o.csv }`;
      const text = lines(before, after);
      const pipeline = read(text)!;
      const stage = pipeline.stages[1];
      expect(option(text, stage, "zz", "1")).toBe(lines(before, "      zz: 1", after));
      expect(note(text, stage, "why")).toBe(lines(before, "    description: why", after));
      const added = insert(text, pipeline, stage, undefined, { name: "more", kind: "transform", body: "cxl: |\n  emit n = 1" })!;
      expect(added.startsWith(lines(before, ""))).toBe(true);
      const cxl = (all: string) => (at(read(all)!.stages[1].config!, "cxl") as Scalar).value;
      expect(cxl(added)).toBe(cxl(text));
      expect(remove(text, pipeline, stage)).toBe(
        text.replace(text.slice(stage.from - 2, text.indexOf("  - type: sink")), "").replace("input: t", "input: a"),
      );
    });

test("a comment never becomes a part of a text when steps come and go", () => {
  const texts = (t: string) => Object.fromEntries(read(t)!.stages.map((s) => [s.name, string(s.config, "cxl")]));
  const step = { name: "extra_step", kind: "transform", body: "cxl: |\n  filter true" };
  let removed = 0;
  let refused = 0;
  for (const [file, original] of examples) {
    const count = read(original)!.stages.length;
    for (let i = 0; i < count; i++)
      for (const depth of [0, 2, 4, 6, 8, 12])
        for (const gap of ["", "\n"]) {
          const where = `${file}, step ${i}, ${depth} spaces`;
          // The comment goes at the end of a step, on a line of its own.
          const at = original.indexOf("\n", contentEnd(original, read(original)!.stages[i].node));
          const line = at < 0 ? original.length : at;
          const text = `${original.slice(0, line)}\n${gap}${" ".repeat(depth)}#2 more, later${original.slice(line)}`;
          const pipeline = read(text);
          // In a text at the end of the step, it is a line of that text.
          if (!pipeline || pipeline.stages.length !== count) continue;
          const before = texts(text);
          const stage = pipeline.stages[i];
          const more = insert(text, pipeline, stage, stage.ports[0], step);
          if (more) expect(texts(more), where).toEqual({ ...before, extra_step: "filter true" });
          for (const s of pipeline.stages.slice(i, i + 2)) {
            const less = remove(text, pipeline, s);
            if (!less) {
              refused++;
              continue;
            }
            const { [s.name]: _, ...others } = before;
            expect(texts(less), where).toEqual(others);
            removed++;
          }
        }
  }
  expect(removed).toBeGreaterThan(100);
  expect(refused).toBeGreaterThan(0);
});

test("a comment stays with the step it is in", () => {
  const text = "nodes:\n  - a: |\n      one\n    # deep\n\n      #2 more\n  # next\n  - b: 2\n      # own\n  - c: 3\n";
  const list = at(parse(text), "nodes") as Sequence;
  expect(insertItem(text, list, 0, "- x: |\n    two")).toBe(text.replace("#2 more\n", "#2 more\n  - x: |\n      two\n"));
  expect(insertItem(text, list, 1, "- x: |\n    two")).toBe(text.replace("# own\n", "# own\n  - x: |\n      two\n"));
  // A comment in between already ends the text.
  expect(removeItem(text, list, 1)).toBe(text.replace("  - b: 2\n", ""));
  const bare = "nodes:\n  - a: |\n      one\n  - b: 2\n\n      # own\n  - c: 3\n";
  expect(removeItem(bare, at(parse(bare), "nodes") as Sequence, 1)).toBeUndefined();
  const less = bare.replace("      # own", "    # own");
  expect(removeItem(less, at(parse(less), "nodes") as Sequence, 1)).toBe(less.replace("  - b: 2\n", ""));
});

test("a line of spaces does not join the text before a removed step", () => {
  for (const mark of ["|", "|-", "|+", ">", ">-", ">+", "|2"])
    for (const eol of ["\n", "\r\n"])
      for (const spaces of ["", "    ", "      ", "       ", "            "])
        for (const rest of ["", "\n", "\n\n", "\n  - d: 3\n", "\n# about d\n  - d: 3\n", "\nother: 1\n"])
          for (const own of ["  - c: 2\n", "  - c: |\n      two\n"]) {
            const before = `a:\n  - b: ${mark}\n      one\n`.replaceAll("\n", eol);
            const text = before + `${own}${spaces}${rest}`.replaceAll("\n", eol);
            const less = removeItem(text, at(parse(text), "a") as Sequence, 1)!;
            const where = JSON.stringify(text);
            expect(less.startsWith(before), where).toBe(true);
            // Of what followed, only lines that would be read as text may go.
            expect(less.slice(before.length).trim(), where).toBe(rest.replaceAll("\n", eol).trim());
            expect(less, where).not.toMatch(/^ {7,}\r?$/m);
          }
});

test("a decimal field is compared with an exact value", () => {
  const write = (source: string, type?: string, part = {}) =>
    expression({ tests: [typed({ ...condition(source)!.tests[0], ...part }, type)], join: "and" });
  expect(write("d >= 2", "decimal", { value: "2.5" })).toBe('d >= "2.5".to_decimal()');
  expect(write("d >= 2", "decimal?", { value: "-0.5" })).toBe('(d >= "-0.5".to_decimal() ?? false)');
  expect(write('d >= "2.5".to_decimal()', "decimal", { value: "3" })).toBe("d >= 3");
  expect(write('d >= "2.5".to_decimal()', "float")).toBe("d >= 2.5");
  // Without a type, it keeps being what it was.
  expect(write('d >= "2.5".to_decimal()', undefined, { op: "<" })).toBe('d < "2.5".to_decimal()');
  expect(write("d >= 2.5", undefined, { op: "<" })).toBe("d < 2.5");
  const both = 'd >= "2.5".to_decimal() and c == "x"';
  expect(condition(both)!.tests[0]).toEqual({ field: "d", op: ">=", value: "2.5", text: false, decimal: true });
  expect(expression(condition(both)!)).toBe(both);
  expect(condition('d >= "x".to_decimal()')).toBeUndefined();
});

test("a part of the records is never shown as all or none of them", () => {
  const told = [[0, 300], [1, 3000], [1, 300], [30, 300], [149, 300], [298, 300], [299, 300], [996, 1000], [2999, 3000], [300, 300]].map(([n, of]) => share(n, of));
  expect(told).toEqual(["0%", "less than 0.1%", "0.3%", "10%", "50%", "99%", "99.7%", "99.6%", "more than 99.9%", "100%"]);
});

test("a CSV file is read cell by cell as the engine does", () => {
  const all = (text: string, by = ",") => [...records(text, by)];
  expect(all('\uFEFFa,b\r\n1,"x, ""y""\nz"\r\n\r\n2,\n')).toEqual([["a", "b"], ["1", 'x, "y"\nz'], ["2", ""]]);
  expect(all("a;b\n;", ";")).toEqual([["a", "b"], ["", ""]]);
  expect(all('"a"')).toEqual([["a"]]);
  expect(all("")).toEqual([]);
  // Empty quotes are a record. An empty line is none.
  expect(all('n\n1\n""\n\n2\n')).toEqual([["n"], ["1"], [""], ["2"]]);
});

test("the separator is the one that the records use", () => {
  const names = (text: string) => {
    const { options, columns } = readCsv("t.csv", text);
    return [new Map(options).get("delimiter") ?? ",", ...columns.map((c) => c.source_name ?? c.name)];
  };
  expect(names("name (a;b;c),v\nx,1\ny,2\n")).toEqual([",", "name (a;b;c)", "v"]);
  expect(names("a|b|c,v\nx,1\n")).toEqual([",", "a|b|c", "v"]);
  expect(names("name, first, last;v\nx;1\n")).toEqual([";", "name, first, last", "v"]);
  expect(names("size (s|m)\n1\n2\n")).toEqual([",", "size (s|m)"]);
  expect(names("size, in cm\n1\n2\n")).toEqual([";", "size, in cm"]);
  expect(names("a;b\n")).toEqual([";", "a", "b"]);
  // A few short records do not make it a file of one column.
  expect(names("a,b\n1,2\n3,4\n5\n")).toEqual([",", "a", "b"]);
  // Records that all have another number of cells do, and that is a mistake.
  expect(() => names("id,n\n1,2,\n3,4,\n")).toThrow("The first row of t.csv names 2 columns, but most rows below it have 3 cells. Name every column");
  expect(() => names("a;b;c\n1;2\n3;4\n")).toThrow("names 3 columns, but most rows below it have 2 cells. Remove the names");
});

test("columns are typed only by what every record holds", () => {
  const type = (...cells: string[]) => {
    const [c] = readCsv("t.csv", `v,w\n${cells.map((x) => `${x},.`).join("\n")}\n`).columns;
    return `${c.type}${c.empty ? " or empty" : ""}`;
  };
  expect(type("1", "-20")).toBe("int");
  expect(type("1", "")).toBe("int or empty");
  expect(type("1", "2.50")).toBe("float");
  expect(type("0.12345678901234")).toBe("float");
  expect(type("123456789.123456789")).toBe("string");
  expect(type("007", "12")).toBe("string");
  expect(type("1234567890123456")).toBe("string");
  expect(type("1", "n/a")).toBe("string");
  expect(type("true", "FALSE")).toBe("bool");
  expect(type("2026-02-28")).toBe("date");
  expect(type("2026-02-30")).toBe("string");
  // Another browser gives no date at all for that day.
  const real = Date.prototype.toISOString;
  Date.prototype.toISOString = function () {
    throw new RangeError("Invalid Date");
  };
  const usual = globalThis.Date;
  try {
    globalThis.Date = class extends usual {
      constructor() {
        super(NaN);
      }
    } as DateConstructor;
    expect(type("2026-02-30")).toBe("string");
  } finally {
    globalThis.Date = usual;
    Date.prototype.toISOString = real;
  }
  expect(readCsv("t.csv", 'n\n1\n""\n2\n').columns).toEqual([{ name: "n", source_name: undefined, type: "int", empty: true }]);
  expect(type("", "")).toBe("string");
  expect(type()).toBe("string");
});

test("columns get names that expressions can use, and keep their own in the file", () => {
  expect(() => readCsv("t.csv", "id;${HOME}\n1;2\n")).toThrow("${HOME} has ${ in it");
  expect(() => readCsv("${HOME}.csv", "id\n1\n")).toThrow("${HOME}.csv has ${ in it");
  const names = readCsv("t.csv", "Größe (m);id;ID no.;id_no;2nd;€\n").columns.map((c) => [c.name, c.source_name]);
  expect(names).toEqual([["gro_e_m", "Größe (m)"], ["id", undefined], ["id_no_2", "ID no."], ["id_no", undefined], ["_2nd", "2nd"], ["column_6", "€"]]);
  expect(() => readCsv("t.csv", "a,,b\n")).toThrow("Column 2 of t.csv has no name.");
  expect(() => readCsv("t.csv", "a,b,a\n")).toThrow("t.csv has two columns named a.");
  expect(() => readCsv("t.csv", "\n")).toThrow("does not hold any rows");
});

test("a word of the expression language is no name for a column or a step", () => {
  const csv = readCsv("in.csv", "in,_,In,by,in_\n1,2,3,4,5\n");
  expect(csv.columns.map((c) => [c.name, c.source_name])).toEqual([
    ["in__2", "in"],
    ["column_2", "_"],
    ["In", undefined],
    ["by_", "by"],
    ["in_", undefined],
  ]);
  expect(stepName("in.csv")).toBe("in_");
  expect(stepName("Match.csv")).toBe("match_");
  expect(["in", "_", "null", "distinct", "a b"].filter(nameable)).toEqual([]);
  expect(["In", "_a", "total"].filter(nameable)).toEqual(["In", "_a", "total"]);
});

test("a line separator in a name does not end its line", () => {
  for (const odd of ["a\u2028b", "a\u2029b"]) {
    const written = source("a", `${odd}.csv`, readCsv("a.csv", `${odd},c\n1,2\n`));
    expect(written).not.toMatch(/[\u2028\u2029]/);
    expect(JSON.parse(scalar(odd))).toBe(odd);
  }
});

test("a pipeline started from a file reads back, and takes another input", () => {
  const csv = readCsv("null.csv", "id\tname\n1\tx\n");
  const text = starter("yes.csv", csv);
  const pipeline = read(text)!;
  expect(pipeline.stages.map((s) => [s.name, s.kind, s.inputs.map((i) => i.stage)])).toEqual([["yes", "source", []], ["result", "sink", ["yes"]]]);
  expect(string(at(pipeline.stages[0].config, "options"), "delimiter")).toBe("\t");
  expect(stepName("Order Lines (May).csv")).toBe("order_lines_may");
  for (const file of ["2024.csv", "2024-01.csv", "100%.csv"]) {
    const text = starter(file, csv);
    expect(text).toContain(`name: "_${/\d+(-\d+)?/.exec(file)![0].replace("-", "_")}"`);
    expect(read(text)!.stages.map((s) => s.inputs.length)).toEqual([0, 1]);
  }
  // Nothing that is read is written over.
  for (const file of ["errors.csv", "Errors.CSV", "result.csv", "RESULT.csv", "rejected.csv", "result_out.csv"])
    expect(replaced(read(starter(file, csv))!).filter((path) => sameFile(path, file)), file).toEqual([]);
  expect(replaced(pipeline)).toEqual(["./result.csv", "./errors.csv"]);
  expect(sameFile("./errors.csv", "Errors.csv")).toBe(true);
  for (const [, whole] of examples) {
    const before = read(whole)!;
    const next = insertSource(whole, before, "extra_file", source("extra_file", "extra.csv", csv));
    if (next === undefined) continue;
    const [gone, came] = changed(whole, next);
    expect(gone).toEqual([]);
    expect(came.join("\n")).toContain("extra_file");
    expect(read(next)!.stages.length).toBe(before.stages.length + 1);
  }
  expect(insertSource(text, pipeline, "result", source("result", "x.csv", csv))).toBeUndefined();
});

test("a condition on a field that can be empty still answers yes or no", () => {
  const by = (source: string, type?: string, part = {}) => expression({ tests: condition(source)!.tests.map((t) => typed({ ...t, ...part }, type)), join: "and" });
  expect(by("n > 1", "int?")).toBe("(n > 1 ?? false)");
  expect(by("n > 1", "int")).toBe("n > 1");
  expect(by('c.contains("?? false)")', "string?")).toBe('(c.contains("?? false)") ?? false)');
  // These say so by themselves.
  expect(by("n > 1", "int?", { op: "!=" })).toBe("n != 1");
  expect(by("(n > 1 ?? false)", "int?", { op: "is_null" })).toBe("n.is_null()");
  // It stays as written while the type is not known, and goes when it is.
  expect(by("(n > 1 ?? false)")).toBe("(n > 1 ?? false)");
  expect(by("(n > 1 ?? false)", "int")).toBe("n > 1");
  const both = '(n > 1 ?? false) or c == "x" or (d <= #2026-01-31# ?? false)';
  expect(expression(condition(both)!)).toBe(both);
  for (const other of ["(n > 1)", "(n > 1 ?? true)", "(n > 1 ?? false) c == 1", "(n > 1 ?? false) and", "(n > 1 ?? false"]) expect(condition(other), other).toBeUndefined();
});

test("a division that loses its decimals is pointed out", () => {
  const fields = [{ name: "n", type: "int" }, { name: "m", type: "int?" }, { name: "f", type: "float" }];
  expect(uncut("n / 10", fields)).toBe("n.to_float() / 10");
  expect(uncut("f + m/n", fields)).toBe("m.to_float() / n");
  expect(uncut("n * m / 100", fields)).toBe("m.to_float() / 100");
  expect(uncut("n / m / 2", fields)).toBe("n.to_float() / m");
  expect(uncut("n * 2 / 3", fields)).toBe("n.to_float() * 2 / 3");
  expect(uncut("10 * n * 2 / 3", fields)).toBe("10 * n.to_float() * 2 / 3");
  for (const kept of ["n / 10.0", "f / 10", "n / f", "n.to_float() / 10", "a.n / 10", 'concat("n / 10")', "n * 10", "n / m.to_float()", "f * n / 100", "1.5 * n / 100", "n.to_float() * m / 100", "f / n / 2", "5 / 2", "f * 2 / 3", "n * 2.5 / 3"])
    expect(uncut(kept, fields), kept).toBeUndefined();
});

test("why a run ended is said in plain words where the engine lists details", () => {
  const say = (type: string, value: string, bytes = value.length) =>
    reason(`format error: invalid record at row 24: [E126] source="readings" file="./r.csv" row=24 column=4 field="celsius" declared_type=${type} preview="${value}" original_bytes=${bytes}: value cannot be parsed as ${type}`);
  expect(say("Float", "n/a")).toBe('Record 24 of readings, from r.csv, has "n/a" in celsius, which is not a number.');
  expect(say("Nullable(Int)", "x")).toBe('Record 24 of readings, from r.csv, has "x" in celsius, which is not a whole number.');
  expect(say("Date", "")).toBe("Record 24 of readings, from r.csv, has nothing in celsius, which must be a date.");
  expect(say("Bool", "aaa…", 400)).toBe("Record 24 of readings, from r.csv, has a value in celsius, which is not true or false.");
  // Anything else stays as the engine says it.
  expect(say("Array", "x")).toContain("[E126]");
  expect(reason("no match\nmore")).toBe("no match");
});

test("the fields of a step move to a file and back without a change to them", () => {
  const text = `nodes:
  - type: source
    name: a
    config:
      schema: # what it holds
        - { name: id, type: int } # the key
        # Only some have one.
        - name: city
          type:
            nullable: string
      path: a.csv
`;
  const config = (t: string) => read(t)!.stages[0].config!;
  const own = takeOut(text, at(config(text), "schema") as Sequence)!;
  expect(own).toBe("- { name: id, type: int } # the key\n# Only some have one.\n- name: city\n  type:\n    nullable: string\n");
  expect(fieldsIn(own)).toEqual([
    { name: "id", type: "int" },
    { name: "city", type: "string" },
  ]);
  const named = nameFile(text, config(text), "s/a.schema.yaml")!;
  expect(named).toBe("nodes:\n  - type: source\n    name: a\n    config:\n      schema: s/a.schema.yaml # what it holds\n      path: a.csv\n");
  const back = putIn(named, config(named), own)!;
  expect(back).toBe(text);
  expect(putIn(named.replaceAll("\n", "\r\n"), config(named.replaceAll("\n", "\r\n")), own)).toBe(back.replaceAll("\n", "\r\n"));
  // A list on one line, and one that is not a list of fields.
  const flat = "nodes: [{ type: source, name: a, config: { schema: [{ name: id, type: int }], path: a.csv } }]\n";
  expect(nameFile(flat, config(flat), "a.schema.yaml")).toBe("nodes: [{ type: source, name: a, config: { schema: a.schema.yaml, path: a.csv } }]\n");
  expect(putIn(named, config(named), "records: {}\n")).toBeUndefined();
  // Another step would lose what it repeats from this list, or the list what
  // it repeats from elsewhere.
  const lent = `x: 1\n${text.replace("type: int }", "type: &kind int }")}y: *kind\n`;
  expect(nameFile(lent, config(lent), "a.schema.yaml")).toBeUndefined();
  const inner = text.replace("type: int }", "type: &kind string }").replace("nullable: string", "nullable: *kind");
  expect(nameFile(inner, config(inner), "s/a.schema.yaml")).toBe(named);
  expect(takeOut(inner, at(config(inner), "schema") as Sequence)).toContain("*kind");
  const lends = `x: &kind string\n${text.replace("nullable: string", "nullable: *kind")}`;
  expect(takeOut(lends, at(config(lends), "schema") as Sequence)).toBeUndefined();
  // A name that only starts the same is another one.
  const near = lends.replace("type: int }", "type: &kinds int }");
  expect(takeOut(near, at(config(near), "schema") as Sequence)).toBeUndefined();
});

test("comments beside the fields stay when these move", () => {
  const config = (t: string) => read(t)!.stages[0].config!;
  const step = (schema: string) => `nodes:\n  - type: source\n    name: a\n    config:\n      schema:${schema}\n      path: a.csv\n`;
  const list = "- { name: id, type: int }";
  for (const eol of ["\n", "\r\n"]) {
    const with_ = (t: string) => t.replaceAll("\n", eol);
    for (const [before, after] of [
      [" s.schema.yaml # shared", ` # shared\n        ${list}`],
      [" # one\n        # two\n        s.schema.yaml # three", ` # one\n        # two\n        # three\n        ${list}`],
    ]) {
      const text = with_(step(before));
      expect(putIn(text, config(text), `${list}\n`)).toBe(with_(step(after)));
    }
    const text = with_(step(` # mine\n        # The key.\n        ${list}`));
    expect(takeOut(text, at(config(text), "schema") as Sequence)!.replaceAll("\r", "")).toBe(`# The key.\n${list}\n`);
    expect(nameFile(text, config(text), "s.schema.yaml")).toBe(with_(step(" s.schema.yaml # mine")));
  }
  const flow = step(" # mine\n        # The key.\n        [{ name: id, type: int }] # last");
  expect(takeOut(flow, at(config(flow), "schema") as Sequence)).toBe("# The key.\n[{ name: id, type: int }] # last\n");
  expect(nameFile(flow, config(flow), "s.schema.yaml")).toBe(step(" s.schema.yaml # mine"));
});

test("fields are not listed where a name of theirs would take the place of another", () => {
  const config = (t: string) => read(t)!.stages[0].config!;
  const text = "x: &t ./real.csv\nnodes:\n  - type: source\n    name: a\n    config:\n      schema: s.schema.yaml\n      path: a.csv\ny: *t\n";
  const fields = "- { name: id, type: &t int }\n- { name: n, type: *t }\n";
  expect(putIn(text, config(text), fields)).toBeUndefined();
  expect(putIn(text, config(text), fields.replaceAll("t int", "tt int").replace("*t ", "*tt "))).toContain("type: &tt int");
  expect(putIn(text.replace("y: *t\n", ""), config(text), fields)).toContain("type: &t int");
});

test("whether a field can be empty is changed in place", () => {
  const item = (t: string) => (parse(t) as Sequence).items[0].value;
  const flow = "- { name: a, type: int } # key\n";
  const empty = "- { name: a, type: { nullable: int } } # key\n";
  expect(setEmpty(flow, item(flow), true)).toBe(empty);
  expect(setEmpty(empty, item(empty), false)).toBe(flow);
  const block = "- name: a\n  type:\n    nullable: int\n  long_unique: true\n";
  expect(parse(setEmpty(block, item(block), false)!)).toMatchObject({ items: [{ value: { pairs: [{ key: "name" }, { key: "type", value: { value: "int" } }, { key: "long_unique" }] } }] });
});

test("a shared file is found from the folder of the pipelines", () => {
  expect(located(undefined, "./s/a.schema.yaml")).toBe("s/a.schema.yaml");
  expect(located("jobs", "s/a.schema.yaml")).toBe("jobs/s/a.schema.yaml");
  for (const outside of ["../a.schema.yaml", "/a.schema.yaml", "c:\\a.schema.yaml", ""]) expect(located("jobs", outside)).toBeUndefined();
  expect(naming("jobs", "jobs/s/a.schema.yaml")).toBe("s/a.schema.yaml");
  expect(naming("jobs", "other/a.schema.yaml")).toBeUndefined();
});

test("a new name for a field in a shared list is told from other changes", () => {
  const fields = (...names: string[]) => names.map((n) => `- { name: ${n}, type: string }\n`).join("");
  expect(renames(fields("a", "b", "c"), fields("a", "x", "c"))).toEqual([{ from: "b", to: "x" }]);
  expect(renames(fields("a", "b"), fields("x", "y"))).toEqual([{ from: "a", to: "x" }, { from: "b", to: "y" }]);
  expect(renames(fields("a", "b"), fields("a", "x", "new"))).toEqual([{ from: "b", to: "x" }]);
  // Removed, added and moved fields have no other name.
  expect(renames(fields("a", "b", "c"), fields("a", "c"))).toEqual([]);
  expect(renames(fields("a", "b"), fields("a", "b", "c"))).toEqual([]);
  expect(renames(fields("a", "b", "c"), fields("b", "a", "c"))).toEqual([]);

  // Only the column in the files has another name.
  const list = "- { name: id, type: string }\n- { name: height, type: int } # in cm\n";
  expect(onlyColumn(list, { from: "level", to: "height" })).toBe("- { name: id, type: string }\n- { name: level, type: int, source_name: height } # in cm\n");
  expect(setColumn(list, "height", "level")).toBe("- { name: id, type: string }\n- { name: height, type: int, source_name: level } # in cm\n");
  expect(setColumn("- name: height\n  type: int\n", "height", "Level 1")).toBe('- name: height\n  type: int\n  source_name: Level 1\n');
});

test("a field gets its new name wherever a pipeline uses it, and nowhere else", () => {
  const text = `nodes:
  - type: source
    name: rows
    config: { name: rows, schema: f.schema.yaml, path: ./level.csv, correlation_key: [id, level], sort_order: [level, { field: "level", order: desc }] }
  - type: source
    name: other
    config: { name: other, schema: [{ name: level, type: int }] }
  - type: transform
    name: level
    input: rows
    config:
      cxl: |
        # level stays in a comment
        filter level > 3 and $vars.level != "the level" # level
        emit level = level.to_int() * level(2)
        emit twice = 'level x' ++ "\${level}"
  - type: route
    name: split
    input: level
    config: { conditions: { high: "level > 9 or twice == \\"x\\"" }, default: low }
  - type: reshape
    name: fix
    input: split.high
    config:
      partition_by: [level]
      rules: [{ name: level, when: level == 1, mutate: { set: { level: level + 1 } } }]
  - type: combine
    name: both
    input: { l: fix, r: other }
    config:
      where: l.level == r.level
      cxl: |
        emit level = l.level
        emit theirs = r.level
  - type: aggregate
    name: sums
    input: split.low
    config: { group_by: [level], cxl: "emit level = level\\nemit n = sum(twice)" }
  - type: sink
    name: out
    input: both
    config: { name: out, path: ./level.csv, sort_order: [level] }
  - type: sink
    name: kept
    input: sums
    config: { name: kept, path: ./k.csv, mapping: [level: level, level], exclude: [level] }
`;
  const rename = { from: "level", to: "height" };
  const { text: next } = follow(text, undefined, "f.schema.yaml", [rename]);
  const lines = diff(text, next!).flatMap((l) => (!l.gap && l.sign === "+" ? [l.text!.trim()] : []));
  expect(lines).toEqual([
    'config: { name: rows, schema: f.schema.yaml, path: ./level.csv, correlation_key: [id, height], sort_order: [height, { field: "height", order: desc }] }',
    'filter height > 3 and $vars.level != "the level" # level',
    "emit height = height.to_int() * level(2)",
    "config: { conditions: { high: 'height > 9 or twice == \"x\"' }, default: low }",
    "partition_by: [height]",
    "rules: [{ name: level, when: height == 1, mutate: { set: { height: height + 1 } } }]",
    "where: l.height == r.level",
    "emit level = l.height",
    'config: { group_by: [height], cxl: "emit height = height\\nemit n = sum(twice)" }',
    "config: { name: kept, path: ./k.csv, mapping: [level: height, height], exclude: [height] }",
  ]);
  expect(usedBy(text, undefined, "f.schema.yaml", "level")).toEqual({ sure: ["rows", "level", "split", "fix", "both", "sums", "kept"], unsure: [] });
  // Another list, or another folder, has other fields.
  expect(follow(text, undefined, "g.schema.yaml", [rename])).toEqual({ text });
  expect(follow(text, "jobs", "jobs/f.schema.yaml", [rename])).toEqual({ text: next });

  const step = (config: string) => `nodes:\n  - type: source\n    name: rows\n    config: { schema: f.schema.yaml }\n  - type: transform\n    name: work\n    input: rows\n    config: ${config}\n`;
  // The engine drops a word that is no input and reads the field behind it.
  expect(usedBy(step('{ cxl: "filter r.level > 5" }'), undefined, "f.schema.yaml", "level")).toEqual({ sure: [], unsure: ["work"] });
  const stuck = (config: string, to = "height") => follow(step(config), undefined, "f.schema.yaml", [{ from: "level", to }]).stuck;
  // The new name is taken, or the old one can mean something else.
  expect(stuck("{ cxl: emit height = level }")).toEqual(["work"]);
  expect(stuck("{ cxl: 'filter level == \"level\"' }")).toEqual(["work"]);
  expect(stuck("{ cxl: filter true, validations: [{ field: level, check: level }] }")).toEqual(["work"]);
  expect(stuck("{ cxl: filter level, x: *level }")).toEqual(["work"]);
  expect(stuck("{ cxl: filter level }", "two words")).toEqual([]);
  expect(stuck("{ cxl: filter level }")).toBeUndefined();
  // The engine drops a word in front that is not an input, and reads the field.
  for (const cxl of ["filter r.level > 3", "emit x = r.level + level", "emit x = (m.level ?? 0) + level", "filter not (r.level > 3)", "emit x = r . level", "emit x = $source.rows.level", "emit x = r.deep.level", "emit x = list[0].level"]) expect(stuck(`{ cxl: ${JSON.stringify(cxl)} }`), cxl).toEqual(["work"]);
  for (const cxl of ["filter rows.level > 3", "filter $vars.level > level", "filter $doc.head.level > level", "emit x = r.level(1)"]) expect(stuck(`{ cxl: ${JSON.stringify(cxl)} }`), cxl).toBeUndefined();

  // An input takes values apart by the names in its files.
  const apart = "{ schema: f.schema.yaml, split_to_rows: [level, { field: level, position_column: nth }], split_values: [{ field: level, delimiter: level }] }";
  const input = `nodes:\n  - type: source\n    name: rows\n    config: ${apart}\n`;
  const listed = (name: string, column?: string) => `- { name: id, type: int }\n- { name: ${name}, type: string${column ? `, source_name: ${column}` : ""} }\n`;
  const given = (before: string, after: string) => follow(input, undefined, "f.schema.yaml", renames(before, after)).text;
  expect(given(listed("level"), listed("height", "level"))).toBe(input);
  expect(given(listed("x", "level"), listed("y", "level"))).toBe(input);
  const other = input.replaceAll("[level", "[height").replaceAll("field: level", "field: height");
  expect(given(listed("level"), listed("height"))).toBe(other);
  expect(given(listed("x", "level"), listed("y", "height"))).toBe(other);
  expect(given(listed("nth"), listed("place"))).toBe(input.replace("column: nth", "column: place"));

  const out = (config: string) => columns(`nodes:\n  - type: source\n    name: rows\n    config: { schema: f.schema.yaml }\n  - type: sink\n    name: out\n    input: rows\n    config: ${config}\n`, undefined, "f.schema.yaml", rename);
  expect(out("{ path: a.csv }")).toEqual(["out"]);
  expect(out("{ path: a.csv, exclude: [level] }")).toEqual([]);
  expect(out("{ path: a.csv, mapping: [{ level: level }] }")).toEqual([]);
  expect(out("{ path: a.csv, mapping: [level], include_unmapped: false }")).toEqual(["out"]);
  expect(out("{ path: a.csv, mapping: [id], include_unmapped: false }")).toEqual([]);
});

test("text edited in a text box keeps the line endings around the edit", () => {
  const shown = (text: string) => text.replace(/\r\n?/g, "\n");
  for (const text of ["a: 1\r\nb: 2\r\n", "a: 1\nb: 2\n", "a: 1\r\nb: 2\nc: 3\r", "\r\n\r\n\n", ""]) {
    expect(retyped(text, shown(text))).toBe(text);
    const box = shown(text);
    for (let from = 0; from <= box.length; from++)
      for (let to = from; to <= box.length; to++)
        for (const by of ["", "x", "\n", "y\nz"]) {
          const edited = box.slice(0, from) + by + box.slice(to);
          const next = retyped(text, edited);
          expect(shown(next)).toBe(edited);
          if (!text.includes("\r")) expect(next).toBe(edited);
        }
  }
  expect(retyped("a: 1\r\nb: 2\r\n", "a: 1\nx: 3\nb: 2\n")).toBe("a: 1\r\nx: 3\r\nb: 2\r\n");
  expect(retyped("a: 1\r\nb: 2\n", "a: 10\nb: 2\n")).toBe("a: 10\r\nb: 2\n");
});

test("a number loses the quotes that Clinker refuses, and a file name gets those it needs", () => {
  const text = `pipeline:
  name: p
  vars:
    least: { type: int, default: "5" } # why
    code: { type: string, default: "5" }
nodes:
  - type: source
    name: rows
    config: { name: rows, type: csv, path: a.csv, schema: [{ name: x, type: int }] }
`;
  const pipeline = read(text)!;
  const [least, code] = ["least", "code"].map((name) => pipeline.settings.find((s) => s.name === name)!);
  expect(setting(text, least, "6")).toBe(text.replace('int, default: "5"', "int, default: 6"));
  expect(setting(text, code, "6")).toBe(text.replace('string, default: "5"', 'string, default: "6"'));
  expect(option(text, pipeline.stages[0], "path", "true")).toBe(text.replace("path: a.csv", 'path: "true"'));
  expect(onError(text, pipeline.root, "path", "2024")).toContain('dlq:\n    path: "2024"');
});
