import type { Page } from "@playwright/test";
import { accessible, expect, test } from "./server";

const button = (page: Page, name: string) => page.getByRole("button", { name, exact: true });
const row = (page: Page, stage: string) => page.locator(".steps > li", { has: page.locator(".stage-name strong", { hasText: new RegExp(`^${stage}$`) }) });
const field = (page: Page, label: string) => page.getByLabel(label, { exact: true });
const tested = (page: Page) => expect(page.locator(".run")).toContainText(/Tested on every record/);

async function form(page: Page, demo: string, pipeline: string, step: string) {
  await page.goto(`${demo}/?pipeline=${pipeline}.yaml`);
  await tested(page);
  const name = row(page, step).locator(".stage-name");
  if ((await name.getAttribute("aria-pressed")) !== "true") await name.click();
  await button(page, "Form").click();
}

/** Lines that the draft adds, as they are in the file. */
async function added(page: Page) {
  await button(page, "Changes").click();
  const lines = page.getByRole("region", { name: "Changed lines" });
  await expect(lines).toBeVisible();
  return lines;
}

/** The first cells of a column in the records of a step. */
async function cells(page: Page, step: string, column: string) {
  await button(page, "Steps").click();
  const name = row(page, step).locator(".stage-name");
  if ((await name.getAttribute("aria-pressed")) !== "true") await name.click();
  await button(page, "Records").click();
  const table = page.getByRole("region", { name: "Details" }).locator("table").first();
  await expect(table).toBeVisible();
  return table.evaluate((t, column) => {
    const at = [...t.querySelectorAll("thead th")].findIndex((h) => h.textContent!.includes(column));
    return [...t.querySelectorAll("tbody tr")].map((r) => r.children[at]?.textContent!.trim());
  }, column);
}

const kinds: [pipeline: string, kind: string, settings: string[]][] = [
  ["customer_clean", "CSV", ["First row", "Between values", "Letters are in"]],
  ["shipments", "JSON", ["The file is", "Records are in"]],
  ["purchase_orders", "XML", ["Each record is", "Before attributes"]],
  ["accounts", "Text in columns", ["After each record", "First place of balance", "Length of balance"]],
  ["payments", "Text in columns, with several kinds of record", ["Mark of payment", "Length of amount of payment"]],
  ["till", "CSV, with several kinds of record", ["Field that tells the kinds of record apart", "Mark of sale"]],
];
for (const [pipeline, kind, settings] of kinds)
  test(`the form of a source fits its file, ${pipeline}`, async ({ page, demo }) => {
    await page.goto(`${demo}/?pipeline=${pipeline}.yaml`);
    await tested(page);
    const first = page.locator(".stage-name").first();
    if ((await first.getAttribute("aria-pressed")) !== "true") await first.click();
    await button(page, "Form").click();
    await expect(page.locator(".line", { hasText: "Kind of file" })).toContainText(kind);
    for (const s of settings) await expect(field(page, s)).toBeVisible();
    for (const width of [1280, 320]) {
      await page.setViewportSize({ width, height: 900 });
      await accessible(page);
    }
  });

test("a field with another name still reads the same value", async ({ page, demo }) => {
  await form(page, demo, "shipments", "shipments");
  const before = await cells(page, "shipments", "id");
  await button(page, "Form").click();
  await field(page, "Name of id").fill("number");
  await page.keyboard.press("Enter");
  await tested(page);
  await expect(field(page, "Name of number in the file")).toHaveValue("id");
  // A name of its own in the file is not needed where both are the same.
  await field(page, "Name of country").fill("to.country");
  await field(page, "Name of country").press("Enter");
  const lines = await added(page);
  await expect(lines).toContainText("{ name: number, type: string, source_name: id }");
  await expect(lines).toContainText('{ name: to.country, type: string }');
  await tested(page);
  expect(await cells(page, "shipments", "number")).toEqual(before);
});

