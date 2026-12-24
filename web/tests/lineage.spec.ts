import { expect, test } from "@playwright/test";
import { readdirSync, readFileSync } from "node:fs";
import { CARD, arrange, solve } from "../src/layout";
import { decided, how, trace } from "../src/lineage";
import type { View } from "../src/lineage";
import { read } from "../src/pipeline";
import type { Pipeline } from "../src/pipeline";

const folder = new URL("../../examples/pipelines/", import.meta.url);
const examples = readdirSync(folder)
  .filter((f) => f.endsWith(".yaml"))
  .map((f) => read(readFileSync(new URL(f, folder), "utf8"))!);

const text = `pipeline: { name: t }
nodes:
  - type: source
    name: scans
    config: { name: scans, type: csv, path: ./scans.csv, schema: [] }
  - type: transform
    name: tidy
    input: scans
    config:
      cxl: |
        filter zone != ""
        emit load = raw * 2
        emit size = load
        emit note = "x"
  - type: aggregate
    name: totals
    input: tidy
    config:
      group_by: [zone]
      cxl: |
        emit all = sum(load)
`;
const stages = read(text)!.stages;
const names = ["scans", "tidy", "totals"];
const edge = (from: string, to: string, kind: string) => {
  const [a, b] = [from.split("."), to.split(".")];
  return { from_node: names.indexOf(a[0]), from_field: a[1], to_node: names.indexOf(b[0]), to_field: b[1], kind };
};
const fields = (all: string) => all.split(" ").map((name) => ({ name, ty: "string" }));
const view = {
  stages: [
    { id: "scans", fields: fields("raw zone") },
    { id: "tidy", fields: fields("raw zone load size note") },
    { id: "totals", kind: "aggregate", fields: fields("zone all") },
  ],
  field_edges: [
    edge("scans.raw", "tidy.raw", "passthrough"),
    edge("scans.zone", "tidy.zone", "passthrough"),
    edge("scans.raw", "tidy.load", "derive"),
    edge("scans.raw", "tidy.size", "derive"),
    ...["raw", "zone", "load", "size", "note"].map((f) => edge("scans.zone", `tidy.${f}`, "filter")),
    edge("tidy.zone", "totals.zone", "group_by"),
    edge("tidy.load", "totals.all", "derive"),
  ],
} as unknown as View;

test("a field is followed back to its files and on to its last use", () => {
  const path = trace(view, { stage: "tidy", field: "load" })!;
  expect(Object.fromEntries(path.fields)).toEqual({ scans: ["raw"], tidy: ["load"], totals: ["all"] });
  expect(how(path, stages[0], "raw")).toBe("read from the file");
  expect(how(path, stages[1], "load")).toBe("raw * 2");
  expect(how(path, stages[2], "all")).toBe("sum(load)");
  // What decided about it on the way here is told. What other fields decide
  // later on is not about this one.
  expect(Object.fromEntries(path.deciders)).toEqual({ scans: ["zone"] });
  expect(decided(path, stages[1])).toEqual(["zone decides which records stay"]);
  expect(decided(path, stages[2])).toEqual([]);
});

test("a total says by what its records are grouped", () => {
  const path = trace(view, { stage: "totals", field: "all" })!;
  expect(decided(path, stages[2])).toEqual(["Records are grouped by zone"]);
  expect(path.deciders.get("tidy")).toEqual(["zone"]);
  const two = { ...view, field_edges: [...view.field_edges, edge("tidy.raw", "totals.raw", "group_by")] } as View;
  expect(decided(trace(two, { stage: "totals", field: "zone" })!, stages[2])).toEqual([]);
});

test("a field that only decides something does not become part of other values", () => {
  const path = trace(view, { stage: "scans", field: "zone" })!;
  expect(Object.fromEntries(path.fields)).toEqual({ scans: ["zone"], tidy: ["zone"], totals: ["zone"] });
  expect(how(path, stages[2], "zone")).toBe("one group for each value");
  expect(path.decisions).toEqual([{ from: "scans", field: "zone", to: "tidy", kind: "filter" }]);
  expect(path.deciders.size).toBe(0);
});

