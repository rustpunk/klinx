import { expect, test } from "@playwright/test";
import { readdirSync, readFileSync } from "node:fs";
import { CARD, arrange, solve } from "../src/layout";
import { decided, expressions, how, trace, usedBeyond, usedLater, uses } from "../src/lineage";
import type { View } from "../src/lineage";
import { lookedUp, read } from "../src/pipeline";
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

test("a name given with let stands for its expression", () => {
  const stage = read(text.replace(/filter zone[\s\S]*?emit note = "x"/, `let raw = raw * 2
        let twice = raw
        emit raw = raw
        emit size = twice
        emit zone = zone`))!.stages[1];
  expect([...expressions(stage)]).toEqual([["raw", "raw * 2"], ["size", "raw * 2"], ["zone", "zone"]]);
});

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

const never = () => false;

test("a field that only a later step uses is not taken for one that nothing uses", () => {
  const field = (name: string) => ({ name, ty: "string", lineage_precision: "exact" });
  const names = ["clean", "mid", "look", "out"];
  const view = {
    stages: names.map((id) => ({ id, kind: "transform", fields: ["code", "qty", "note"].map(field) })),
    field_edges: [
      ...["code", "qty", "note"].flatMap((f) => [0, 1].map((n) => ({ from_node: n, from_field: f, to_node: n + 1, to_field: f, kind: "passthrough" }))),
      { from_node: 1, from_field: "code", to_node: 2, to_field: "code", kind: "join_key" },
      { from_node: 2, from_field: "qty", to_node: 3, to_field: "amount", kind: "derive" },
    ],
  } as unknown as View;
  const later = usedBeyond(view, never);
  expect(later(0, "code")).toEqual(["look"]);
  expect(later(1, "code")).toEqual([]);
  expect(later(0, "qty")).toEqual(["out"]);
  expect(later(0, "note")).toEqual([]);
  // A rule of a later step can write over it.
  view.stages[2].kind = "reshape";
  view.field_edges.push({ from_node: 1, from_field: "note", to_node: 2, to_field: "note", kind: "passthrough", precision: "approximate" } as (typeof view.field_edges)[number]);
  view.field_edges.splice(5, 1);
  expect(usedBeyond(view, never)(0, "note")).toEqual(["look"]);
  expect(uses(view, 1, "note", { stages: [] } as unknown as Pipeline, never)).toEqual([{ to: "look", says: "a rule can change it" }]);
});

test("a field that a step names for more than passing it on is used there", () => {
  const edge = (from_node: number, to_node: number, kind = "passthrough") => ({ from_node, from_field: "day", to_node, to_field: "day", kind });
  const view = {
    stages: ["in", "clean", "sums", "split", "out"].map((id) => ({ id, kind: id === "sums" ? "aggregate" : "transform" })),
    field_edges: [edge(0, 1), edge(1, 2, "group_by"), edge(2, 3), edge(2, 3, "conditional"), edge(3, 4)],
  } as unknown as View;
  const sorts = (step: string) => step === "out";
  // A group is written with the field that made it, so its way goes on.
  expect(usedBeyond(view, sorts)(0, "day")).toEqual(["sums", "split", "out"]);
  expect(usedBeyond(view, never)(0, "day")).toEqual(["sums", "split"]);
  const says = (named: () => boolean) => uses(view, 3, "day", { stages: [] } as unknown as Pipeline, named).map((u) => u.says);
  expect(says(never)).toEqual(["goes on as it is"]);
  expect(says(() => true)).toEqual(["is read there"]);
});

test("a step that reads a field and hands it on does not end its way", () => {
  const edge = (from_node: number, from_field: string, to_node: number, to_field: string, kind: string) => ({ from_node, from_field, to_node, to_field, kind });
  const view = {
    stages: ["in", "first", "second", "third", "kept"].map((id) => ({ id, kind: id === "in" ? "source" : "transform" })),
    field_edges: [
      edge(0, "status", 1, "open", "derive"), edge(0, "status", 1, "status", "access"),
      edge(1, "status", 2, "status", "passthrough"),
      edge(2, "status", 3, "label", "derive"), edge(2, "status", 3, "status", "access"),
      edge(3, "status", 4, "status", "filter"), edge(3, "status", 4, "status", "passthrough"),
    ],
  } as unknown as View;
  expect(usedBeyond(view, never)(0, "status")).toEqual(["third", "kept"]);
  expect(usedBeyond(view, never)(1, "status")).toEqual(["third", "kept"]);
  expect(usedBeyond(view, never)(2, "status")).toEqual(["kept"]);
  expect(usedLater(view, "in", "status")).toEqual(["first", "third", "kept"]);
  // Reading a field is not making it.
  const says = (at: number) => uses(view, at, "status", { stages: [] } as unknown as Pipeline, never).map((u) => u.says);
  expect(says(0)).toEqual(["open"]);
  view.field_edges.splice(3, 1);
  expect(says(2)).toEqual(["is read there"]);
});

test("what a look-up goes by is told only for a rule that compares its inputs", () => {
  const at = (where: string) =>
    lookedUp(read(`pipeline: { name: t }
nodes:
  - { type: source, name: orders, config: { name: orders, type: csv, path: ./o.csv, schema: [] } }
  - { type: source, name: products, config: { name: products, type: csv, path: ./p.csv, schema: [] } }
  - type: combine
    name: look
    input: { o: orders, p: products }
    config:
      where: "${where}"
      cxl: "emit code = o.code"
`)!.stages[2]);
  expect(at("p.sku == o.code and o.site == p.site")).toEqual([{ field: "code", from: "products", key: "sku" }, { field: "site", from: "products", key: "site" }]);
  // What another branch of a split has was not looked in.
  const split = read(`pipeline: { name: t }
nodes:
  - { type: source, name: orders, config: { name: orders, type: csv, path: ./o.csv, schema: [] } }
  - { type: route, name: sorted, input: orders, config: { conditions: { yes: 'code != ""' }, default: rest } }
  - { type: combine, name: look, input: { o: orders, p: sorted.yes }, config: { where: "o.code == p.sku", cxl: "emit code = o.code" } }
  - { type: combine, name: rest, input: { o: orders, p: sorted }, config: { where: "o.code == p.sku", cxl: "emit code = o.code" } }
`)!;
  expect(split.stages.slice(2).map((s) => lookedUp(s)?.[0].from)).toEqual(["sorted.yes", "sorted.rest"]);
  expect(at("o.code == p.sku and o.code == o.alt")).toBeUndefined();
  expect(at("o.code == p.sku and p.price > 3")).toBeUndefined();
});
