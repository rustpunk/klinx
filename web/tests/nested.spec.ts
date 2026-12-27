// One row for each thing in a list inside the records, however deep it is.
import type { Page } from "@playwright/test";
import { inside, levels, open as opened, unfold } from "../src/nested";
import type { Row } from "../src/api";
import { accessible, expect, test } from "./server";

const button = (page: Page, name: string | RegExp) => page.getByRole("button", { name, exact: typeof name === "string" });
const level = (page: Page, name: RegExp) => page.getByRole("group", { name: "What each row is" }).getByRole("button", { name });
const table = (page: Page) => page.getByRole("region", { name: "Details" }).getByRole("grid");
const leaves = (page: Page) => table(page).locator("tbody tr[data-leaf]");
const says = (page: Page) => page.locator(".cell-says");
const chosen = (page: Page) => table(page).locator('tr[aria-selected="true"]');

async function open(page: Page, demo: string, pipeline = "consignments.yaml") {
  const problems: string[] = [];
  page.on("pageerror", (e) => problems.push(e.message));
  await page.goto(`${demo}/?pipeline=${pipeline}`);
  await expect(page.locator(".run")).toContainText("Nothing was written");
  await expect(table(page)).toBeVisible();
  return problems;
}

/** Values of a row that do not start and end where their headings do. */
const astray = (page: Page) =>
  table(page).evaluate((t: HTMLTableElement) => {
    const edges = (r: Element) => [...r.children].map((c) => [c.getBoundingClientRect().left, c.getBoundingClientRect().right].map(Math.round).join());
    const heads = edges(t.tHead!.rows[0]);
    return [...t.querySelectorAll("tr[data-leaf]")].slice(0, 20).filter((r) => edges(r).join(" ") !== heads.join(" ")).length;
  });

const record = (json: string): Row => ({ id: 1, from: { of: "a", kind: "source", number: 1 }, outcome: "read", cells: ["x", { j: json }] });

test("values inside a list keep all their digits, and what looks like a number in a text stays text", () => {
  const row = record('[{"a":9007199254740993,"b":1.10,"c":"12 \\"34\\" -5","d":-1e400,"e":true,"f":null,"2":"n1","g":{"h":[1.0,"x"]},"i":{}}]');
  const [leaf] = unfold([row], [inside(row, ["id", "list"])], ["list"]);
  expect([...opened(leaf.trail[0].thing).fields]).toEqual([
    ["a", { n: "9007199254740993" }],
    ["b", { n: "1.10" }],
    ["c", '12 "34" -5'],
    ["d", { n: "-1e400" }],
    ["e", { b: true }],
    ["f", null],
    ["2", "n1"],
    ["g.h", { j: '[1.0,"x"]' }],
    ["i", { j: "{}" }],
  ]);
});

test("lists of other lists and lists of mixed things lose nothing", () => {
  const row = record('[[{"a":1}],7,{"in":[{"b":2},{"b":3}]},{"in":[]}]');
  const things = [inside(row, ["id", "list"])];
  expect(levels(things)).toEqual([{ way: ["list"], count: 4 }, { way: ["list", "in"], count: 2 }]);
  const rows = unfold([row], things, ["list"]);
  expect(rows.map((r) => [...opened(r.trail[0].thing).fields.values()])).toEqual([[{ j: '[{"a":1}]' }], [{ n: "7" }], [], [{ j: "[]" }]]);
  // Four things, one of them with two inside, and three that keep a row.
  expect(unfold([row], things, ["list", "in"]).map((r) => r.trail.length)).toEqual([1, 1, 2, 2, 1]);
});

test("each list inside the records can have the rows, at any depth", async ({ page, demo }) => {
  const problems = await open(page, demo);
  await expect(table(page).locator("tbody tr")).toHaveCount(10);
  await level(page, /^customs.duties 69$/).click();
  await expect(leaves(page)).toHaveCount(81);
  await expect(page.getByRole("region", { name: "Details" })).toContainText("81 rows from the 10 records on this page. 12 of them are kept although nothing is in customs.duties.");
  await expect(table(page).locator("thead th")).toHaveText(["#", "id", "legsmode", "stopsport", "containersseal", "itemssku", "customs.duties", "kind", "rate", "paid_by.party", "paid_by.ref"]);
  await expect(leaves(page).first()).toHaveText(/1C-10411 sea1 Hamburg1 NX3534591 PMP-2201 of 1import0.021receiverD-63311/);
  expect(await astray(page)).toBe(0);
  await accessible(page, "duties");

  await level(page, /^papers/).click();
  await expect(leaves(page).first()).toContainText("9007199254740993");
  await level(page, /^records/).click();
  await expect(table(page).locator("tbody tr")).toHaveCount(10);
  expect(problems).toEqual([]);
});