test("a field that a rule can change is not called unchanged", () => {
  const ruled = read(`pipeline: { name: t }
nodes:
  - type: source
    name: orders
    config: { name: orders, type: csv, path: ./o.csv, schema: [] }
  - type: reshape
    name: reviewed
    input: orders
    config:
      partition_by: [id]
      rules:
        - name: big
          when: "total >= 500"
          mutate: { set: { state: "'reviewed'" } }
`)!.stages;
  const link = (from_field: string, to_field: string, kind: string, precision: string) => ({ from_node: 0, from_field, to_node: 1, to_field, kind, precision });
  const known = {
    stages: [
      { id: "orders", kind: "source", fields: fields("total state") },
      { id: "reviewed", kind: "reshape", fields: fields("total state") },
    ],
    field_edges: [link("total", "total", "passthrough", "exact"), link("state", "state", "passthrough", "approximate"), link("total", "state", "conditional", "approximate")],
  } as unknown as View;
  const path = trace(known, { stage: "orders", field: "state" })!;
  expect(how(path, ruled[1], "state")).toBe("kept, or changed by a rule");
  expect(decided(path, ruled[1])).toEqual(["total decides what a rule does"]);
  expect(Object.fromEntries(path.deciders)).toEqual({ orders: ["total"] });
  const grouped = { ...known, field_edges: [...known.field_edges, link("id", "state", "group_by", "approximate"), link("at", "state", "group_by", "approximate")] } as View;
  expect(decided(trace(grouped, { stage: "reviewed", field: "state" })!, ruled[1])[1]).toBe("Records are grouped by id. The records of a group are put in order by at");
  const other = trace(known, { stage: "orders", field: "total" })!;
  expect(how(other, ruled[1], "total")).toBe("");
  expect(other.unsure).toBe(false);
  known.stages[1].fields![0].lineage_precision = "unknown";
  expect(trace(known, { stage: "orders", field: "total" })!.unsure).toBe(true);
});

test("a step that removes repeats says by what", () => {
  const step = (cxl: string) => ({ ...stages[1], config: read(text.replace(/filter zone != ""/, cxl))!.stages[1].config });
  const path = trace(view, { stage: "scans", field: "raw" })!;
  expect(decided(path, step("distinct"))[0]).toBe("Of records that are the same in every field, only the first stays");
  expect(decided(path, step("distinct by zone"))).toEqual(decided(path, stages[1]));
});

test("a field that only places a record in its window is not grouped by it", () => {
  const windowed = read(`pipeline: { name: t }
nodes:
  - type: source
    name: a
    config: { name: a, type: csv, path: ./a.csv, schema: [] }
  - type: transform
    name: w
    input: a
    config:
      analytic_window: { group_by: [g] }
      cxl: |
        emit g = $window.first().g
        emit x = $window.sum(n)
`)!.stages;
  const link = (to_field: string) => ({ from_node: 0, from_field: "g", to_node: 1, to_field, kind: "group_by" });
  const known = {
    stages: [
      { id: "a", kind: "source", fields: fields("g n") },
      { id: "w", kind: "transform", fields: fields("g x") },
    ],
    field_edges: [link("g"), link("x")],
  } as unknown as View;
  const path = trace(known, { stage: "a", field: "g" })!;
  expect(Object.fromEntries(path.fields)).toEqual({ a: ["g"] });
  expect(decided(path, windowed[1])).toEqual(["g decides which other records are looked at"]);
});

test("a time that only places records in a window is told, with where it is read", () => {
  const timed = { ...view, field_edges: [...view.field_edges, edge("scans.raw", "totals.zone", "time_window"), edge("scans.raw", "totals.all", "time_window")] } as View;
  const path = trace(timed, { stage: "totals", field: "all" })!;
  expect(decided(path, stages[2])).toEqual(["Records are grouped by zone", "Records are put in time windows by raw"]);
  // It is no part of a value there.
  const other = trace(timed, { stage: "scans", field: "raw" })!;
  expect(other.values.filter((l) => l.to === "totals").map((l) => l.field)).toEqual(["load"]);
  expect(decided(other, stages[2])).toEqual(["Records are put in time windows by raw"]);
});

test("an output says which fields it leaves out or writes under another name", () => {
  const pipeline = read(`pipeline: { name: t }
nodes:
  - type: source
    name: a
    config: { name: a, type: csv, path: ./a.csv, schema: [] }
  - type: sink
    name: all
    input: a
    config: { name: all, type: csv, path: ./all.csv }
  - type: sink
    name: some
    input: a
    config: { name: some, type: csv, path: ./some.csv, exclude: [g], mapping: [{ units: n }] }
`)!;
  const link = (from_field: string, to_node: number, to_field: string, kind: string) => ({ from_node: 0, from_field, to_node, to_field, kind });
  const known = {
    stages: [
      { id: "a", kind: "source", fields: fields("g n") },
      { id: "all", kind: "sink", fields: fields("g n") },
      { id: "some", kind: "sink", fields: fields("units") },
    ],
    field_edges: [link("g", 1, "g", "passthrough"), link("n", 1, "n", "passthrough"), link("n", 2, "units", "derive")],
  } as unknown as View;
  const [, all, some] = pipeline.stages;
  const left = trace(known, { stage: "a", field: "g" }, pipeline)!;
  expect(how(left, all, "g")).toBe("");
  expect(decided(left, all)).toEqual([]);
  expect(decided(left, some)).toEqual(["g is not written"]);
  const renamed = trace(known, { stage: "a", field: "n" }, pipeline)!;
  expect(how(renamed, some, "units")).toBe("was n");
  expect(decided(renamed, some)).toEqual([]);
  // Followed back from one file, another file says nothing about it.
  expect(decided(trace(known, { stage: "all", field: "g" }, pipeline)!, some)).toEqual([]);
});

