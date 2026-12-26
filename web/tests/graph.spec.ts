import type { Page } from "@playwright/test";
import type { View } from "../src/lineage";
import { uses } from "../src/lineage";
import type { Pipeline } from "../src/pipeline";
import { broke } from "../src/words";
import { accessible, expect, test } from "./server";

const card = (page: Page, stage: string) => page.locator(".card", { has: page.locator(".card-head strong", { hasText: new RegExp(`^${stage}$`) }) });
const button = (page: Page, name: string) => page.getByRole("button", { name, exact: true });
const wire = (page: Page, idle = "") => page.locator(`.wire${idle}`);

async function graph(page: Page, demo: string, pipeline = "order_fulfillment.yaml") {
  await page.goto(`${demo}/?pipeline=${pipeline}`);
  await expect(page.locator(".run")).toContainText("Nothing was written");
  await button(page, "Graph").click();
}

test("cards say what happened to the records, whichever is selected", async ({ page, demo }) => {
  await graph(page, demo);
  await expect(card(page, "orders").locator(".tally")).toHaveText("5 read");
  const wrong = card(page, "product_lookup").locator(".tally.wrong");
  await expect(wrong).toHaveText("1 no match found");
  await expect(wrong.locator("svg")).toBeVisible();
  await card(page, "orders").locator(".card-head").click();
  await expect(wrong).toBeVisible();
  await expect(wire(page, ".idle")).toHaveCount(0);

  // A number can be chosen here as in Steps, and says the same there.
  await wrong.click();
  await expect(page.getByRole("group", { name: "Chosen records" })).toContainText("Showing 1 of 5 records: product_lookup: no match found");
  await expect(card(page, "product_lookup").locator(".tally")).toHaveText(["4 others matched", "1 no match found"]);
  await expect(card(page, "fulfilled_orders")).toContainText("3 others would be written");
  // Only the way the record did not take steps back, and words say what that means.
  await expect(wire(page, ".idle")).toHaveCount(1);
  await expect(page.locator(".graph-tools")).toContainText("none of the chosen records went this way");
  await wrong.click();
  await expect(wire(page, ".idle")).toHaveCount(0);
});

test("the graph opens where the chosen records cannot be followed", async ({ page, demo }) => {
  await page.goto(`${demo}/?pipeline=multi_source_session.yaml`);
  await expect(page.locator(".run")).toContainText("Nothing was written");
  await page.locator(".steps").getByRole("button", { name: /5 read/ }).first().click();
  await expect(page.getByRole("group", { name: "Chosen records" })).toBeVisible();
  await button(page, "Graph").click();
  await expect(page.locator(".card").first()).toBeVisible();
  await page.getByLabel("Fit the whole pipeline").check();
  await expect(page.locator(".card").first()).toBeVisible();
});

test("the line of a branch begins at its name", async ({ page, demo }) => {
  await graph(page, demo, "layout_benchmark_order_lifecycle.yaml");
  const ends = await page.locator(".sheet").evaluate((sheet) => {
    const split = [...sheet.querySelectorAll<HTMLElement>(".card")].find((c) => c.querySelector("strong")!.textContent === "split_priority")!;
    const rows = [...split.querySelectorAll<HTMLElement>(".tally")].map((r) => split.offsetTop + split.clientTop + r.offsetTop + r.offsetHeight / 2);
    const x = split.offsetLeft + split.offsetWidth;
    const starts = [...sheet.querySelectorAll(".wire")].map((w) => /^M([\d.]+) ([\d.]+)/.exec(w.getAttribute("d")!)!.slice(1).map(Number)).filter((p) => Math.abs(p[0] - x) < 1);
    return { rows, starts: starts.map((p) => p[1]).sort((a, b) => a - b) };
  });
  expect(ends.rows).toHaveLength(3);
  for (const [i, y] of ends.rows.entries()) expect(Math.abs(y - ends.starts[i])).toBeLessThan(3);
  // No record took the way of high_value.
  await expect(page.locator(".graph-tools")).toContainText("no records went this way");
});

test("texts of the cards fit the room kept for them", async ({ page, demo }) => {
  const cut = () => page.locator(".card").evaluateAll((all) => all.filter((c) => c.scrollHeight > c.clientHeight + 1 || [...c.querySelectorAll(".card-head")].some((h) => h.scrollHeight > h.clientHeight + 1)).map((c) => c.querySelector("strong")!.textContent));
  for (const pipeline of ["layout_benchmark_order_lifecycle.yaml", "layout_benchmark_dense.yaml"]) {
    await graph(page, demo, pipeline);
    expect(await cut()).toEqual([]);
    await page.getByLabel("Fit the whole pipeline").check();
    await expect(page.locator(".graph.whole")).toBeVisible();
    expect(await cut()).toEqual([]);
  }
});

test("the line of what a step keeps is dotted when it keeps nothing", async ({ page, demo }) => {
  await page.route("**/demo/examples", async (r) => {
    const reply = await r.fetch();
    const all = (await reply.json()) as { document: { id: { path: string }; text: string } }[];
    for (const { document } of all) document.text = document.text.replace('drop_group_when: "count(*) > 2"', 'drop_group_when: "count(*) > 0"');
    await r.fulfill({ json: all });
  });
  await graph(page, demo, "layout_benchmark_order_lifecycle.yaml");
  await expect(card(page, "cull_manual_review")).toContainText("0 kept");
  // And so are the lines after it.
  const kept = wire(page, ".idle");
  await expect(kept.first()).toBeAttached();
  const start = await card(page, "cull_manual_review").evaluate((e: HTMLElement) => `M${e.offsetLeft + e.offsetWidth}`);
  const all = await kept.evaluateAll((e) => e.map((p) => p.getAttribute("d")!.replace(/\s/g, "")));
  expect(all.some((d) => d.startsWith(start)), `${start} in ${all}`).toBe(true);
});

