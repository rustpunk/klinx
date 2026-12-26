import type { Page } from "@playwright/test";
import type { Counted, Journeys } from "../src/api";
import { ABOVE, frame, kept, onScreen, turned, zoomed } from "../src/orbit";
import { read } from "../src/pipeline";
import { TONE, flights, moves, plan, rowOf, sum, survey } from "../src/solids";
import { settle } from "../src/tags";
import { accessible, expect, test } from "./server";

const button = (page: Page, name: string | RegExp) => page.getByRole("button", { name, exact: true });
const tag = (page: Page, step: string) => page.locator(".tag", { has: page.locator("> span:first-child", { hasText: new RegExp(`^${step}$`) }) });
const settled = (page: Page) => expect(page.locator(".tag:not([data-away])").first()).toBeVisible();

/** Changes the text of the demo before the page reads it. */
async function changed(page: Page, from: string, to: string) {
  await page.route("**/demo/examples", async (r) => {
    const reply = await r.fetch();
    const all = (await reply.json()) as { document: { text: string } }[];
    for (const { document } of all) document.text = document.text.replace(from, to);
    await r.fulfill({ json: all });
  });
}

async function open(page: Page, demo: string, pipeline = "order_fulfillment.yaml") {
  await page.goto(`${demo}/?pipeline=${pipeline}`);
  await expect(page.locator(".run")).toContainText("Nothing was written");
  await button(page, "3D").click();
  await settled(page);
}

const TEXT = `pipeline: { name: p }
nodes:
  - { type: source, name: a, config: { name: a, type: csv, path: a.csv } }
  - { type: route, name: b, input: a, config: { conditions: { x: "n > 1" }, default: y } }
  - { type: sink, name: c, input: b.x, config: { name: c, type: csv, path: c.csv } }
  - { type: sink, name: d, input: b.y, config: { name: d, type: csv, path: d.csv } }
`;
const pipeline = read(TEXT)!;
const step = (name: string, kind: string, from: [string, string | null][], outcomes: Partial<Counted["outcomes"][number]>[], received?: number): Counted => {
  const all = outcomes.map((o) => ({ kind: "passed", ends: false, shown: o.total, ...o }) as Counted["outcomes"][number]);
  const n = all.reduce((t, o) => t + o.total, 0);
  return { name, kind, inputs: from.map(([stage, port]) => ({ stage, port, lookup: false })), group_by: [], received: received ?? n, out: n, outcomes: all, fields: [], selects: false, traced: true, seen: true, varies: null as unknown as Counted["varies"], by_time: false, supply: false, unsaid: false, state: "finished", mixed: false };
};
/** A run in which so many of 100 records take the first branch, and some stop at the source. */
const run = (x: number, stopped = 0) => {
  const y = 100 - x - stopped;
  const counted = new Map(
    [
      step("a", "source", [], [{ key: "read", kind: "read", total: 100 - stopped }, { key: "bad", kind: "stopped", ends: true, total: stopped }]),
      step("b", "route", [["a", null]], [{ key: "x", kind: "to", port: "x", total: x }, { key: "y", kind: "to", port: "y", total: y }]),
      step("c", "sink", [["b", "x"]], [{ key: "w", kind: "written", ends: true, total: x }]),
      step("d", "sink", [["b", "y"]], [{ key: "w", kind: "written", ends: true, total: y }]),
    ].map((s) => [s.name, s]),
  );
  const journey = (way: [string, string][], count: number) => ({ key: JSON.stringify(way), start: "a", count, trouble: false, sure: true, way, shown: null });
  const list = [journey([["a", "read"], ["b", "x"], ["c", "w"]], x), journey([["a", "read"], ["b", "y"], ["d", "w"]], y), journey([["a", "bad"]], stopped)].filter((j) => j.count);
  return { counted, journeys: { all: list.length, read: 100, list } as Journeys };
};

test("blocks are as high as their records are many", () => {
  const { counted, journeys } = run(75, 5);
  const p = plan(pipeline, survey(pipeline, counted, journeys));
  const height = (name: string) => p.places.get(name)!.top;
  expect(height("c") / height("b")).toBeCloseTo(75 / 95, 5);
  expect(height("d") / height("b")).toBeCloseTo(20 / 95, 5);
  // Records that stopped stand beside the step they stopped at.
  expect(height("a\nbad") / height("a")).toBeCloseTo(5 / 100, 5);
  // Each branch is one light, which carries as many as arrive.
  const into = p.solids.filter((s) => s.look === "stream" && s.to === "c");
  expect(into.reduce((n, s) => Math.max(n, s.records!.total), 0)).toBe(75);
  expect(rowOf(20_000)).toBe(500);
  expect(rowOf(5)).toBe(1);
});