test("the rows hold at the other pages and at later steps that have the list", async ({ page, demo }) => {
  await open(page, demo);
  await level(page, /^legs/).click();
  await button(page, "Next").click();
  await expect(leaves(page).first()).toContainText("C-1051");
  await expect(level(page, /^legs/)).toHaveAttribute("aria-pressed", "true");
  await page.locator(".stage-name", { hasText: "checked" }).click();
  await expect(leaves(page).first()).toContainText("C-1041");
  await expect(level(page, /^legs/)).toHaveAttribute("aria-pressed", "true");
  // Rows that a filter left out say so.
  await expect(table(page)).toContainText("left out by the filter");
  // The other lists of a thing are counted, not shown.
  await expect(table(page).locator("thead th").last()).toHaveText("stops");
  await expect(leaves(page).first()).toContainText(/\d inside/);
});

test("a selected row shows what it takes from above and what it belongs to", async ({ page, demo }) => {
  await open(page, demo);
  await level(page, /customs.duties/).click();
  const row = leaves(page).nth(5);
  await expect(row.locator(".again").first()).toHaveCSS("opacity", "0");
  await row.click();
  await expect(says(page)).toHaveText("customs.duties 2 of 2, in items 1 (PMP-220), in containers 2 (NX956723), in stops 1 (Hamburg), in legs 1 (rail), in record 2 (C-1042)");
  await expect(row.locator(".again").first()).toHaveCSS("opacity", "1");
  // The two duties of the item, and all rows of the record.
  await expect(table(page).locator("tr.kin")).toHaveCount(2);
  const record = await leaves(page).filter({ hasText: "C-1042" }).count();
  await expect(table(page).locator("td.nr.of")).toHaveCount(record);
  await expect(table(page).locator("td.nr.way")).toHaveCount(3);
  await accessible(page, "a selected row");

  await page.keyboard.press("ArrowUp");
  await expect(says(page)).toContainText("customs.duties 1 of 2");
  await page.keyboard.press("ArrowDown");
  await page.keyboard.press("ArrowDown");
  await expect(says(page)).toContainText("Nothing in customs.duties, in items 2 (LNS-50)");
  await accessible(page, "a selected row with nothing at its level");
  await page.keyboard.press("End");
  await expect(leaves(page).last()).toBeFocused();
  await page.keyboard.press("Escape");
  await expect(chosen(page)).toHaveCount(0);
  await page.keyboard.press("Home");
  await page.keyboard.press("Enter");
  await expect(page.locator(".picked-out")).toContainText("record 1");
});

for (const colorScheme of ["light", "dark"] as const)
  test(`on a narrow screen the things around the rows are a heading, ${colorScheme}`, async ({ page, demo }) => {
    await page.emulateMedia({ colorScheme });
    await page.setViewportSize({ width: 320, height: 700 });
    await open(page, demo);
    await level(page, /customs.duties/).click();
    await expect(table(page).locator("thead th").first()).toHaveText("customs.duties");
    await expect(table(page).locator("tr.around").first()).toHaveText("1 C-1041 › legs 1 sea › stops 1 Hamburg › containers 1 NX353459 › items 1 PMP-220");
    expect(await astray(page)).toBe(0);
    await leaves(page).nth(5).click();
    await expect(table(page).locator("tr.kin")).toHaveCount(3);
    // Larger letters need more lines, and all of them are shown.
    await page.addStyleTag({ content: ".cell-says { font-size: 20px; line-height: 28px; }" });
    expect(await says(page).evaluate((e) => [e.clientHeight > 82, e.scrollHeight - e.clientHeight])).toEqual([true, 0]);
    await accessible(page, "narrow");
  });

test("records without lists of things have no such choice", async ({ page, demo }) => {
  await open(page, demo, "shipments.yaml");
  await expect(page.getByRole("group", { name: "What each row is" })).toHaveCount(0);
});