test("steps out of view are counted and can be brought in", async ({ page, demo }) => {
  await graph(page, demo, "layout_benchmark_order_lifecycle.yaml");
  const right = page.getByRole("button", { name: /more steps? to the right$/ });
  await right.click();
  await expect(right).toHaveCount(0);
  await expect(page.getByRole("button", { name: /more steps? to the left$/ })).toBeVisible();
  // The whole of it keeps its numbers and problems.
  await page.getByLabel("Fit the whole pipeline").check();
  await expect(page.locator(".graph")).toHaveClass(/far/);
  await expect(card(page, "product_enriched").locator(".number")).toHaveText("5 out");
  await expect(card(page, "product_enriched").locator(".wrong")).toHaveText(/1 no match found/);
  await expect(page.locator(".beyond")).toHaveCount(0);
});

test("a failed run and a step with a mistake are told on their cards", async ({ page, demo }) => {
  await graph(page, demo);
  await button(page, "Form").click();
  await page.getByRole("radio", { name: /Fail the whole run/ }).check();
  await expect(page.locator(".run")).toContainText("This run would fail.");
  await expect(card(page, "product_lookup")).toContainText("The run failed here.");
  await expect(card(page, "priority_report")).toContainText("The run failed before this was finished.");
  await expect(page.locator(".graph-tools")).toContainText("not finished when the run failed");
  await accessible(page, "failed run");
  await button(page, "Undo").click();
  await button(page, "YAML").click();
  await page.locator(".cm-content").getByText("emit line_total = quantity").click();
  await page.keyboard.press("End");
  await page.keyboard.type(" + missing_field");
  await button(page, "Graph").click();
  await expect(card(page, "normalize_fields").locator(".said-here.wrong")).toContainText("missing_field");
});

for (const [width, scheme] of [[1440, "dark"], [320, "light"]] as const)
  test(`the graph is accessible under a choice, ${width} ${scheme}`, async ({ page, demo }) => {
    await page.emulateMedia({ colorScheme: scheme });
    await page.setViewportSize({ width, height: 800 });
    await graph(page, demo);
    await card(page, "product_lookup").locator(".tally.wrong").click();
    await expect(wire(page, ".idle")).toHaveCount(1);
    await accessible(page);
    await page.getByLabel("Fit the whole pipeline").check();
    await accessible(page, "whole");
  });

for (const [width, colorScheme] of [[1440, "light"], [320, "light"], [1440, "dark"]] as const)
  test(`counts from before a change are readable, ${width} ${colorScheme}`, async ({ page, demo }) => {
    await page.emulateMedia({ colorScheme });
    await page.setViewportSize({ width, height: 800 });
    // Only a long pipeline is made small on a wide screen.
    await graph(page, demo, width > 1000 ? "layout_benchmark_order_lifecycle.yaml" : undefined);
    await button(page, "YAML").click();
    await page.locator(".cm-line", { hasText: /^\s*emit \w+ =/ }).first().click();
    await page.keyboard.press("End");
    await page.keyboard.type(" + missing_field");
    await button(page, "Graph").click();
    await page.getByLabel("Fit the whole pipeline").check();
    await expect(page.locator(".number.stale").first()).toBeVisible();
    await accessible(page, "graph");
    await page.getByRole("button", { name: /^Rejected/ }).first().click();
    await expect(page.locator(".rules.stale")).toBeVisible();
    await accessible(page, "rejected");
  });

test("a field that only decides is told from one whose value goes on", async ({ page, demo }) => {
  const edge = (from_field: string, to_field: string, kind: string, to_node = 1) => ({ from_node: 0, from_field, to_node, to_field, kind });
  const view = {
    stages: ["a", "found", "out"].map((id) => ({ id, label: id, kind: id === "found" ? "combine" : "transform" })),
    field_edges: [edge("code", "code", "passthrough"), edge("code", "day", "join_key"), edge("code", "total", "join_key"), edge("price", "total", "derive"), edge("note", "note", "passthrough"), edge("note", "note", "passthrough", 2)],
  } as unknown as View;
  const pipeline = { stages: ["a", "found", "out"].map((name) => ({ name, kind: name === "found" ? "combine" : "transform", inputs: [], ports: [] })) } as unknown as Pipeline;
  expect(uses(view, 0, "code", pipeline, () => false)).toEqual([{ to: "found", says: "records are matched by code" }]);
  expect(uses(view, 0, "price", pipeline, () => false)).toEqual([{ to: "found", says: "total" }]);
  expect(uses(view, 0, "note", pipeline, () => false)).toEqual([{ to: "found", says: "goes on as it is" }, { to: "out", says: "goes on as it is" }]);

  await page.goto(`${demo}/?pipeline=order_fulfillment.yaml`);
  await page.locator(".steps .stage-name", { hasText: "normalize_fields" }).click();
  await button(page, "Fields").click();
  await expect(page.getByRole("row", { name: /^product_code/ })).toContainText("product_lookup records are matched by product_code");
});

test("only a step of the pipeline is named as the one that failed", () => {
  const steps = ["orders", "product_lookup"];
  expect(broke('E319 combine "product_lookup": on_miss: error', steps)).toBe("product_lookup");
  expect(broke('[E126] source="orders" file="x.csv" row=2 field="n"', steps)).toBe("orders");
  expect(broke('source rejection requires `error_handling.dlq` under strategy Continue: [E126] source="orders" row=2', steps)).toBe("orders");
  expect(broke("memory limit reached while orders were read", steps)).toBeUndefined();
  expect(broke('combine "other": failed', steps)).toBeUndefined();
});