test("chosen records are part of the same blocks", () => {
  const { counted } = run(75);
  for (const c of counted.values()) for (const o of c.outcomes) o.shown = o.key === "y" || c.name === "d" ? o.total : o.key === "read" ? 25 : 0;
  const seen = survey(pipeline, counted, undefined, { filtered: true });
  const p = plan(pipeline, seen);
  expect(sum(seen.stations.get("a")!.leaves)).toEqual({ total: 100, shown: 25 });
  const [on, off] = [false, true].map((faint) => p.solids.filter((s) => s.step === "a" && s.look === "block" && !!s.faint === faint));
  expect(on[0].h0 / (on[0].h0 + off[0].h0)).toBeCloseTo(0.25, 5);
  expect(p.solids.filter((s) => s.step === "c" && s.look === "block").every((s) => s.faint)).toBe(true);
});

test("steps without a result keep their place", () => {
  const { counted, journeys } = run(75);
  for (const name of ["b", "c", "d"]) counted.delete(name);
  const p = plan(pipeline, survey(pipeline, counted, journeys, { failed: true }), "b");
  expect([...p.places.keys()].sort()).toEqual(["a", "b", "c", "d"]);
  const look = (name: string) => p.solids.filter((s) => s.step === name && !s.to).map((s) => s.look);
  expect(look("b")).toEqual(["failed"]);
  expect(look("c")).toEqual(["broken"]);
  expect(look("a")).toContain("block");
  expect(p.solids.some((s) => s.look === "broken" && s.step === "b" && s.to === "c")).toBe(true);
});

test("an edit moves the records that changed their way, and no others", () => {
  const [before, after] = [run(75), run(60, 5)];
  const all = moves(pipeline, before, after);
  expect(all).toContainEqual({ from: { step: "c", tone: TONE.branch }, to: { step: "d", tone: TONE.branch + 1 }, records: 15 - 5 });
  expect(all.filter((m) => m.to?.tone === TONE.stopped)).toEqual([{ from: { step: "a", tone: TONE.plain }, to: { step: "a", tone: TONE.stopped }, records: 5 }]);
  const [old, now] = [before, after].map((r) => plan(pipeline, survey(pipeline, r.counted, r.journeys)));
  const { list, waits } = flights(all, old, now);
  expect(list.every((f) => f.at >= 0 && f.pieces <= 4)).toBe(true);
  // A block grows when its records are there.
  expect(waits(now.solids.find((s) => s.step === "d")!)).toBeGreaterThan(0.5);
  expect(moves(pipeline, before, before)).toEqual([]);
  // Where not all journeys are listed, nothing is claimed.
  expect(moves(pipeline, before, { ...after, journeys: { ...after.journeys, all: 9 } })).toEqual([]);
});

test("the camera keeps what is under the hand, and never loses the pipeline", () => {
  const spots = [{ x: 0, y: 0, z: 0 }, { x: 10, y: 2, z: 4 }];
  const cam = frame(spots, { around: -0.3, tilt: 0.7 }, 800, 400, { left: 40, right: 40, top: 40, bottom: 40 });
  for (const s of spots) {
    const p = onScreen(cam, s);
    expect(p.x).toBeGreaterThan(39);
    expect(p.x).toBeLessThan(761);
    expect(p.y).toBeGreaterThan(39);
    expect(p.y).toBeLessThan(361);
  }
  const floor = { x: 3, y: 0.6, z: 1 };
  const at = onScreen(cam, floor);
  for (const next of [zoomed(cam, 2, at, 1), turned(cam, 0.8, 0.2, at)]) {
    expect(onScreen(next, floor).x).toBeCloseTo(at.x, 5);
    expect(onScreen(next, floor).y).toBeCloseTo(at.y, 5);
  }
  expect(turned(cam, 0, 9, at).tilt).toBe(ABOVE);
  const back = kept({ ...cam, left: cam.left - 5000 }, spots, 800, 400);
  expect(Math.max(...spots.map((s) => onScreen(back, s).x))).toBeCloseTo(60, 5);
});

test("names keep off the blocks and off each other", () => {
  const tags = Array.from({ length: 30 }, (_, i) => ({ id: `${i}`, width: 90, height: 34, weight: i, up: { x: 40 + (i % 10) * 70, y: 150 + (i % 3) * 20 }, down: { x: 40 + (i % 10) * 70, y: 260 } }));
  const put = settle(tags, 800, 400, 12, (_x, y, _w, h) => (y < 260 && y + h > 150 ? 1 : 0));
  expect(put.length).toBeGreaterThan(4);
  expect(put.length).toBeLessThanOrEqual(12);
  expect(put[0].id).toBe("29");
  for (const [i, a] of put.entries()) {
    expect(a.y + a.height <= 150 || a.y >= 260).toBe(true);
    for (const b of put.slice(i + 1)) expect(a.x + a.width <= b.x || b.x + b.width <= a.x || a.y + a.height <= b.y || b.y + b.height <= a.y).toBe(true);
  }
});

