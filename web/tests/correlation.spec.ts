// Records that are written together or not at all: two sources, each with a key of its own.
import type { Page } from "@playwright/test";
import { mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { accessible, expect, serve, test } from "./server";

const row = (page: Page, stage: string) => page.locator(".steps > li", { has: page.locator(".stage-name strong", { hasText: new RegExp(`^${stage}$`) }) });
const button = (page: Page, name: string | RegExp) => page.getByRole("button", { name, exact: typeof name === "string" });
const details = (page: Page) => page.getByRole("region", { name: "Details" });
const groups = (page: Page) => page.getByRole("region", { name: "Correlation groups", exact: true });
const key = (page: Page) => page.getByRole("group", { name: "Fields that make a correlation group" });
const pipeline = readFileSync("../examples/pipelines/weekly_pay.yaml", "utf8");

async function open(page: Page, demo: string) {
  const problems: string[] = [];
  page.on("pageerror", (e) => problems.push(e.message));
  await page.goto(`${demo}/?pipeline=weekly_pay.yaml`);
  await expect(page.locator(".headline").first()).toContainText("13 of 32 records go through. 3 failed and 16 are held back");
  return problems;
}

/** Tests the pipeline with files of its own, in a workspace. */
async function given(page: Page, text: string, files: { [source: string]: string }, use: () => Promise<void>) {
  const dir = mkdtempSync(join(tmpdir(), "klinx-groups-"));
  writeFileSync(join(dir, "pay.yaml"), text);
  const server = await serve(["--local", "dist", "pay.yaml", dir]);
  try {
    await page.goto(server.url);
    const path = server.lines.map((l) => /token file (.+)$/.exec(l)?.[1]).find(Boolean)!;
    await page.getByLabel(/^Token/).fill(readFileSync(path, "utf8").trim());
    await button(page, "Open").click();
    for (const [source, content] of Object.entries(files)) {
      await row(page, source).locator(".stage-name").click();
      await button(page, "Form").click();
      await details(page).locator("input[type=file]").first().setInputFiles({ name: `${source}.csv`, mimeType: "text/csv", buffer: Buffer.from(content) });
      await expect(details(page)).toContainText(`${source}.csv`);
    }
    await expect(page.locator(".run")).toContainText("Nothing was written");
    await use();
  } finally {
    server.stop();
    await server.stopped;
    rmSync(dir, { recursive: true });
  }
}

test("a failed record takes its correlation group along, and nothing of another source", async ({ page, demo }) => {
  const problems = await open(page, demo);
  await expect(groups(page)).toContainText("time_entries 5 correlation groups by employee_id. 2 are lost, with 14 records that had nothing wrong.");
  await expect(groups(page)).toContainText("expenses 3 correlation groups by payroll_id. 1 is lost, with 2 records that had nothing wrong.");
  await expect(row(page, "time_entries")).toContainText("Correlation group by employee_id");
  await expect(row(page, "clean_entries")).toContainText("14 more records will be held back, in 2 correlation groups");
  await expect(row(page, "overtime_pay")).toContainText("3 held back");
  await expect(row(page, "by_site")).toContainText("Counts 14 records that are held back elsewhere");
  await expect(row(page, "expense_pay")).toContainText("5 would be written");
  for (const colorScheme of ["light", "dark"] as const) {
    await page.emulateMedia({ colorScheme });
    await accessible(page, colorScheme);
  }
  expect(problems).toEqual([]);
});

test("one correlation group can be followed in every view", async ({ page, demo }) => {
  await open(page, demo);
  const map = groups(page).getByRole("list", { name: "Correlation groups of time_entries" });
  await map.getByRole("button", { name: /^employee_id 1234 from time_entries: 12 records, 1 failed and 11 held back$/ }).click();
  await expect(page.locator(".choosing")).toContainText("Showing 12 of 32 records: employee_id 1234 from time_entries");
  await expect(row(page, "regular_pay")).toContainText("8 held back, 3 others");
  await expect(row(page, "expenses")).toContainText("This correlation group is from time_entries.");
  await button(page, "Graph").click();
  await expect(page.locator(".legend, .graph-bar, main")).toContainText(["will be held back"]);
  await accessible(page, "graph");
  await button(page, "3D").click();
  await expect(page.getByRole("main")).toContainText("8 held back");
  await button(page, "Steps").click();
  await button(page, "Show all").click();
  await expect(row(page, "regular_pay")).toContainText("11 held back");
});

test("the table says which correlation group a record is in and what becomes of it", async ({ page, demo }) => {
  await open(page, demo);
  await row(page, "clean_entries").locator(".stage-name").click();
  await button(page, "Records").click();
  const table = details(page).getByRole("grid");
  await expect(table.locator("thead")).toContainText("correlation group");
  await expect(table.locator("tbody tr").first()).toContainText("1234");
  await expect(table.locator("tbody tr.held").first()).toContainText("will be held back");
  await table.getByRole("button", { name: "Follow record 1", exact: true }).click();
  await expect(details(page)).toContainText("with 11 other records. It will be held back, because record 15 fails at clean_entries.");
  await button(page, "Show the whole correlation group").click();
  await expect(page.locator(".choosing")).toContainText("Showing 12 of 32 records");
  await button(page, "Show all").click();
  await button(page, "Correlation groups").click();
  await expect(details(page).getByRole("heading")).toContainText(["2 lost correlation groups at clean_entries"]);
  await details(page).getByRole("searchbox", { name: "Find" }).fill("75");
  await expect(details(page).locator(".groups-here tbody tr")).toHaveCount(1);
  await expect(details(page).locator(".groups-here tbody tr")).toContainText("1 failed, 3 held back");
});

test("Rejected has a line for each lost correlation group, with its records below", async ({ page, demo }) => {
  await open(page, demo);
  await button(page, "Rejected").click();
  await expect(details(page).getByRole("heading", { name: "3 correlation groups lost: 3 records failed, and 16 more are held back" })).toBeVisible();
  const lines = details(page).locator(".lost-groups > li");
  await expect(lines).toHaveText([/time_entries1234.*record 15 \(8h\).*1 failed, 11 held back/, /time_entries7595.*record 19 \(4,5\)/, /expensesP0102.*record 2 \(TBC\).*1 failed, 2 held back/]);
  await lines.nth(2).getByRole("button").click();
  await expect(lines.nth(2).locator("tbody tr")).toHaveText([/^2.*cost could not be worked out/, /^4held back/, /^6held back/]);
  await accessible(page, "rejected");
  await button(page, "Follow this correlation group through every step").click();
  await expect(page.locator(".choosing")).toContainText("payroll_id P0102 from expenses");
});

test("the form sets the fields of the key and says what each choice would cost", async ({ page, demo }) => {
  await open(page, demo);
  await row(page, "expenses").locator(".stage-name").click();
  await button(page, "Form").click();
  await expect(key(page).getByRole("checkbox", { name: /^payroll_id/ })).toBeChecked();
  await expect(key(page).locator("label", { hasText: "employee_id" })).toContainText("With it too, 2 records left out");
  await expect(details(page)).toContainText("This makes 3 correlation groups of up to 3 records. 3 records of this test are left out.");
  await key(page).getByRole("checkbox", { name: /^employee_id/ }).click();
  // The numbers are those that were promised.
  await expect(page.locator(".headline").first()).toContainText("3 failed and 15 are held back");
  await expect(groups(page)).toContainText("by payroll_id and employee_id.");
  await button(page, "YAML").click();
  await expect(page.locator(".cm-content")).toContainText("correlation_key: [payroll_id, employee_id]");
  await button(page, "Steps").click();
  for (const field of [/^payroll_id/, /^employee_id/]) await key(page).getByRole("checkbox", { name: field }).click();
  await expect(details(page)).toContainText("A record that fails is left out alone.");
  await expect(groups(page)).not.toContainText("expenses");
  await expect(row(page, "expense_pay")).toContainText("7 would be written");
  await button(page, "YAML").click();
  await expect(page.locator(".cm-content")).not.toContainText("payroll_id, employee_id");
});

test("equal values in two sources are two correlation groups", async ({ page }) => {
  // More records than are shown one by one.
  const entries = Array.from({ length: 90 }, (_, i) => `${1000 + Math.floor(i / 3)},2026-12-14,S1,REG,${i === 4 ? "8h" : i === 30 ? "4,5" : 8},20`.replace("4,5", '"4,5"'));
  const claims = ["1001,P1,2026-12-14,MEALS,5.00", "1002,P1,2026-12-14,MEALS,TBC", "1001,P2,2026-12-15,TOOLS,7.00"];
  const text = pipeline.replace("correlation_key: payroll_id", "correlation_key: employee_id");
  await given(page, text, { time_entries: ["employee_id,work_date,site,pay_code,hours,rate", ...entries].join("\n"), expenses: ["employee_id,payroll_id,claim_date,kind,claimed", ...claims].join("\n") }, async () => {
    await expect(groups(page).getByRole("heading", { name: "Why" })).toBeVisible();
    await groups(page).getByRole("searchbox", { name: "Find a correlation group" }).fill("1001");
    await expect(groups(page).getByRole("status")).toHaveText("2 correlation groups with 1001");
    await groups(page).getByRole("button", { name: /^employee_id 1001 from time_entries/ }).click();
    await expect(groups(page)).toContainText("Record 5 failed at clean_entries: hours_paid could not be worked out (8h). The other 2 are held back for it.");
    await expect(groups(page).locator(".twin")).toContainText("is a correlation group of its own. Nothing in time_entries holds it back.");
    // One among many is counted as if there were no others.
    await expect(row(page, "time_entries")).toContainText("3 read");
    await expect(row(page, "time_entries")).not.toContainText("others");
    await accessible(page, "one group");
    await button(page, "Follow it instead").click();
    await expect(row(page, "expense_pay")).toContainText("2 would be written");
    await button(page, "Show all").click();
    await groups(page).getByRole("button", { name: /^hours_paid could not be worked out/ }).click();
    await expect(page.locator(".choosing")).toContainText("Showing 6 of 93 records");
  });
});

test("correlation groups fit on a phone", async ({ page, demo }) => {
  await page.setViewportSize({ width: 320, height: 700 });
  await open(page, demo);
  await accessible(page, "steps");
  await row(page, "expenses").locator(".stage-name").click();
  for (const part of ["Form", "Correlation groups"]) {
    await button(page, part).click();
    await accessible(page, part);
  }
  await button(page, "Rejected").click();
  await details(page).locator(".lost-groups button").first().click();
  await accessible(page, "rejected");
});