test("a field that comes from nowhere and one that does not exist", () => {
  expect(Object.fromEntries(trace(view, { stage: "tidy", field: "note" })!.fields)).toEqual({ tidy: ["note"] });
  expect(trace(view, { stage: "tidy", field: "gone" })).toBeUndefined();
  expect(trace(view, { stage: "gone", field: "raw" })).toBeUndefined();
  expect(trace(undefined, { stage: "tidy", field: "raw" })).toBeUndefined();
});

/** What is wrong with a drawing: records run down, and no card or passing line
 * covers another card. */
function faults(pipeline: Pipeline, heights: Map<string, number>) {
  const { boxes, wires, width, height } = arrange(pipeline, heights);
  const found: string[] = boxes.size === pipeline.stages.length ? [] : ["a card is missing"];
  const all = [...boxes];
  for (const [i, [name, a]] of all.entries()) {
    if (!(a.x >= 0 && a.x + CARD <= width && a.y + a.height <= height)) found.push(`${name} leaves the sheet`);
    for (const [other, b] of all.slice(i + 1)) if (!(a.x + CARD <= b.x || b.x + CARD <= a.x || a.y + a.height <= b.y || b.y + b.height <= a.y)) found.push(`${name} covers ${other}`);
  }
  for (const w of wires) {
    if (!(boxes.get(w.from)!.x + CARD < boxes.get(w.to)!.x)) found.push(`${w.from} is not left of ${w.to}`);
    for (const p of w.by) for (const [name, b] of all) if (p.x >= b.x && p.x <= b.x + CARD && p.y >= b.y && p.y <= b.y + b.height) found.push(`${w.from} to ${w.to} runs behind ${name}`);
  }
  return found;
}

test("cards of the graph never overlap and lines go around them", () => {
  for (const pipeline of examples) expect(faults(pipeline, new Map(pipeline.stages.map((s, i) => [s.name, 56 + (i % 4) * 90])))).toEqual([]);
  // Shapes no example has: many readers, long ways past other steps, loose ends.
  let seed = 7;
  const random = (n: number) => (seed = (seed * 48271) % 2147483647) % n;
  for (let round = 0; round < 150; round++) {
    const stages = Array.from({ length: 1 + random(25) }, (_, i) => ({
      name: `s${i}`,
      inputs: Array.from({ length: i ? random(4) : 0 }, () => ({ stage: `s${random(i)}` })),
    }));
    expect(faults({ stages } as unknown as Pipeline, new Map(stages.map((s) => [s.name, 56 + random(400)])))).toEqual([]);
  }
  expect(arrange({ stages: [] } as unknown as Pipeline, new Map()).boxes.size).toBe(0);
});

test("opening a card leaves the main line of the graph straight", () => {
  const pipeline = read(readFileSync(new URL("order_fulfillment.yaml", folder), "utf8"))!;
  for (const open of pipeline.stages.map((s) => s.name)) {
    const { boxes } = arrange(pipeline, new Map(pipeline.stages.map((s) => [s.name, s.name === open ? 500 : 56])));
    const main = ["orders", "normalize_fields", "product_lookup", "route_priority", "fulfilled_orders"];
    expect(new Set(main.map((name) => boxes.get(name)!.y)).size, `with ${open} open`).toBe(1);
  }
});

test("the solver finds the shortest arrangement", () => {
  let seed = 3;
  const random = (n: number) => (seed = (seed * 48271) % 2147483647) % n;
  for (let round = 0; round < 200; round++) {
    const n = 2 + random(4);
    const links = Array.from({ length: n - 1 }, (_, i) => ({ a: random(i + 1), b: i + 1, min: random(3), weight: random(4) }));
    for (let more = random(4); more--; ) {
      const b = 1 + random(n - 1);
      links.push({ a: random(b), b, min: random(3), weight: random(4) });
    }
    const cost = (at: number[]) => links.reduce((sum, l) => sum + l.weight * (at[l.b] - at[l.a]), 0);
    const valid = (at: number[]) => links.every((l) => at[l.b] - at[l.a] >= l.min);
    const found = solve(n, links);
    expect(valid(found)).toBe(true);
    // Every arrangement of so few things within reach of the first one.
    let best = Infinity;
    const at = Array<number>(n).fill(0);
    const each = (i: number) => {
      if (i === n) {
        if (valid(at)) best = Math.min(best, cost(at));
        return;
      }
      for (at[i] = -4; at[i] <= 8; at[i]++) each(i + 1);
    };
    each(1);
    expect(cost(found)).toBe(best);
  }
});