test("a step opens beside the picture, and a way in the key shows its records", async ({ page, demo }) => {
  await page.emulateMedia({ reducedMotion: "reduce" });
  await open(page, demo);
  await expect(tag(page, "product_lookup")).toHaveAttribute("aria-pressed", "true");
  await tag(page, "orders").click();
  await expect(page.locator(".details h2").first()).toContainText("orders");
  await button(page, /no match found at product_lookup/).click();
  await expect(page.getByRole("group", { name: "Chosen records" })).toContainText("Showing 1 of 5 records: product_lookup: no match found");
  await expect(tag(page, "product_lookup")).toContainText("1 of 5");
  await button(page, /no match found at product_lookup/).click();
  await expect(tag(page, "product_lookup")).not.toContainText("of 5");
});

test("a block can be pressed, dragging moves the picture, and the camera comes back", async ({ page, demo }) => {
  await open(page, demo);
  const stage = page.locator(".stage");
  const box = (await stage.boundingBox())!;
  // The line of a name leads to the top of its block.
  const end = async (step: string) => {
    await expect(tag(page, step)).not.toHaveAttribute("data-away");
    const { x, y, width, height } = (await tag(page, step).boundingBox())!;
    const ends = (await page.locator(".stage svg path").getAttribute("d"))!.split("M").slice(1).map((l) => l.split("L").map((p) => p.split(" ").map(Number)));
    const line = ends.find(([[a, b]]) => a + box.x >= x && a + box.x <= x + width && b + box.y >= y - 1 && b + box.y <= y + height + 1)!;
    return { x: line[1][0] + box.x, y: line[1][1] + box.y };
  };
  const at = await end("fulfilled_orders");
  await page.mouse.click(at.x, at.y + 6);
  await expect(tag(page, "fulfilled_orders")).toHaveAttribute("aria-pressed", "true");
  const name = tag(page, "orders");
  const before = (await name.boundingBox())!;
  await page.mouse.move(box.x + 30, box.y + box.height - 20);
  await page.mouse.down();
  await page.mouse.move(box.x + 130, box.y + box.height - 50, { steps: 4 });
  await page.mouse.up();
  await expect.poll(async () => Math.round((await name.boundingBox())!.x - before.x)).toBeGreaterThan(60);
  await button(page, "Show all").click();
  await expect.poll(async () => Math.abs((await name.boundingBox())!.x - before.x)).toBeLessThan(3);
});

test("arrow keys go from step to step", async ({ page, demo }) => {
  await open(page, demo);
  await tag(page, "product_lookup").focus();
  await page.keyboard.press("ArrowRight");
  await expect(tag(page, "route_priority")).toBeFocused();
  await expect(tag(page, "route_priority")).toHaveAttribute("aria-pressed", "true");
  await page.keyboard.press("ArrowLeft");
  await expect(tag(page, "product_lookup")).toBeFocused();
});

test("a failed run keeps every step in the picture", async ({ page, demo }) => {
  await changed(page, "on_miss: null_fields", "on_miss: error");
  await page.goto(`${demo}/?pipeline=order_fulfillment.yaml`);
  await expect(page.locator(".run")).toContainText("fail");
  await button(page, "3D").click();
  await expect(tag(page, "product_lookup")).toContainText("The run failed here");
  await expect(page.locator(".tag")).toHaveCount(7);
  await expect(tag(page, "fulfilled_orders")).toContainText("did not run");
});

test("after an edit each step says how many more or fewer records leave it", async ({ page, demo }) => {
  // The processor draws every picture of the movement here, beside three other tests.
  test.slow();
  await open(page, demo);
  await button(page, "YAML").click();
  const line = page.locator(".cm-line", { hasText: "priority_report: 'priority_level" });
  await line.click();
  await page.keyboard.press("End");
  for (let i = 0; i < "or priority_level == \"high\"'".length; i++) await page.keyboard.press("Backspace");
  await page.keyboard.type("'");
  await button(page, "3D").click();
  await expect(tag(page, "priority_report")).toContainText(/−\d/);
  await expect(tag(page, "fulfilled_orders")).toContainText(/\+\d/);
  await button(page, "Replay your change").click();
  await expect(tag(page, "priority_report")).toContainText(/−\d/);
});

test("without WebGL the view points to the graph", async ({ page, demo }) => {
  await page.addInitScript(() => {
    const own = HTMLCanvasElement.prototype.getContext;
    HTMLCanvasElement.prototype.getContext = function (this: HTMLCanvasElement, kind: string, ...more: unknown[]) {
      return kind === "webgl2" ? null : own.call(this, kind as "2d", ...(more as []));
    } as typeof own;
  });
  await page.goto(`${demo}/?pipeline=order_fulfillment.yaml`);
  await button(page, "3D").click();
  await button(page, "Open the graph").click();
  await expect(page.locator(".card").first()).toBeVisible();
});

test("the view is accessible in both themes and at every width", async ({ page, demo }) => {
  await open(page, demo);
  for (const colorScheme of ["light", "dark"] as const)
    for (const width of [1440, 900, 390, 320]) {
      await page.emulateMedia({ colorScheme, reducedMotion: "reduce" });
      await page.setViewportSize({ width, height: 844 });
      await settled(page);
      await accessible(page, `${colorScheme} ${width}`);
    }
});