test("a field takes up places in a line", async ({ page, demo }) => {
  await form(page, demo, "accounts", "accounts");
  await expect(field(page, "First place of holder")).toHaveValue("9");
  await field(page, "Length of status").fill("0");
  await expect(page.locator(".form")).toContainText("Enter a whole number from 1 up.");
  await field(page, "Length of status").fill("1");
  await field(page, "Name of another field in the file").fill("year");
  await expect(button(page, "Add a field")).toBeDisabled();
  await field(page, "Length of the other field").fill("4");
  await button(page, "Add a field").click();
  await field(page, "First place of year").fill("25");
  await field(page, "First place of year").press("Enter");
  await expect(field(page, "Name of year")).toBeVisible();
  await expect(await added(page)).toContainText("{ name: year, type: string, start: 24, width: 4 }");
  await tested(page);
  for (const year of await cells(page, "accounts", "year")) expect(year).toMatch(/^\d{4}$/);
});

test("each kind of record has a form of its own", async ({ page, demo }) => {
  await form(page, demo, "payments", "payments");
  const part = (id: string) => page.getByRole("region", { name: `Records of the kind ${id}` });
  await expect(part("batch")).toContainText("Rules read it as $doc.batch. It is not a record itself.");
  await expect(part("trailer")).toContainText("Clinker checks its count against the number of records.");
  // Another setting names it.
  await part("trailer").getByLabel("Name of count of trailer").fill("total");
  await expect(part("trailer")).toContainText("Another setting of this file uses count.");
  await part("trailer").getByLabel("Name of count of trailer").fill("count");
  await part("note").getByLabel("Name of text of note").fill("remark");
  await part("note").getByLabel("Name of text of note").press("Enter");
  await expect(await added(page)).toContainText("{ name: remark, type: string, start: 6, width: 20 }");
  await tested(page);
  expect(await cells(page, "payments", "record_type")).toEqual(["payment", "note", "payment", "payment", "note"]);
});

test("settings of a file are written where Clinker reads them", async ({ page, demo }) => {
  await form(page, demo, "customer_clean", "people");
  await field(page, "Between values").selectOption(";");
  await expect(await added(page)).toContainText('delimiter: ";"');
  await form(page, demo, "shipments", "shipments");
  await field(page, "Records are in").fill("data..x");
  await expect(page.locator(".form")).toContainText("Put one dot between two names.");
  await field(page, "Records are in").fill("");
  await field(page, "Records are in").press("Enter");
  await field(page, "The file is").selectOption("");
  // With its last setting, the group goes too.
  const lines = await added(page);
  await expect(lines).toContainText("options:");
  await expect(lines).toContainText("record_path: data.shipments");
  await expect(lines).toContainText("format: object");
});

test("the form of an output shows how its file is written", async ({ page, demo }) => {
  await form(page, demo, "accounts", "statement");
  await expect(field(page, "First place of balance")).toHaveValue("11");
  await expect(page.locator(".form")).toContainText("scale 2, justify right, pad 0");
  await form(page, demo, "till", "sold");
  await field(page, "Name of each record").fill("a sale");
  await expect(page.locator(".form")).toContainText("Use letters, numbers, dots, _ and -.");
  await field(page, "Name of each record").fill("Sale");
  await field(page, "Name of each record").press("Enter");
  await expect(await added(page)).toContainText("record_element: Sale");
  await tested(page);
});

test("every view says which type a step has", async ({ page, demo }) => {
  await form(page, demo, "order_fulfillment", "orders");
  await expect(row(page, "orders").locator(".step-type")).toHaveText("source");
  await expect(row(page, "product_lookup").locator(".step-type")).toHaveText("combine");
  await button(page, "Graph").click();
  await expect(page.locator(".card", { hasText: "product_lookup" }).first()).toContainText("combine · Looks up products");
  await expect(page.getByRole("heading", { level: 2, name: "orders source" })).toBeVisible();
  await button(page, "3D").click();
  // Only the selected step, as names are close together there.
  await expect(page.locator(".tag", { hasText: "source" })).toHaveCount(1);
});
