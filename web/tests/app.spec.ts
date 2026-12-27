import { execFileSync } from "node:child_process";
import { connect } from "node:net";
import { cpSync, mkdirSync, mkdtempSync, readdirSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import type { Page } from "@playwright/test";
import { read } from "../src/pipeline";
import { expect, serve, test, accessible } from "./server";

const examples = new URL("../../examples/pipelines/", import.meta.url).pathname;
const button = (page: Page, name: string | RegExp) => page.getByRole("button", { name, exact: typeof name === "string" });
const row = (page: Page, stage: string) => page.locator(".steps > li", { has: page.locator(".stage-name strong", { hasText: new RegExp(`^${stage}$`) }) });
const details = (page: Page) => page.getByRole("region", { name: "Details" });
const tested = (page: Page) => expect(page.locator(".run")).toContainText("Nothing was written");

async function open(page: Page, url: string, pipeline = "order_fulfillment.yaml") {
  const problems: string[] = [];
  page.on("pageerror", (e) => problems.push(e.message));
  await page.goto(`${url}/?pipeline=${pipeline}`);
  await tested(page);
  return problems;
}

test("each stage says what happened to its records", async ({ page, demo }) => {
  const problems = await open(page, demo);
  await expect(row(page, "orders")).toContainText("5 read");
  await expect(row(page, "product_lookup")).toContainText("4 matched");
  await expect(row(page, "product_lookup")).toContainText("1 no match found");
  await expect(row(page, "route_priority")).toContainText("2 to priority_report");
  await expect(row(page, "fulfilled_orders")).toContainText("3 would be written");
  // The first stage with a problem is open, with the reason in words.
  await expect(details(page)).toContainText("1 of 5 records found no match at product_lookup");
  expect(problems).toEqual([]);
});

test("filters and a followed record narrow every stage", async ({ page, demo }) => {
  await open(page, demo);
  await button(page, /show 1 no match found/).click();
  await expect(row(page, "orders")).toContainText("1 read, 4 others");
  await expect(row(page, "product_lookup")).toContainText(/4 others matched.*1 no match found/);
  await expect(row(page, "fulfilled_orders")).toContainText("3 others would be written");
  await expect(details(page).getByRole("heading")).toContainText("Record 3 of orders at product_lookup");
  await expect(details(page).getByRole("row", { name: /product_name/ })).toContainText("empty");
  await button(page, "Show all").click();
  await expect(row(page, "orders")).toContainText(/^(?!.*other).*5 read/s);
  await page.getByLabel("Field to search").selectOption("quantity");
  await page.getByLabel("Comparison").selectOption("above");
  await page.getByLabel("Value to find").fill("many");
  await button(page, "Find").click();
  await expect(page.getByRole("alert")).toHaveText("Enter a number to compare with.");
});

test("records with a problem come first, and say what they looked for", async ({ page, demo }) => {
  await open(page, demo);
  const numbers = () => details(page).getByRole("button", { name: /^Follow record/ }).allInnerTexts();
  await expect.poll(numbers).toEqual(["3", "1", "2", "4", "5"]);
  // What the look-up goes by stands before the fields it fills.
  await expect(details(page).getByRole("columnheader").nth(3)).toContainText("product_code");
  await button(page, "List them in the order they came").click();
  await expect.poll(numbers).toEqual(["1", "2", "3", "4", "5"]);
  await details(page).getByTitle("Sort by quantity").click();
  await expect(details(page)).toContainText("Sorted by quantity.");
  await button(page, "List those with a problem first").click();
  await expect.poll(numbers).toEqual(["3", "1", "2", "4", "5"]);
  await button(page, "Break down by category: 1 empty").click();
  await page.getByRole("combobox", { name: "Break down by" }).selectOption("product_code");
  await expect(button(page, /PROD-X/)).toContainText("1 with a problem");
  await expect(button(page, /PROD-A/)).not.toContainText("problem");
  await button(page, "Follow record 3").click();
  await expect(details(page)).toContainText("It looked in products for product_code PROD-X and found nothing.");
});

test("the table of records is worked with from the keyboard", async ({ page, demo }) => {
  await open(page, demo);
  const table = details(page).getByRole("grid", { name: "Records at product_lookup" });
  const at = (row: number, column: number) => table.getByRole("row").nth(row).locator("th, td").nth(column);
  await expect(at(0, 1)).toHaveText("order_idstringall different");
  await expect(at(0, 4)).toHaveText("product_namenew string1 empty");
  // The table is one stop for Tab.
  await expect(table.locator("[tabindex='0']")).toHaveCount(1);
  await table.locator("[tabindex='0']").focus();
  await expect(at(1, 0)).toBeFocused();
  for (const key of ["ArrowRight", "ArrowRight", "ArrowRight"]) await page.keyboard.press(key);
  await expect(at(1, 3)).toBeFocused();
  await expect(details(page)).toContainText("product_code PROD-X text");
  await page.keyboard.press("Control+End");
  await expect(at(5, (await table.getByRole("columnheader").count()) - 1)).toBeFocused();
  await expect(at(5, 0)).toBeInViewport();
  await page.keyboard.press("Control+Home");
  for (const key of ["ArrowUp", "ArrowRight"]) await page.keyboard.press(key);
  await expect(at(0, 2)).toBeFocused();
  // A width can be changed without dragging.
  const width = async () => (await at(0, 1).boundingBox())!.width;
  await page.keyboard.press("ArrowLeft");
  const before = await width();
  await page.keyboard.press("Shift+ArrowRight");
  await expect.poll(width).toBeCloseTo(before + 40, 0);
  await page.keyboard.press("Enter");
  await expect(at(0, 1)).toHaveAttribute("aria-sort", "ascending");
  await expect(table.getByRole("button", { name: /^Follow record/ })).toHaveText(["1", "2", "3", "4", "5"]);
  // What is selected stays with its record when the order changes.
  await at(1, 3).click();
  await details(page).getByTitle("Sort by order_id").click();
  await at(5, 3).click();
  await details(page).getByRole("button", { name: "Show only records with this value" }).click();
  await expect(table.getByRole("button", { name: /^Follow record/ })).toHaveCount(2);
  await page.keyboard.press("Tab");
  await accessible(page, "a selected value");
});

test("each column says what the chosen records hold", async ({ page, demo }) => {
  const asked: string[] = [];
  page.on("request", (r) => {
    if (r.url().endsWith("/trial/ask")) asked.push(...Object.keys(r.postDataJSON().ask));
  });
  await open(page, demo);
  await expect(button(page, "Break down by order_id: all different")).toBeVisible();
  await expect(button(page, "Break down by product_code: 3 values")).toBeVisible();
  await expect(button(page, "Break down by category: 1 empty")).toBeVisible();
  // One question for all of them, and none about a breakdown nobody opened.
  expect(asked.filter((q) => q === "columns")).toHaveLength(1);
  expect(asked).not.toContain("groups");
  await page.getByRole("region", { name: "Journeys" }).getByRole("button", { name: /matched to fulfilled/ }).click();
  await expect(button(page, "Break down by product_code: 2 values")).toBeVisible();
  // The heading leads there from the keyboard too, and the same way back.
  const heading = details(page).getByRole("columnheader", { name: /^product_code/ });
  await heading.focus();
  await button(page, "Break down by product_code").click();
  const bars = details(page).locator(".breakdown > button");
  await expect(bars).toHaveCount(2);
  await expect(bars.first()).toContainText(/PROD-B.*2.*67%/);
  await accessible(page, "a breakdown");
  await button(page, "Close the breakdown").click();
  await expect(bars).toHaveCount(0);
});

test("fields without a column stay chosen while one record is looked at", async ({ page, demo }) => {
  await open(page, demo);
  const table = details(page).getByRole("grid");
  await button(page, "Choose fields").click();
  await accessible(page, "the fields to show");
  await button(page, "Only what this step sets").click();
  await expect(table.getByRole("columnheader")).toHaveText([/^#/, /^order_id/, /^what happened/, /^product_name/, /^category/, /^weight_kg/, /^is_high_value/, /^shipping_cost/]);
  await page.getByRole("checkbox", { name: /^category/ }).uncheck();
  await page.keyboard.press("Escape");
  await expect(button(page, /^\d of \d+ fields$/)).toBeFocused();
  await expect(table.getByRole("columnheader", { name: /^category/ })).toHaveCount(0);
  await button(page, "Follow record 1").click();
  await expect(details(page).getByRole("heading")).toContainText("Record 1 of orders at product_lookup");
  await expect(table).toHaveCount(0);
  await button(page, "Show all").click();
  await expect(table.getByRole("columnheader")).toHaveCount(7);
});

test("a form change is tested, compared and undone without touching other lines", async ({ page, demo }) => {
  await open(page, demo);
  await button(page, "Form").click();
  await page.getByRole("radio", { name: /Leave the record out/ }).check();
  await expect(page.locator("header")).toContainText("Unsaved draft");
  await button(page, "Review 1 line and save").click();
  await expect(details(page).locator(".compared > tbody > tr", { hasText: "product_lookup" }).first()).toHaveText(/product_lookup.*54−1/);
  await expect(details(page).getByRole("region", { name: "Changed lines" })).toContainText("on_miss: skip");
  const saved = page.waitForEvent("download");
  await button(page, "Download the changed file").click();
  const before = readFileSync(join(examples, "order_fulfillment.yaml"), "utf8");
  expect(readFileSync(await (await saved).path(), "utf8")).toBe(before.replace("on_miss: null_fields", "on_miss: skip"));
  await button(page, "Undo").click();
  await expect(page.locator("header")).toContainText("Saved");
  await expect(details(page)).toContainText("No unsaved changes");
});

test("a shared setting names the stages it affects", async ({ page, demo }) => {
  await open(page, demo);
  await button(page, "Form").click();
  const setting = page.locator(".line", { hasText: "high_value_threshold" }).last();
  await expect(setting).toContainText("Used by product_lookup, which also affects route_priority, fulfilled_orders and priority_report.");
  await setting.getByRole("textbox").fill("40");
  await setting.getByRole("textbox").press("Enter");
  await button(page, /^Review/).click();
  const effect = details(page).locator(".compared > tbody", { has: page.getByRole("button", { name: "product_lookup", exact: true }) });
  await expect(effect.locator("tr").first()).toHaveText(/product_lookup.*55same/);
  await expect(effect.getByRole("button", { name: /^\d+, show some of the records that differ at product_lookup$/ })).toBeVisible();
});

const steps: [string, (page: Page) => Promise<void>, RegExp][] = [
  ["Keep some records", async (page) => page.getByLabel(/^Value/).last().fill("PROD-A"), /passed|did not fit/],
  ["Calculate a field", async (page) => {
    await page.getByLabel("New field").fill("doubled");
    await page.getByLabel("How it is worked out").fill("line_total * 2");
  }, /5 passed/],
  ["Look up", async () => {}, /matched/],
  ["Group and total", async (page) => void (await page.getByLabel("One group for each").selectOption("product_code")), /2 groups/],
  ["Write an output", async () => {}, /5 would be written/],
];
for (const [kind, fill, says] of steps)
  test(`the engine accepts a new step: ${kind}`, async ({ page, demo }) => {
    await open(page, demo);
    // Totals replace single records, so they go where no later step needs those.
    const total = kind === "Group and total";
    await row(page, total ? "fulfilled_orders" : "normalize_fields").locator(".stage-name").click();
    await button(page, "Form").click();
    await button(page, total ? "Add a step before this one" : "Add a step after this one").click();
    const panel = page.getByRole("region", { name: "New step" });
    await panel.getByRole("button", { name: kind, exact: true }).click();
    const field = panel.getByRole("combobox", { name: "Field", exact: true });
    if (kind === "Keep some records") await field.selectOption("product_code");
    await fill(page);
    const name = await panel.getByLabel("Step name").inputValue();
    await button(page, "Add step").click();
    await tested(page);
    await expect(page.locator(".run")).toContainText("Your unsaved draft");
    await expect(row(page, name)).toContainText(says);
    // Taking it out again leaves the file exactly as it was.
    await button(page, "Remove this step").click();
    await expect(page.locator("header")).toContainText("Saved");
  });

test("typed YAML and the form share one history", async ({ page, demo }) => {
  await open(page, demo);
  await button(page, "YAML").click();
  const editor = page.locator(".cm-content");
  await editor.getByText("on_miss: null_fields").click();
  await page.keyboard.press("End");
  await page.keyboard.type(" # why");
  await expect(page.locator("header")).toContainText("Unsaved draft");
  await button(page, "Form").click();
  await page.getByRole("radio", { name: /Fail the whole run/ }).check();
  await expect(page.locator(".run")).toContainText("This run would fail.");
  await button(page, "Undo").click();
  await tested(page);
  await button(page, "Undo").click();
  await expect(page.locator("header")).toContainText("Saved");
});

test("a half-typed draft keeps the last steps and says so", async ({ page, demo }) => {
  await open(page, demo);
  await button(page, "YAML").click();
  await page.locator(".cm-content").focus();
  await page.keyboard.press("Control+Home");
  await page.keyboard.press("End");
  await page.keyboard.type("\n broken: [");
  await expect(page.locator(".run")).toContainText("The steps below are from the last version it could show");
  await button(page, "Steps").click();
  await expect(row(page, "product_lookup")).toBeVisible();
});

test("a valid draft that cannot be shown as steps still shows its test", async ({ page, demo }) => {
  await open(page, demo);
  await tested(page);
  await button(page, "YAML").click();
  await page.locator(".cm-content").focus();
  await page.keyboard.press("Control+Home");
  await page.keyboard.type("%YAML 1.2\n---\n");
  await expect(page.locator(".run")).toContainText("Klinx cannot show this version of the YAML as steps.");
  await expect(page.locator(".run")).toContainText("Your unsaved draft. Tested on every record");
  await expect(page.locator(".run")).not.toContainText("not complete");
  await button(page, "Steps").click();
  await row(page, "product_lookup").locator(".stage-name").click();
  await button(page, "Form").click();
  await page.getByRole("radio", { name: /Leave the record out/ }).click();
  await expect(page.getByRole("alert")).toContainText("Make this change in the YAML instead.");
});

test("your own file replaces the test data and nothing else", async ({ page, demo }) => {
  await open(page, demo);
  await button(page, "Form").click();
  await row(page, "orders").locator(".stage-name").click();
  const rows = ["order_id,order_date,quantity,unit_price,product_code,priority_level"];
  for (let i = 1; i <= 60; i++) rows.push(`${i},${i === 7 ? "bad" : "2024-01-01"},1,2.5,PROD-A,low`);
  await row(page, "orders").locator("input[type=file]").setInputFiles({ name: "mine.csv", mimeType: "text/csv", buffer: Buffer.from(rows.join("\n")) });
  await expect(page.locator(".run")).toContainText("60 from orders");
  await expect(page.locator("header")).toContainText("Saved");
  await button(page, "Steps").click();
  await expect(row(page, "normalize_fields")).toContainText("1 stopped: order_date_parsed could not be worked out");
  await button(page, "1 step has a problem").click();
  await expect(details(page)).toContainText("1 of 60 records stopped");
  await button(page, "Next").click();
  await expect(details(page)).toContainText("11 to 20 of 60");
  // The records in view stay in view when more of them fit.
  await button(page, "Show 50 at a time").click();
  await expect(details(page)).toContainText("1 to 50 of 60");
  await button(page, "Next").click();
  await button(page, "Show 10 at a time").click();
  await expect(details(page)).toContainText("51 to 60 of 60");
});

test("a pipeline is started from a file, joined with another, and kept until it is saved", async ({ page, demo }) => {
  const problems = await open(page, demo);
  const lines = "Line No,Product,Qty\n1,P-1,2\n2,P-2,\n3,P-9,4\n";
  const csv = (name: string, text: string) => ({ name, mimeType: "text/csv", buffer: Buffer.from(text) });
  await button(page, "New pipeline").click();
  const dialog = page.getByRole("dialog");
  await dialog.locator("input[type=file]").setInputFiles(csv("lines.csv", "a,a\n1,2\n"));
  await expect(dialog.getByRole("alert")).toHaveText("lines.csv has two columns named a. Every column needs a name of its own.");
  await dialog.locator("input[type=file]").setInputFiles(csv("lines.csv", lines));
  await expect(page.locator(".run")).toContainText("Your new pipeline. Tested on every record: 3 from lines.");
  await expect(page.locator("header")).toContainText("lines.yamlNot saved yet");
  await expect(row(page, "result")).toContainText("3 would be written");
  await page.locator(".add-input input").setInputFiles(csv("products.csv", "Product;Name\nP-1;Lamp\nP-2;Chair\n"));
  await expect(page.locator(".run")).toContainText("3 from lines and 2 from products");
  await expect(page.locator(".form")).toContainText("No step uses these records yet.");
  await page.locator(".add-input input").setInputFiles(csv("errors.csv", "a\n1\n"));
  await expect(page.locator(".said")).toContainText("This pipeline writes a file named errors.csv itself");
  await row(page, "lines").locator(".stage-name").click();
  await expect(page.getByLabel("Qty can be empty")).toBeChecked();
  await button(page, "Add a step after this one").click();
  await button(page, "Look up").click();
  await button(page, "Add step").click();
  await expect(row(page, "look_up")).toContainText("2 matched");
  const [bar, main] = await Promise.all([page.locator("header"), button(page, "Save this pipeline")].map((l) => l.evaluate((e) => getComputedStyle(e).backgroundColor)));
  expect(main).not.toBe(bar);
  await button(page, "Save this pipeline").click();
  await expect(details(page).getByRole("heading")).toHaveText("A new pipeline");
  const file = page.waitForEvent("download");
  await button(page, "Download the pipeline").click();
  const kept = await file;
  expect(kept.suggestedFilename()).toBe("lines.yaml");
  expect(readFileSync(await kept.path(), "utf8")).toContain('{ name: line_no, source_name: "Line No", type: int }');
  await expect(details(page).getByRole("status")).toContainText("Downloaded lines.yaml.");
  page.once("dialog", (d) => void d.accept());
  await button(page, "Leave").click();
  await expect(page.getByLabel("Pipeline")).toHaveValue("order_fulfillment.yaml");
  expect(problems).toEqual([]);
});

test("a file with an awkward name or content still gives a pipeline that runs", async ({ page, demo }) => {
  await open(page, demo);
  let ask = false;
  page.on("dialog", (d) => void d.accept());
  for (const [file, text, says] of [
    ["2024.csv", 'n\n1\n""\n2\n', "3 from _2024"],
    ["errors.csv", "name (a;b;c),v\nx,1\ny,2\n", "2 from errors"],
  ]) {
    if (ask) await button(page, "Leave").click();
    ask = true;
    await button(page, "New pipeline").click();
    await page.getByRole("dialog").locator("input[type=file]").setInputFiles({ name: file, mimeType: "text/csv", buffer: Buffer.from(text) });
    await expect(page.locator(".run")).toContainText(`Tested on every record: ${says}.`);
    await expect(row(page, "result")).toContainText(`${says[0]} would be written`);
  }
});

test("the demo tests a pipeline with shared steps and shows what is inside", async ({ page, demo }) => {
  await page.goto(`${demo}/?pipeline=customer_clean.yaml`);
  await expect(page.locator(".run")).toContainText("Tested on every record: 8 from people.");
  await expect(row(page, "cleaned_people")).toContainText("8 would be written");
  await row(page, "clean").locator(".stage-name").click();
  await button(page, "Look inside clean").click();
  await expect(page.locator(".inside")).toContainText("8");
});

test("fields say where they come from and what uses them", async ({ page, demo }) => {
  await open(page, demo);
  await button(page, "Fields").click();
  await expect(details(page).getByRole("row", { name: /^priority_level/ })).toContainText("normalize_fields");
  // Those that only pass by are one short list, and can be followed from there.
  const passing = details(page).getByRole("region", { name: "Fields that only pass by" });
  await expect(passing).toContainText("11 more pass by as they are");
  await expect(passing).toContainText("They come from normalize_fields and products, and the next step hands them on.");
  await expect(passing.getByRole("listitem")).toHaveCount(11);
  await passing.getByRole("button", { name: "product_name", exact: true }).click();
  // The one that is followed stays where it is, and so does the keyboard.
  await expect(passing.getByRole("button", { name: "product_name", exact: true })).toBeFocused();
  await expect(passing.getByRole("button", { name: "product_name", exact: true })).toHaveAttribute("aria-pressed", "true");
  await expect(details(page).getByRole("row", { name: /^is_high_value/ })).toContainText("orders.line_total >= $vars.high_value_threshold");
});

test("a field that a change makes is listed before it is tested", async ({ page, demo }) => {
  await open(page, demo);
  await page.route("**/demo/trial/start", (r) => r.fulfill({ status: 503 }));
  await row(page, "normalize_fields").locator(".stage-name").click();
  await typeInYaml(page, "emit quantity = orders.quantity", "\nemit twice = orders.quantity * 2");
  await button(page, "Fields").click();
  await expect(details(page).getByRole("row", { name: /^twice/ })).toContainText("orders.quantity * 2");
});

test("steps whose fields are not known say so", async ({ page, demo }) => {
  await page.goto(`${demo}/?pipeline=customer_clean.yaml`);
  await button(page, "Fields").click();
  const steps = page.locator(".steps > li .stage-name");
  await steps.first().click();
  await expect(details(page).getByRole("heading", { name: /^\d+ fields at / })).toBeVisible();
  await expect(details(page)).not.toContainText("0 fields");
  await steps.last().click();
  await expect(details(page).getByRole("heading", { name: /^The fields at .+ are not known$/ })).toBeVisible();
});

test("fields that a rule can change are not said to pass by", async ({ page, demo }) => {
  await page.goto(`${demo}/?pipeline=layout_benchmark_order_lifecycle.yaml`);
  await row(page, "synthesize_review_rows").locator(".stage-name").click();
  await button(page, "Fields").click();
  await expect(details(page).getByRole("row", { name: /^review_state/ })).toContainText("Kept, or changed by a rule");
  await expect(details(page).getByRole("region", { name: "Fields that only pass by" }).getByRole("button", { name: "review_state", exact: true })).toHaveCount(0);
  await row(page, "product_enriched").locator(".stage-name").click();
  await expect(details(page).getByRole("row", { name: /^review_state/ })).toContainText("synthesize_review_rows a rule can change it");
  // A merge takes the records of every branch.
  await row(page, "routed_orders").locator(".stage-name").click();
  await expect(details(page).getByRole("region", { name: "Fields that only pass by" })).toContainText(/They come from priority_work, \w+ and \w+/);
});

test("only the keyboard is needed", async ({ page, demo }) => {
  await open(page, demo);
  await row(page, "orders").locator(".stage-name").focus();
  await page.keyboard.press("ArrowDown");
  await page.keyboard.press("ArrowDown");
  await expect(row(page, "normalize_fields").locator(".stage-name")).toBeFocused();
  await expect(details(page)).toContainText("5 records at normalize_fields");
});

for (const scheme of ["light", "dark"] as const)
  for (const width of [1440, 390, 320])
    test(`no accessibility violations or sideways scrolling, ${scheme} ${width}`, async ({ page, demo }) => {
      await page.emulateMedia({ colorScheme: scheme });
      await page.setViewportSize({ width, height: 900 });
      await open(page, demo);
      const check = async (where: string) => {
        await accessible(page, where);
      };
      await check("steps and records");
      await page.getByRole("region", { name: "Journeys" }).getByRole("button", { name: /matched to fulfilled/ }).click();
      await expect(row(page, "orders")).toContainText("3 read, 2 others");
      await check("one journey");
      await button(page, /^Follow record/).first().click();
      await expect(row(page, "normalize_fields").locator(".made")).toContainText("line_total");
      await check("one record");
      await button(page, "Show all").click();
      await row(page, "product_lookup").locator(".stage-name").click();
      await button(page, "Fields").click();
      await check("fields");
      await details(page).getByRole("button", { name: "line_total", exact: true }).click();
      await check("the way of a field");
      await button(page, "Graph").click();
      await page.getByLabel("Fields on every step").check();
      await check("graph");
      await button(page, "Form").click();
      await page.getByRole("radio", { name: /Leave the record out/ }).check();
      await tested(page);
      await button(page, "Add a step after this one").click();
      await check("form");
      await button(page, "YAML").click();
      await check("yaml");
      await button(page, /^Review/).click();
      await expect(details(page).locator(".compared > tbody > tr", { hasText: "product_lookup" }).first()).toHaveText(/product_lookup.*54/);
      await check("changes");
      await button(page, "Steps").click();
      await check("steps of a draft");
      await row(page, "orders").locator(".stage-name").click();
      await button(page, "Form").click();
      const rows = ["order_id,order_date,quantity,unit_price,product_code,priority_level", "1,2024-01-01,1,2.5,PROD-A,low", "2,2024-01-01,many,2.5,PROD-A,low", "3,soon,2,2.5,PROD-A,low"];
      await row(page, "orders").locator("input[type=file]").setInputFiles({ name: "mine.csv", mimeType: "text/csv", buffer: Buffer.from(rows.join("\n")) });
      await expect(page.locator(".run")).toContainText("3 from orders");
      await button(page, "Rejected").click();
      await expect(details(page).getByRole("heading", { name: "2 errors" })).toBeVisible();
      await check("rejected");
    });

/** A checkout with two committed versions, served in local mode. */
async function workspace(use: (at: { url: string; token: string; file: string }) => Promise<void>, text = readFileSync(join(examples, "order_fulfillment.yaml"), "utf8"), first = text.replace("default: 500", "default: 900")) {
  const root = mkdtempSync(join(tmpdir(), "klinx-web-"));
  const checkout = join(root, "work");
  mkdirSync(checkout);
  const file = join(checkout, "orders.yaml");
  const git = (...args: string[]) =>
    execFileSync("git", ["-c", "user.name=Test", "-c", "user.email=test@example.invalid", "-c", "commit.gpgsign=false", "-C", checkout, ...args]);
  writeFileSync(file, first);
  git("init", "-q");
  git("add", "orders.yaml");
  git("commit", "-qm", "First version");
  writeFileSync(file, text);
  git("commit", "--allow-empty", "-qam", "Lower the threshold");
  cpSync("dist", join(root, "dist"), { recursive: true });
  const server = await serve(["--local-history", join(root, "dist"), "orders.yaml", checkout]);
  try {
    const path = server.lines.map((l) => /token file (.+)$/.exec(l)?.[1]).find(Boolean)!;
    await use({ url: server.url, token: readFileSync(path, "utf8").trim(), file });
  } finally {
    server.stop();
    rmSync(root, { recursive: true, force: true });
  }
}

async function signIn(page: Page, at: { url: string; token: string }) {
  await page.goto(at.url);
  await page.getByLabel(/^Token/).fill("wrong");
  await button(page, "Open").click();
  await expect(page.getByRole("alert")).toHaveText("That token was not accepted.");
  await page.getByLabel(/^Token/).fill(at.token);
  await button(page, "Open").click();
  await expect(page.locator(".steps > li").first()).toBeVisible();
}

test("a workspace saves the reviewed bytes and refuses to overwrite someone else's", async ({ page }) => {
  await workspace(async (at) => {
    await signIn(page, at);
    await expect(page.locator(".run")).toContainText("Choose a file to test orders with.");
    const before = readFileSync(at.file, "utf8");
    await button(page, "Form").click();
    await row(page, "product_lookup").locator(".stage-name").click();
    await page.getByRole("radio", { name: /Leave the record out/ }).check();
    await button(page, "Review 1 line and save").click();
    await button(page, "Save to the file").click();
    await expect(page.locator("header")).toContainText("Saved");
    const after = before.replace("on_miss: null_fields", "on_miss: skip");
    expect(readFileSync(at.file, "utf8")).toBe(after);
    // Saving keeps the place on screen and can still be undone.
    await expect(button(page, "Changes")).toHaveAttribute("aria-pressed", "true");
    await button(page, "Undo").click();
    await expect(page.locator("header")).toContainText("Unsaved draft");
    writeFileSync(at.file, `${after}# theirs\n`);
    await button(page, /^Review/).click();
    await button(page, "Save to the file").click();
    await expect(page.getByRole("alert")).toContainText("Someone else changed this file");
    expect(readFileSync(at.file, "utf8")).toBe(`${after}# theirs\n`);
    page.on("dialog", (d) => void d.accept());
    await button(page, "Open the newer version").click();
    await button(page, "YAML").click();
    await expect(page.locator("header")).toContainText("Saved");
  });
});

const orders = readFileSync(join(examples, "order_fulfillment.yaml"), "utf8");
for (const [form, text] of [
  ["an anchor on its own line", orders.replace(/^( *)- (?=type: source)/m, "$1- &first\n$1  ")],
  ["a tagged name", orders.replace(/^( *)name: product_lookup$/m, "$1name: !!str product_lookup")],
  ["a directive", `%YAML 1.2\n---\n${orders}`],
]) {
  test(`a file with ${form} is not called incomplete or empty`, async ({ page }) => {
    expect(text).not.toBe(orders);
    await workspace(async (at) => {
      await page.goto(at.url);
      await page.getByLabel(/^Token/).fill(at.token);
      await button(page, "Open").click();
      await expect(page.locator("main")).toContainText("Klinx cannot show this file as steps. Open YAML to read and change it.");
      await expect(page.locator(".run")).toContainText("This version cannot be tested here. It needs a file for");
      await expect(page.locator("body")).not.toContainText(/not complete|does not list any steps|steps below|Choose a file/);
      await button(page, "YAML").click();
      await expect(page.locator(".cm-content")).toContainText("order_fulfillment");
    }, text);
  });
}

test("a file without steps says so", async ({ page }) => {
  await workspace(async (at) => {
    await page.goto(at.url);
    await page.getByLabel(/^Token/).fill(at.token);
    await button(page, "Open").click();
    await expect(page.locator("main")).toContainText("This file does not list any steps yet.");
    await expect(page.locator(".run")).not.toContainText("steps below");
  }, "pipeline:\n  name: empty\n");
});

test("a session that ends keeps the draft on screen", async ({ page, context }) => {
  await workspace(async (at) => {
    await signIn(page, at);
    await button(page, "Form").click();
    await row(page, "product_lookup").locator(".stage-name").click();
    await page.getByRole("radio", { name: /Leave the record out/ }).check();
    await context.clearCookies();
    await button(page, /^Review/).click();
    await button(page, "Save to the file").click();
    await expect(page.getByRole("alert")).toContainText("your draft is still here");
    await expect(page.locator("header")).toContainText("Unsaved draft");
  });
});

test("an earlier version can be compared, tested and brought back", async ({ page }) => {
  await workspace(async (at) => {
    await signIn(page, at);
    await button(page, "Form").click();
    for (const stage of ["orders", "products"]) {
      await row(page, stage).locator(".stage-name").click();
      await row(page, stage).locator("input[type=file]").setInputFiles(join(examples, `data/${stage}.csv`));
      await expect(row(page, stage)).toContainText(`${stage}.csv`);
    }
    await tested(page);
    await button(page, "Changes").click();
    const pick = page.getByLabel("Compare with");
    await expect(pick.locator("option")).toHaveCount(3);
    await expect(pick.locator("option").nth(1)).toContainText(String(new Date().getFullYear()));
    await pick.selectOption({ index: 2 });
    await expect(details(page)).toContainText("What changed since that version");
    await expect(details(page).getByRole("region", { name: "Changed lines" })).toContainText("default: 900");
    await expect(details(page)).toContainText("Every step passes on the same records with this test data.");
    await button(page, "Go back to this version").click();
    await expect(page.locator("header")).toContainText("Unsaved draft");
    await button(page, "Save to the file").click();
    await expect(page.locator("header")).toContainText("Saved");
    expect(readFileSync(at.file, "utf8")).toContain("default: 900");
  });
});

test("going back to a version with other line endings keeps the file whole", async ({ page }) => {
  const unix = "pipeline:\n  name: small\nnodes:\n  - type: source\n    name: rows\n    config: { name: rows, type: csv, path: ./in.csv, schema: [{ name: a, type: string }] }\n  - type: sink\n    name: out\n    input: rows\n    config: { name: out, type: csv, path: ./out.csv }\n";
  const windows = unix.replaceAll("\n", "\r\n");
  for (const [now, before] of [[unix, windows], [windows, unix]])
    await workspace(async (at) => {
      await signIn(page, at);
      await button(page, "YAML").click();
      await button(page, "Changes").click();
      await page.getByLabel("Compare with").selectOption({ index: 2 });
      await button(page, "Go back to this version").click();
      await expect(page.locator("header")).toContainText("Unsaved draft");
      await button(page, "YAML").click();
      await expect(page.locator(".cm-line")).toHaveCount(unix.split("\n").length);
      await button(page, "Undo").click();
      await expect(page.locator(".cm-line")).toHaveCount(unix.split("\n").length);
      await page.locator(".cm-content").focus();
      await page.keyboard.press("Control+End");
      await page.keyboard.type("# x");
      await button(page, /^Review/).click();
      await button(page, "Save to the file").click();
      await expect(page.locator("header")).toContainText("Saved");
      expect(readFileSync(at.file, "utf8")).toBe(`${now}# x`);
    }, now, before);
});

test("a change to what an output writes is not reported as no change", async ({ page }) => {
  await workspace(async (at) => {
    await signIn(page, at);
    await button(page, "Form").click();
    for (const stage of ["orders", "products"]) {
      await row(page, stage).locator(".stage-name").click();
      await row(page, stage).locator("input[type=file]").setInputFiles(join(examples, `data/${stage}.csv`));
      await expect(row(page, stage)).toContainText(`${stage}.csv`);
    }
    await tested(page);
    const name = read(readFileSync(at.file, "utf8"))!.stages.find((s) => s.kind === "sink")!.name;
    await row(page, name).locator(".stage-name").click();
    await button(page, "Records").click();
    await expect(details(page)).toContainText("These are the records as they arrive.");
    await button(page, "Form").click();
    const writes = row(page, name).getByLabel("Fields it writes");
    await writes.selectOption((await writes.inputValue()) === "true" ? "false" : "true");
    await button(page, "Changes").click();
    await expect(details(page)).toContainText("Every step passes on the same records with this test data.");
    await expect(details(page)).toContainText(`What a real run writes can differ, because other fields or settings now apply to ${name}.`);
  });
});

test("an output says which fields its file gets, also after a step that sets none", async ({ page }) => {
  const text = `pipeline: { name: people }
nodes:
  - type: source
    name: people
    config: { name: people, type: csv, path: ./people.csv, schema: [{ name: id, type: string }, { name: secret, type: string }] }
  - type: transform
    name: public
    input: people
    config:
      cxl: |
        emit id = id
  - type: sink
    name: out
    input: public
    config: { name: out, type: csv, path: ./out.csv, include_unmapped: false }
`;
  await workspace(async (at) => {
    await signIn(page, at);
    await button(page, "Form").click();
    await row(page, "out").locator(".stage-name").click();
    await expect(page.getByText("The file gets only id, from public.")).toBeVisible();
    await row(page, "public").locator(".stage-name").click();
    await button(page, "Add a step after this one").click();
    const panel = page.getByRole("region", { name: "New step" });
    await panel.getByRole("button", { name: "Keep some records", exact: true }).click();
    await page.getByLabel(/^Value/).last().fill("7");
    const name = await panel.getByLabel("Step name").inputValue();
    await button(page, "Add step").click();
    await row(page, "out").locator(".stage-name").click();
    await expect(page.getByText(`${name} sets no field, so the file gets every field that arrives.`)).toBeVisible();
    // Said before any test, because the records of a test do not show it.
    await button(page, "Changes").click();
    await expect(details(page)).toContainText("What a real run writes can differ, because other fields or settings now apply to out.");
  }, text, text);
});

test("runs on different files are never compared", async ({ page }) => {
  const saved = `pipeline: { name: shares }
error_handling: { strategy: continue }
nodes:
  - type: source
    name: items
    config: { name: items, type: csv, path: ./items.csv, dlq_granularity: document, schema: [{ name: g, type: string }, { name: v, type: int }] }
  - type: transform
    name: calc
    input: items
    config:
      cxl: |
        emit w = 10 / v
  - type: sink
    name: out
    input: calc
    config: { name: out, type: csv, path: ./out.csv }
`;
  await workspace(async (at) => {
    await signIn(page, at);
    await button(page, "Form").click();
    await row(page, "items").locator(".stage-name").click();
    const choose = (rows: string[]) =>
      row(page, "items").locator("input[type=file]").setInputFiles({ name: "items.csv", mimeType: "text/csv", buffer: Buffer.from(["g,v", ...rows, ""].join("\n")) });
    await choose(["a,1", "b,2"]);
    await tested(page);
    await button(page, "YAML").click();
    await page.locator(".cm-content").getByText("emit w = 10 / v").click();
    await page.keyboard.press("Home");
    await page.keyboard.type("filter v != 0\n");
    await button(page, "Changes").click();
    await expect(details(page)).toContainText("Every step passes on the same records with this test data.");
    // The saved version cannot be counted on this file, and the draft can.
    await button(page, "Steps").click();
    await row(page, "items").locator(".stage-name").click();
    await button(page, "Form").click();
    await choose(["a,1", "b,2", "c,3", "d,0", "e,5", "f,6"]);
    await expect(row(page, "out")).toContainText("5 would be written");
    await button(page, "Changes").click();
    await expect(details(page)).toContainText("The effect on records is known once both versions can be tested on the files you chose.");
    await expect(details(page).locator(".compared")).toHaveCount(0);
  }, saved, saved);
});

test("a reply that is cut short does not lose the page or the draft", async ({ page }) => {
  await workspace(async (at) => {
    await signIn(page, at);
    await button(page, "YAML").click();
    await page.route("**/api/v1/compile", (route) => route.fulfill({ status: 200, contentType: "application/json", body: '{"result":{"diag' }));
    await page.locator(".cm-content").focus();
    await page.keyboard.press("Control+End");
    const reply = page.waitForEvent("requestfinished", (r) => r.url().endsWith("/compile"));
    await page.keyboard.type("# checked");
    await reply;
    await button(page, "Form").click();
    await expect(page.locator("header")).toContainText("Unsaved draft");
    await expect(button(page, "Review 1 line and save")).toBeEnabled();
  });
});

test("a linked repository commits and pushes in separate steps", async ({ page }) => {
  await workspace(async (at) => {
    const first = "a".repeat(40);
    const second = "b".repeat(40);
    const sent: [string, Record<string, unknown>][] = [];
    const diff = "diff --git a/orders.yaml b/orders.yaml\n--- a/orders.yaml\n+++ b/orders.yaml\n@@ -1,3 +1,3 @@\n pipeline:\n---- old\n+++ new\n\n";
    let state = { branch: "main", head: first, ahead: 0, diff, pending_diff: "", feature_branch: false, can_commit: false, can_publish: false };
    // The server's own tests cover the provider. This stands in for it.
    await page.route("**/api/v1/open", async (route) => {
      const response = await route.fetch();
      if (!response.ok()) return route.fulfill({ response });
      await route.fulfill({ json: { ...(await response.json()), history: false, repository: "team/pipelines", git_ref: { branch: state.branch, head: state.head } } });
    });
    await page.route("**/api/v1/git/*", async (route) => {
      const action = route.request().url().split("/").at(-1)!;
      const body = route.request().postDataJSON();
      if (action !== "status") {
        expect(body).toMatchObject({ branch: state.branch, head: state.head });
        expect(body.hash).toMatch(/^[0-9a-f]{64}$/);
      }
      sent.push([action, body]);
      if (action === "branch") state = { ...state, branch: body.name, feature_branch: true, can_commit: true };
      if (action === "commit") state = { ...state, head: second, ahead: 1, diff: "", pending_diff: "-old\n+new\n", can_commit: false, can_publish: true };
      if (action === "push") state = { ...state, ahead: 0, pending_diff: "", can_publish: false };
      await route.fulfill({
        json: {
          ...state,
          repository: "team/pipelines",
          hash: body.hash ?? "",
          staged: false,
          push_access: true,
          github_compare_base: action === "push" ? "main" : null,
          incoming: action === "fetch" ? { target: second, ahead: 0, behind: 0, state: "current" } : null,
        },
      });
    });
    await signIn(page, at);
    await button(page, "Changes").click();
    const git = page.getByRole("region", { name: "Git" });
    await expect(git).toContainText("Changes are not committed straight to main.");
    await expect(button(page, "Commit")).toHaveCount(0);
    const patch = git.locator(".patch").first();
    expect(await patch.textContent()).toBe(diff);
    expect(await patch.locator(".gone").allTextContents()).toEqual(["---- old\n"]);
    expect(await patch.locator(".came").allTextContents()).toEqual(["+++ new\n"]);
    await git.getByLabel("New branch name").fill("fix/threshold");
    await button(page, "Create branch").click();
    await git.getByLabel("Commit message").fill("Lower the threshold");
    await button(page, "Commit").click();
    await expect(git).toContainText("Committed. It is not pushed yet.");
    await button(page, "Push 1 commit").click();
    await expect(git).toContainText("Pushed 1 commit to team/pipelines.");
    await expect(git.getByRole("link")).toHaveAttribute("href", "https://github.com/team/pipelines/compare/main...fix/threshold");
    await button(page, "Check for new commits").click();
    await expect(git).toContainText("Nothing new on this branch.");
    expect(sent.map(([a]) => a).filter((a) => a !== "status")).toEqual(["branch", "commit", "push", "fetch"]);
    expect(sent.find(([a]) => a === "commit")![1].message).toBe("Lower the threshold");
  });
});

test("a repository is opened after its account is approved", async ({ page }) => {
  await workspace(async (at) => {
    const link_id = "c".repeat(32);
    let state = "unlinked";
    let request: unknown;
    await page.route("**/api/v1/open", async (route) => {
      const response = await route.fetch();
      await (response.ok() ? route.fulfill({ json: { ...(await response.json()), github: true, clone: true } }) : route.fulfill({ response }));
    });
    await page.route("**/api/v1/github/*", (route) => {
      const action = route.request().url().split("/").at(-1)!;
      if (action === "start") state = "pending";
      if (action === "checkout") request = route.request().postDataJSON();
      const json =
        action === "start"
          ? { url: "https://github.com/login/oauth/authorize?x=1", link_id }
          : action === "repos"
            ? { repositories: [{ id: "7", name: "team/pipelines", private: true, push: true }], more: false, link_id }
            : action === "checkout"
              ? {}
              : state === "unlinked"
                ? { state }
                : { state, link_id, login: "someone" };
      return route.fulfill({ json });
    });
    await signIn(page, at);
    await button(page, "Open from a repository").click();
    await button(page, "Connect GitHub").click();
    await expect(page.getByRole("link", { name: "Approve on GitHub" })).toHaveAttribute("href", /^https:\/\/github\.com\/login/);
    state = "linked";
    await expect(page.getByRole("dialog")).toContainText("Connected as someone");
    await page.getByRole("combobox", { name: /^Repository/ }).selectOption({ label: "team/pipelines" });
    await page.getByLabel("Pipeline file").fill("daily.yaml");
    await page.getByRole("dialog").getByRole("button", { name: "Open", exact: true }).click();
    await expect(page.getByRole("dialog")).toHaveCount(0);
    expect(request).toMatchObject({ link_id, repository: { name: "team/pipelines", id: "7" }, path: "daily.yaml", workspace_folder: null });
    // The pipeline opens again after this. Ending before it does would fail.
    await page.unrouteAll({ behavior: "wait" });
  });
});

// Nothing here has an order, a product or any field that names one record.
const readings = `pipeline:
  name: readings
nodes:
  - type: source
    name: sensors
    config:
      name: sensors
      type: csv
      path: ./sensors.csv
      options:
        has_header: true
      schema:
        - { name: room, type: string }
        - { name: celsius, type: float }
  - type: transform
    name: too_warm
    input: sensors
    config:
      cxl: |
        filter celsius > 25.0
  - type: aggregate
    name: by_room
    input: too_warm
    config:
      group_by: [room]
      cxl: |
        emit hottest = max(celsius)
  - type: sink
    name: alerts
    input: by_room
    config:
      name: alerts
      type: csv
      path: ./alerts.csv
`;
test("a pipeline about something else reads in its own words", async ({ page }) => {
  await workspace(async (at) => {
    await signIn(page, at);
    await button(page, "Choose a file").first().click();
    const rows = ["room,celsius", "attic,31.5", "attic,31.5", "cellar,12.0", "attic,28.0", "hall,26.0"];
    await row(page, "sensors").locator("input[type=file]").setInputFiles({ name: "sensors.csv", mimeType: "text/csv", buffer: Buffer.from(rows.join("\n")) });
    await tested(page);
    await expect(row(page, "too_warm")).toContainText("4 passed");
    await expect(row(page, "too_warm")).toContainText("1 left out by the filter");
    await expect(row(page, "by_room")).toContainText("2 groups");
    await expect(row(page, "by_room")).toContainText("4 records came in. 2 rows go on, one for each group.");
    await row(page, "by_room").locator(".stage-name").click();
    await button(page, "Records").click();
    await button(page, "Follow group 1").click();
    await expect(details(page)).toContainText("Made from 3 records.");
    await expect(row(page, "sensors")).toContainText("3 read, 2 others");
    for (const part of [".run", "main", ".journeys"]) await expect(page.locator(part)).not.toContainText(/order|product/i);
  }, readings);
});

for (const [pipeline, stage, says] of [
  ["long_field_support.yaml", "enriched", /matched/],
  ["multi_source_session.yaml", "user_sessions", /groups/],
  ["tumbling_clicks.yaml", "hourly_clicks", /groups/],
  ["layout_benchmark_order_lifecycle.yaml", "routed_orders", /5 passed/],
  ["purchase_orders.yaml", "purchase_orders", /4 read/],
  ["shipments.yaml", "heavy", /1 left out by the filter/],
  ["consignments.yaml", "checked", /3 left out by the filter/],
  ["accounts.yaml", "active", /1 left out by the filter/],
  ["payments.yaml", "by_type", /3 to paid.*2 to notes/s],
  ["till.yaml", "sales", /2 left out by the filter/],
  ["weekly_pay.yaml", "regular_pay", /8 would be written.*11 held back/s],
  ["audit_join.yaml", "orders", /read/],
] as const)
  test(`every record is accounted for in ${pipeline}`, async ({ page, demo }) => {
    const problems = await open(page, demo, pipeline);
    await expect(row(page, stage)).toContainText(says);
    expect(problems).toEqual([]);
  });

const typeInYaml = async (page: Page, find: string, add: string) => {
  await button(page, "YAML").click();
  await page.locator(".cm-line", { hasText: find }).first().click();
  await page.keyboard.press("End");
  await page.keyboard.type(add);
};

test("a search the server refuses is explained and not repeated", async ({ page, demo }) => {
  await open(page, demo);
  let runs = 0;
  page.on("request", (r) => void (r.url().endsWith("trial/start") && runs++));
  await page.getByLabel("Comparison").selectOption("above");
  for (const value of ["0x1", "Infinity", "1_0"]) {
    await page.getByLabel("Value to find").fill(value);
    await button(page, "Find").click();
    await expect(page.getByRole("alert")).toHaveText("Enter a number to compare with.");
  }
  await page.route("**/demo/trial/ask", (r) => (r.request().postDataJSON().only.length ? r.fulfill({ status: 400, json: {} }) : r.continue()));
  await page.getByLabel("Value to find").fill("1");
  await button(page, "Find").click();
  await expect(page.getByRole("alert")).toContainText("That could not be shown.");
  await expect(button(page, "Show all")).toHaveCount(0);
  await page.waitForTimeout(800);
  expect(runs).toBe(0);
});

test("a record its source cannot read is shown with its value", async ({ page, demo }) => {
  await open(page, demo);
  await button(page, "Form").click();
  await row(page, "orders").locator(".stage-name").click();
  const rows = ["order_id,order_date,quantity,unit_price,product_code,priority_level", "1,2024-01-01,1,2.5,PROD-A,low", "2,2024-01-01,many,2.5,PROD-A,low"];
  const file = (name: string, text: string) => ({ name, mimeType: "text/csv", buffer: Buffer.from(text) });
  await row(page, "orders").locator("input[type=file]").setInputFiles(file("mine.csv", rows.join("\n")));
  await expect(page.locator(".run")).toContainText("2 from orders");
  await expect(row(page, "orders")).toContainText("1 stopped: quantity could not be converted");
  await button(page, "Records").click();
  await expect(details(page)).toContainText("many");
  await button(page, "Form").click();
  // A file that could not be tested is never given the last file's counts.
  await page.route("**/demo/trial/start", (r) => r.fulfill({ json: { refused: "limit" } }));
  await row(page, "orders").locator("input[type=file]").setInputFiles(file("big.csv", rows[0]));
  await expect(page.locator(".run")).toContainText("more time or memory");
  await expect(row(page, "orders")).toContainText("big.csv");
  await expect(row(page, "orders")).not.toContainText("big.csv, 2");
});

test("a server without test runs shows the pipeline and offers no test", async ({ page, demo }) => {
  let started = false;
  await page.route("**/demo/trial/start", (r) => ((started = true), r.abort()));
  await page.route("**/demo/examples", async (r) => {
    const reply = await r.fetch();
    const all = (await reply.json()) as { tests: boolean }[];
    expect(all.every((e) => e.tests)).toBe(true);
    await r.fulfill({ json: all.map((e) => ({ ...e, tests: false })) });
  });
  await page.goto(demo);
  await expect(page.getByText("Records are not shown.")).toBeVisible();
  await expect(page.getByText("The test did not run")).toHaveCount(0);
  await expect(page.getByRole("button", { name: "Test again" })).toHaveCount(0);
  expect(started).toBe(false);
});

test("a step that reads the count of its source is named", async ({ page, demo }) => {
  await page.route("**/demo/trial/start", (r) => r.fulfill({ json: { refused: { source_count: "tally" } } }));
  await page.goto(demo);
  await expect(page.getByText("tally uses $source.count.")).toBeVisible();
});

test("a step whose config has another name is named", async ({ page, demo }) => {
  await open(page, demo);
  await row(page, "orders").locator(".stage-name").click();
  await button(page, "YAML").click();
  const line = page.locator(".cm-line", { hasText: /name: orders$/ }).nth(1);
  await line.click();
  await page.keyboard.press("End");
  await page.keyboard.type("_2");
  await expect(page.locator(".run")).toContainText("has another name in its config.");
  await expect(page.locator(".run")).toContainText("Give it the same name in both places.");
});

test("a look-up in several inputs says what happens to a record that misses one", async ({ page }) => {
  const source = (name: string, fields: string[]) =>
    `  - type: source\n    name: ${name}\n    config:\n      name: ${name}\n      type: csv\n      path: ./${name}.csv\n      schema:\n${fields.map((f) => `        - { name: ${f}, type: string }\n`).join("")}`;
  const text = `pipeline:
  name: trips
nodes:
${source("trips", ["id", "driver", "depot"])}${source("drivers", ["driver", "name"])}${source("depots", ["depot", "town"])}  - type: combine
    name: full
    input: { t: trips, d: drivers, p: depots }
    config:
      where: "t.driver == d.driver and t.depot == p.depot"
      match: first
      on_miss: null_fields
      cxl: |
        emit id = t.id
        emit name = d.name
        emit town = p.town
      propagate_ck: driver
  - type: sink
    name: report
    input: full
    config:
      name: report
      type: csv
      path: ./report.csv
`;
  await workspace(async (at) => {
    await signIn(page, at);
    await button(page, "Form").click();
    const file = async (name: string, data: string) => {
      await row(page, name).locator(".stage-name").click();
      await row(page, name).locator("input[type=file]").setInputFiles({ name: `${name}.csv`, mimeType: "text/csv", buffer: Buffer.from(data) });
    };
    await file("trips", "id,driver,depot\n1,a,x\n2,a,-\n3,-,x\n");
    await file("drivers", "driver,name\na,Ann\n");
    await file("depots", "depot,town\nx,Hull\n");
    await tested(page);
    await expect(row(page, "full")).toContainText("2 passed");
    await expect(row(page, "full")).toContainText("1 left out, no match");
    await expect(page.locator("body")).not.toContainText(/no match found|without the looked-up values/);
    await row(page, "full").locator(".stage-name").click();
    await expect(page.getByText("The fields of the last look-up stay empty. A record that finds nothing in an earlier look-up is always left out.")).toBeVisible();
  }, text, `${text}# first\n`);
});

test("conditions on looked-up records do not claim that nothing matched", async ({ page, demo }) => {
  await open(page, demo);
  await row(page, "products").locator(".stage-name").click();
  await button(page, "Follow record 1").click();
  await expect(row(page, "products")).toContainText("1 read, 1 other");
  await expect(row(page, "product_lookup")).toContainText("Records cannot be followed here from these conditions.");
  // Its only number opens the step with all records shown.
  await row(page, "products").locator(".counts").getByRole("button", { name: /read/ }).click();
  await expect(page.getByRole("group", { name: "Chosen records" })).toHaveCount(0);
  await expect(row(page, "products").getByRole("region", { name: "Details" })).toBeVisible();
});

test("a save whose reply is lost is checked against the file", async ({ page }) => {
  await workspace(async (at) => {
    await signIn(page, at);
    await typeInYaml(page, "name: order_fulfillment", " # mine");
    let lose = true;
    await page.route("**/api/v1/save", async (r) => {
      if (lose) await r.fetch();
      await r.abort();
    });
    await button(page, /^Review/).click();
    await button(page, "Save to the file").click();
    await expect(page.locator("header")).toContainText("Saved");
    expect(readFileSync(at.file, "utf8")).toContain("# mine");
    // These answer after the file is written, without saying so.
    for (const [mark, answer] of [[" cut", { status: 200, body: '{"ha' }], [" gone", { status: 502, body: "" }]] as const) {
      await page.unroute("**/api/v1/save");
      await page.route("**/api/v1/save", async (r) => {
        await r.fetch();
        await r.fulfill(answer);
      });
      await typeInYaml(page, "name: order_fulfillment", mark);
      await button(page, /^Review/).click();
      await button(page, "Save to the file").click();
      await expect(page.locator("header .status")).toHaveText("Saved");
      expect(readFileSync(at.file, "utf8")).toContain(mark);
    }
    await page.unroute("**/api/v1/save");
    await page.route("**/api/v1/save", (r) => r.abort());
    // This one never reached the server.
    lose = false;
    await typeInYaml(page, "name: order_fulfillment", " again");
    await button(page, /^Review/).click();
    await button(page, "Save to the file").click();
    await expect(page.getByRole("alert")).toContainText("Nothing was saved.");
    await page.route("**/api/v1/open", (r) => r.abort());
    await button(page, "Save to the file").click();
    await expect(page.getByRole("alert")).toContainText("may or may not have been saved");
    await expect(page.locator("header")).toContainText("Unsaved draft");
  });
});

test("a failed list of pipelines does not close the open one", async ({ page }) => {
  await workspace(async (at) => {
    let answer = () => {};
    const waiting = new Promise<void>((done) => (answer = done));
    await page.route("**/api/v1/pipelines", async (r) => {
      await waiting;
      await r.fulfill({ status: 503, json: {} });
    });
    await page.route("**/api/v1/open", async (r) => {
      const response = await r.fetch();
      if (!response.ok()) return r.fulfill({ response });
      await r.fulfill({ json: { ...(await response.json()), browse: true } });
    });
    await signIn(page, at);
    await typeInYaml(page, "name: order_fulfillment", " # mine");
    answer();
    await expect(page.getByRole("alert")).toContainText("The other pipelines could not be listed.");
    await expect(page.locator(".yaml")).toContainText("# mine");
  });
});

test("pasted lines take the line endings of the file", async ({ page }) => {
  const text = readFileSync(join(examples, "order_fulfillment.yaml"), "utf8").replaceAll("\n", "\r\n");
  await workspace(async (at) => {
    await signIn(page, at);
    await typeInYaml(page, "name: order_fulfillment", "");
    await page.locator(".cm-content").evaluate((el) => {
      const data = new DataTransfer();
      data.setData("text/plain", "\n  # one\n  # two");
      el.dispatchEvent(new ClipboardEvent("paste", { clipboardData: data, bubbles: true, cancelable: true }));
    });
    await expect(page.locator(".cm-line", { hasText: "# two" })).toHaveText("  # two");
    await button(page, /^Review/).click();
    await button(page, "Save to the file").click();
    await expect(page.locator("header")).toContainText("Saved");
    const written = readFileSync(at.file, "utf8");
    expect(written).toContain("\r\n  # one\r\n  # two\r\n");
    expect(written.replace("  # one\r\n  # two\r\n", "")).toBe(text);
  }, text);
});

test("a commit that fails keeps its message, and refusals give the reason", async ({ page }) => {
  await workspace(async (at) => {
    let state: Record<string, unknown> = { feature_branch: true, can_commit: true, can_publish: false, staged: false, ahead: 0, diff: "-a\n+b\n" };
    await page.route("**/api/v1/open", async (route) => {
      const response = await route.fetch();
      if (!response.ok()) return route.fulfill({ response });
      await route.fulfill({ json: { ...(await response.json()), tests: undefined, repository: "team/pipelines", git_ref: { branch: "fix", head: "a".repeat(40) } } });
    });
    await page.route("**/api/v1/git/*", (route) =>
      route.request().url().endsWith("/commit")
        ? route.fulfill({ status: 503, json: {} })
        : route.fulfill({ json: { branch: "fix", head: "a".repeat(40), repository: "team/pipelines", hash: "", pending_diff: "", push_access: true, ...state } }),
    );
    await signIn(page, at);
    await expect(page.locator(".run")).toContainText("Test runs are not available for this pipeline here.");
    await button(page, "Changes").click();
    const git = page.getByRole("region", { name: "Git" });
    await git.getByLabel("Commit message").fill("Lower the threshold");
    await button(page, "Commit").click();
    await expect(git.getByRole("alert")).toContainText("The server is busy.");
    await expect(git.getByLabel("Commit message")).toHaveValue("Lower the threshold");
    const again = git.getByRole("button", { name: "Check again" });
    state = { ...state, can_commit: false };
    await again.click();
    await expect(git).toContainText("This file cannot be committed here.");
    await expect(git).not.toContainText("straight to fix");
    state = { ...state, staged: true, index_edit: null, ahead: 2 };
    await page.getByRole("button", { name: "Check for new commits" }).click();
    await expect(git).toContainText("Unstage it in a Git client");
    await expect(git).toContainText("These commits cannot be pushed from here");
  });
});

test("unfinished uploads take places, and a refused one is told so", async () => {
  const server = await serve(["--demo", "dist"]);
  const at = new URL(server.url);
  const body = (size: number) => JSON.stringify({ document: { workspace: "demo", path: "none.yaml" }, text: "x".repeat(size), inputs: {} });
  const headers = { "content-type": "application/json", "x-klinx": "1", origin: server.url };
  const send = async (size: number) => (await fetch(`${server.url}/api/v1/demo/trial/start`, { method: "POST", headers, body: body(size) })).status;
  const open = Array.from({ length: 10 }, () => connect(Number(at.port), at.hostname));
  for (const socket of open)
    socket.write(`POST /api/v1/demo/trial/start HTTP/1.1\r\nHost: ${at.host}\r\nOrigin: ${server.url}\r\nX-Klinx: 1\r\nContent-Type: application/json\r\nContent-Length: 60000000\r\n\r\n{`);
  await expect.poll(() => send(10)).toBe(503);
  // A large one is read to its end, so its sender sees the answer.
  for (let i = 0; i < 5; i++) expect(await send(20_000_000)).toBe(503);
  for (const socket of open) socket.destroy();
  await expect.poll(() => send(10)).toBe(200);
  server.stop();
});

test("a test waits for its turn, and one that failed is not repeated", async ({ page }) => {
  const server = await serve(["--demo", "dist"]);
  let kind = "busy";
  let asked = 0;
  await page.route("**/api/v1/demo/trial/start", (route) =>
    ++asked > 3 ? route.continue() : route.fulfill({ status: 503, json: { kind } }));
  await page.goto(server.url);
  await expect(page.locator(".run")).toContainText("Tested on every record");
  expect(asked).toBe(4);
  kind = "unavailable";
  asked = 0;
  await page.reload();
  await expect(page.locator(".run")).toContainText("The server is busy.");
  await page.waitForTimeout(1200);
  expect(asked).toBe(1);
  server.stop();
});

test("a request that an update of the demo cuts off is sent again", async ({ page }) => {
  const server = await serve(["--demo", "dist"]);
  const asked: string[] = [];
  await page.route("**/api/v1/demo/**", (route) => {
    const path = new URL(route.request().url()).pathname;
    asked.push(path);
    const times = asked.filter((p) => p === path).length;
    return times > 2 ? route.continue() : times === 2 ? route.fulfill({ status: 502, body: "Bad gateway" }) : route.abort("connectionreset");
  });
  await page.goto(server.url);
  await expect(page.locator(".run")).toContainText("Tested on every record");
  for (const path of ["examples", "compile", "trial/start"]) expect(asked.filter((p) => p.endsWith(path)).length, path).toBeGreaterThanOrEqual(3);
  server.stop();
});

/** Parcels, where one bad scan rejects every scan of its parcel. */
const parcels = `pipeline:
  name: parcels
error_handling: { strategy: continue, dlq: { path: ./errors.csv } }
nodes:
  - type: source
    name: scans
    config:
      name: scans
      type: csv
      path: ./scans.csv
      options: { has_header: true }
      correlation_key: parcel
      schema:
        - { name: parcel, type: string }
        - { name: at, type: string }
  - type: transform
    name: dated
    input: scans
    config:
      cxl: |
        emit day = at.to_date("%Y-%m-%d")
  - type: sink
    name: out
    input: dated
    config: { name: out, type: csv, path: ./out.csv }
`;
test("a run that would fail says so beside its errors", async ({ page }) => {
  await workspace(async (at) => {
    await signIn(page, at);
    await button(page, "Choose a file").first().click();
    const bad = Array.from({ length: 60 }, (_, i) => `${i},later`);
    await row(page, "scans").locator("input[type=file]").setInputFiles({ name: "scans.csv", mimeType: "text/csv", buffer: Buffer.from(["parcel,at", ...bad].join("\n")) });
    await expect(page.locator(".run")).toContainText("This run would fail.");
    await button(page, "See the rejected records").click();
    const view = details(page);
    await expect(view.getByRole("heading", { name: "60 errors" })).toBeVisible();
    await expect(view).toContainText("This run would fail, so it would finish no output and no errors file.");
    await expect(view).not.toContainText("A real run would list");
    await button(page, "Next").click();
    await expect(view).toContainText("51 to 60 of 60");
    await expect(view.getByRole("region", { name: "Records with errors" }).getByRole("row")).toHaveCount(11);
  }, parcels.replace("path: ./errors.csv", "path: ./errors.csv, max_rate: 0.1, min_records: 1"));
});

test("a pipeline that cannot be tested says which step stops it, and why", async ({ page }) => {
  await workspace(async (at) => {
    await signIn(page, at);
    await expect(page.locator(".run")).toContainText("scans uses a path that a test cannot.");
  }, parcels.replace("path: ./scans.csv", "path: ../scans.csv"));
});

test("a pipeline that reads from a drive is checked and tested like any other", async ({ page }) => {
  await workspace(async (at) => {
    await signIn(page, at);
    await row(page, "scans").locator(".stage-name").click();
    await button(page, "Form").click();
    await page.locator(".form input[type=file]").setInputFiles([{ name: "may_1.csv", mimeType: "text/csv", buffer: Buffer.from("parcel,at\nA,2026-05-01\n") }]);
    await tested(page);
    await expect(row(page, "out")).toContainText("1 would be written");
    await expect(page.locator("body")).not.toContainText("klinx_tap");
    await expect(page.locator("body")).not.toContainText("cannot be checked here");
    await row(page, "out").locator(".stage-name").click();
    await expect(page.locator(".form")).toContainText("only when started with --allow-absolute-paths");
  }, parcels.replace("path: ./scans.csv", "glob: /mnt/share/in/may_*.csv").replace("path: ./out.csv", "path: /mnt/share/done/out.csv"));
});

test("a source that finds its files by a pattern is tested with several", async ({ page }) => {
  await workspace(async (at) => {
    await signIn(page, at);
    await expect(page.locator(".run")).toContainText("Choose a file to test scans with.");
    await row(page, "scans").locator(".stage-name").click();
    await button(page, "Form").click();
    const form = page.locator(".form");
    const folder = form.getByRole("textbox", { name: "Real runs look in" });
    const names = form.getByRole("textbox", { name: "For files like" });
    await expect(folder).toHaveValue("./in");
    await expect(names).toHaveValue("may_*.csv");
    const send = (names: string[]) =>
      form.locator("input[type=file]").setInputFiles(names.map((name, i) => ({ name, mimeType: "text/csv", buffer: Buffer.from(`parcel,at\nP${i},2026-05-01\n`) })));
    await send(["june_1.csv"]);
    await expect(page.locator(".run")).toContainText("scans would not read any of these files.");
    await send(["may_2.csv", "may_1.csv", "june_1.csv"]);
    await expect(page.locator(".run")).toContainText("2 from scans");
    await expect(form).toContainText("3 files, 2 records");
    await expect(form.locator(".files li")).toHaveText(["in/may_1.csv", "in/may_2.csv"]);
    await expect(form).toContainText("it does not fit the settings of this source: june_1.csv.");
    await expect(page.locator(".run")).not.toContainText("is a guess");
    await names.fill("in/may_*.csv");
    await names.press("Enter");
    await expect(form).toContainText("Only the name of the files.");
    await names.fill("june_*.csv");
    await names.press("Enter");
    await expect(page.locator(".run")).toContainText("1 from scans");
    await names.fill("may_*.csv");
    await names.press("Enter");
    await folder.fill("/mnt/share/in/");
    await folder.press("Enter");
    await expect(folder).toHaveValue("/mnt/share/in");
    await expect(form.locator(".files li")).toHaveText(["/mnt/share/in/may_1.csv", "/mnt/share/in/may_2.csv"]);
    await folder.fill("Z:\\in\\");
    await folder.press("Enter");
    await expect(folder).toHaveValue("Z:\\in");
    await expect(names).toHaveValue("may_*.csv");
    await expect(form.locator(".files li")).toHaveText(["Z:\\in\\may_1.csv", "Z:\\in\\may_2.csv"]);
    // In a pattern, a bracket would stand for some characters.
    await folder.fill("Z:\\in [new]");
    await folder.press("Enter");
    await expect(folder).toHaveValue("Z:\\in [new]");
    await expect(names).toHaveValue("may_*.csv");
    await expect(form.locator(".files li")).toHaveText(["Z:\\in [new]\\may_1.csv", "Z:\\in [new]\\may_2.csv"]);
    await names.fill("may_?.csv");
    await names.press("Enter");
    await expect(folder).toHaveValue("Z:\\in [new]");
    await names.fill("may_*.csv");
    await names.press("Enter");
    await expect(page.locator(".run")).not.toContainText("is a guess");
    await folder.fill("/mnt/share/in");
    await folder.press("Enter");
    await expect(page.locator(".run")).not.toContainText("is a guess");
    await folder.fill("./*");
    await folder.press("Enter");
    await expect(form.getByRole("textbox", { name: "Real runs read files like" })).toHaveValue("./*/may_*.csv");
    await expect(form.locator(".files li")).toHaveText(["x/may_1.csv", "x/may_2.csv"]);
    await expect(page.locator(".run")).toContainText("The folder of the files of scans is a guess.");
    await expect(form).toContainText("this one is a guess.");
  }, parcels.replace("path: ./scans.csv", "glob: ./in/may_*.csv"));
});

test("a regular expression says how a real run has to be started", async ({ page }) => {
  await workspace(async (at) => {
    await signIn(page, at);
    await row(page, "scans").locator(".stage-name").click();
    await button(page, "Form").click();
    const form = page.locator(".form");
    await form.locator("input[type=file]").setInputFiles({ name: "may_1.csv", mimeType: "text/csv", buffer: Buffer.from("parcel,at\nP1,2026-05-01\n") });
    await expect(page.locator(".run")).toContainText("A real run can read other files for scans. The form of that step says why.");
    await expect(form).toContainText("Started as name.yaml, a real run finds no files and stops.");
    await expect(form).not.toContainText("exclude");
    await expect(form).toContainText("only in the folder of the pipeline and the folders in it.");
    const pattern = form.getByRole("textbox", { name: "Real runs read files that match" });
    await pattern.fill("Z:/in/may_[0-9]+\\.csv");
    await pattern.press("Enter");
    await expect(page.locator(".run")).toContainText("scans would find no files. Its regular expression names a folder on a drive");
  }, parcels.replace("path: ./scans.csv", "regex: 'in/may_[0-9]+\\.csv'"));
});

test("a test says when a run that starts elsewhere would read other files", async ({ page }) => {
  await workspace(async (at) => {
    await signIn(page, at);
    await row(page, "scans").locator(".stage-name").click();
    await button(page, "Form").click();
    const form = page.locator(".form");
    await form.locator("input[type=file]").setInputFiles(["may_1.csv", "may_2.csv"].map((name, i) => ({ name, mimeType: "text/csv", buffer: Buffer.from(`parcel,at\nP${i},2026-05-01\n`) })));
    await expect(form.locator(".files li")).toHaveText(["in/may_2.csv"]);
    await expect(form).toContainText("This is for a run that is started in the folder of the pipeline.");
    await expect(page.locator(".run")).toContainText("A real run can read other files for scans. The form of that step says why.");
  }, parcels.replace("path: ./scans.csv", "glob: ./in/may_*.csv\n      exclude: ['in/may_1*']"));
});

test("a large file is tested as truly as a small one", async ({ page }) => {
  test.setTimeout(90_000);
  await workspace(async (at) => {
    await signIn(page, at);
    await button(page, "Choose a file").first().click();
    // Each run needs memory of its own. What the first one used must neither
    // stop the others nor hide the one group that is rejected.
    const lines = Array.from({ length: 50_000 }, (_, i) => `${i >> 2},${i === 49_999 ? "later" : "2026-01-01"}`);
    await row(page, "scans").locator("input[type=file]").setInputFiles({ name: "scans.csv", mimeType: "text/csv", buffer: Buffer.from(["parcel,at", ...lines].join("\n")) });
    await expect(page.locator(".headline").first()).toContainText("1 failed and 3 are held back", { timeout: 60_000 });
    await expect(page.getByRole("region", { name: "Correlation groups" })).toContainText("12,500 correlation groups by parcel. 1 is lost, with 3 records that had nothing wrong.");
    await expect(row(page, "out")).toContainText("49,996 would be written");
    await expect(page.locator(".run")).not.toContainText("would fail");
  }, parcels);
});

test("records rejected together are counted at every step", async ({ page }) => {
  await workspace(async (at) => {
    await signIn(page, at);
    await button(page, "Choose a file").first().click();
    const send = (text: string) => row(page, "scans").locator("input[type=file]").setInputFiles({ name: "scans.csv", mimeType: "text/csv", buffer: Buffer.from(text) });
    await send("parcel,at\nA,2026-01-01\nA,later\nB,2026-01-02\n");
    await tested(page);
    await expect(row(page, "scans")).toContainText("3 read");
    await expect(row(page, "dated")).toContainText("1 more record will be held back, in 1 correlation group");
    await expect(row(page, "out")).toContainText("1 would be written");
    await expect(row(page, "out")).toContainText("1 held back");
    await button(page, "Rejected").click();
    await expect(details(page).getByRole("heading", { name: "1 correlation group lost: 1 record failed, and 1 more is held back" })).toBeVisible();
    await details(page).getByText("Every error as Clinker lists it").click();
    await expect(details(page).locator(".every-error").getByRole("row", { name: /2026-01-01/ })).toContainText("belongs to a record that was rejected");
    await button(page, "Steps").click();
    await send("parcel,at\nA,2026-01-01\nB,2026-01-02\n");
    await expect(row(page, "out")).toContainText("2 would be written");
    await expect(page.getByRole("region", { name: "Correlation groups" })).toContainText("2 correlation groups by parcel. None is lost.");
  }, parcels);
});

/** A field that may hold anything, compared with a number. */
const loose = `pipeline: { name: readings }
nodes:
  - type: source
    name: raw
    config: { name: raw, type: json, path: ./raw.json, options: { format: ndjson }, schema: [{ name: q, type: any }] }
  - type: transform
    name: high
    input: raw
    config:
      cxl: |
        filter q > 5
  - type: sink
    name: out
    input: high
    config: { name: out, type: csv, path: ./out.csv }
`;

test("a number stays one where the field can hold anything", async ({ page }) => {
  await workspace(async (at) => {
    await signIn(page, at);
    await button(page, "Choose a file").first().click();
    await row(page, "raw").locator("input[type=file]").setInputFiles({ name: "raw.json", mimeType: "application/json", buffer: Buffer.from('{"q":5}\n{"q":7}\n{"q":9}\n') });
    await tested(page);
    await expect(row(page, "out")).toContainText("2 would be written");
    await row(page, "high").locator(".stage-name").click();
    await button(page, "Form").click();
    const form = page.getByRole("main", { name: "Steps" });
    await form.getByLabel("Comparison").selectOption(">=");
    await expect(row(page, "out")).toContainText("3 would be written");
    const as = form.getByLabel("Compare as");
    await expect(as).toHaveValue("other");
    await as.selectOption("text");
    await button(page, "YAML").click();
    await expect(page.locator(".cm-content")).toContainText('filter q >= "5"');
  }, loose);
});

const visits = `pipeline:
  name: visits
nodes:
  - type: source
    name: visits
    config:
      name: visits
      type: csv
      path: ./visits.csv
      options: { has_header: true }
      schema:
        - { name: id, type: string }
        - { name: day, type: string }
        - { name: minutes, type: int }
        - { name: status, type: string }
  - type: transform
    name: attended
    input: visits
    config:
      cxl: |
        filter status != "cancelled"
  - type: transform
    name: dated
    input: attended
    config:
      cxl: |
        emit on = day.to_date("%Y-%m-%d")
      validations:
        - { field: id, check: not_empty }
  - type: route
    name: by_length
    input: dated
    config:
      mode: exclusive
      conditions: { review: "minutes > 240" }
      default: accepted
  - type: sink
    name: to_review
    input: by_length.review
    config: { name: to_review, type: csv, path: ./review.csv }
  - type: sink
    name: accepted
    input: by_length.accepted
    config: { name: accepted, type: csv, path: ./accepted.csv }
error_handling:
  strategy: continue
`;
test("errors and records held back by rules are listed apart, with where they go", async ({ page }) => {
  await workspace(async (at) => {
    await signIn(page, at);
    await button(page, "Choose a file").first().click();
    const bad = Array.from({ length: 12 }, (_, i) => `${i + 10},soon,5,done`);
    const rows = ["id,day,minutes,status", "1,2026-01-01,30,done", "2,2026-01-02,an hour,done", "3,2026-01-03,20,cancelled", "4,2026-01-04,500,done", ...bad];
    await row(page, "visits").locator("input[type=file]").setInputFiles({ name: "visits.csv", mimeType: "text/csv", buffer: Buffer.from(rows.join("\n")) });
    // With no errors file, one record its source cannot read stops the run.
    await expect(page.locator(".run")).toContainText('This run would fail. No output would be finished. Record 2 of visits, from visits.csv, has "an hour" in minutes, which is not a whole number.');
    const view = details(page);
    await row(page, "visits").locator(".stage-name").click();
    await button(page, "Records").click();
    await expect(view).toContainText("This run would fail, so it would finish no output and no errors file.");
    await expect(view).not.toContainText("A real run would");
    await button(page, "Rejected").click();
    await view.getByLabel("File that lists errors").fill("./out/");
    await view.getByLabel("File that lists errors").press("Enter");
    await expect(view).toContainText("Name a file, not only a folder.");
    await view.getByLabel("File that lists errors").fill("./out/errors.csv");
    await view.getByLabel("File that lists errors").press("Enter");
    await tested(page);
    await expect(view.getByRole("heading", { name: "13 errors" })).toBeVisible();
    await expect(view).toContainText("A real run would list 13 in errors.csv.");
    // Twelve of one kind and one of another.
    const table = view.getByRole("region", { name: "Records with errors" });
    await expect(table.getByRole("row")).toHaveCount(14);
    await view.getByRole("button", { name: /visits minutes could not be converted/ }).click();
    await expect(table.getByRole("row")).toHaveCount(2);
    // The value is marked in its own field, so it is not repeated in another column.
    await expect(table.locator("mark")).toHaveText("an hour");
    await expect(table.getByRole("img", { name: "Bad value" })).toHaveCount(1);
    await expect(table.getByRole("columnheader", { name: "bad value" })).toHaveCount(0);
    await button(page, "Read the message").click();
    await expect(table.getByRole("row").nth(2)).toContainText("an hour");
    // On a narrow screen the message opens below the button, not out of view.
    await page.setViewportSize({ width: 320, height: 900 });
    await button(page, "Hide the message").click();
    await button(page, "Read the message").click();
    await expect(table.locator(".full p")).toBeInViewport({ ratio: 0.99 });
    await accessible(page, "an error with its message");
    await page.setViewportSize({ width: 1440, height: 900 });
    await button(page, "Hide the message").click();
    await expect(table.getByRole("row")).toHaveCount(2);

    await expect(view.getByRole("heading", { name: "1 record held back by rules" })).toBeVisible();
    await expect(view.getByRole("listitem").filter({ hasText: "attended" })).toContainText("keeps records where status is not cancelled. Not passed on.");
    await expect(view.getByRole("listitem").filter({ hasText: "review" })).toContainText("minutes is more than 240. Written to review.csv.");
    await expect(view).toContainText("The check under validations in dated does not run yet.");

    // The record can be followed from here, with the message in full.
    await button(page, "Follow record 2 of visits").click();
    await expect(view.getByRole("heading")).toContainText("Record 2 at visits");
    await expect(view).toContainText("Clinker says:");
    await expect(view).toContainText("A real run would list it in an errors file and carry on without it.");
    await expect(row(page, "attended")).toContainText("14 others passed");
  }, visits);
});

test("a rule that the run did not get to is not said to leave nothing out", async ({ page }) => {
  await workspace(async (at) => {
    await signIn(page, at);
    await button(page, "Choose a file").first().click();
    await page.locator("input[type=file]").first().setInputFiles({ name: "orders.csv", mimeType: "text/csv", buffer: Buffer.from("id,v\n1,4\n9,y\n3,1\n3,2\n") });
    await button(page, "Steps").click();
    await expect(page.locator(".run")).toContainText("This run would fail.");
    await expect(row(page, "cut")).toContainText("This was finished, but its records could not be counted.");
    await button(page, "Rejected").click();
    await expect(details(page)).toContainText("What cut left out could not be counted, because this run fails.");
    await expect(details(page)).not.toContainText("No rule of this pipeline");
  }, `pipeline: { name: daily }
error_handling: { strategy: fail_fast }
nodes:
  - { type: source, name: orders, config: { name: orders, type: csv, path: ./o.csv, schema: [{ name: id, type: string }, { name: v, type: string }] } }
  - { type: route, name: sorted, input: orders, config: { mode: exclusive, conditions: { yes: 'id != "9"' }, default: rest } }
  - type: cull
    name: cut
    input: sorted.yes
    config: { partition_by: [id], removed_to: gone, rules: [{ name: r, drop_group_when: 'count(*) > 1' }] }
  - { type: transform, name: num, input: sorted.rest, config: { cxl: 'emit n = v.to_int()' } }
  - { type: sink, name: out, input: num, config: { name: out, type: csv, path: ./out.csv } }
  - { type: sink, name: removed, input: cut.gone, config: { name: removed, type: csv, path: ./removed.csv } }
  - { type: sink, name: kept, input: cut, config: { name: kept, type: csv, path: ./kept.csv } }
`);
});

const wide = Array.from({ length: 70 }, (_, i) => `f${i + 1}`);
test("spaces, decimals and a value that was refused can be seen in the table", async ({ page }) => {
  await workspace(async (at) => {
    await signIn(page, at);
    await button(page, "Choose a file").first().click();
    const line = (...first: string[]) => [...first, ...wide.map(() => "x")].join(",");
    await page.locator("input[type=file]").first().setInputFiles({ name: "stock.csv", mimeType: "text/csv", buffer: Buffer.from([["code", "price", ...wide].join(","), line("  A 1 ", "2"), line("", "10.25"), line("B", "cheap")].join("\n")) });
    await tested(page);
    await button(page, "Steps").click();
    await row(page, "stock").locator(".stage-name").click();
    const view = details(page);
    await button(page, "Records").click();
    const table = view.getByRole("grid");
    const cell = (record: number, column: number) => table.locator("tr", { has: page.getByRole("button", { name: `Follow record ${record}`, exact: true }) }).locator("td").nth(column);
    // Order of the columns: number, code, what happened, price.
    await expect(cell(3, 0).getByRole("img", { name: "Has a problem" })).toBeVisible();
    await expect(cell(3, 3)).toHaveText("cheap");
    await expect(cell(3, 3)).toHaveClass(/cause/);
    await expect(cell(1, 1).locator(".space")).toHaveCount(2);
    expect(await cell(1, 1).textContent()).toBe("  A 1 ");
    await cell(1, 1).click();
    await expect(view).toContainText("2 spaces in front · 1 space behind");
    // The points of 2.0 and 10.25 are below each other.
    const end = (record: number) => cell(record, 3).locator("span").evaluate((el) => el.getBoundingClientRect().right);
    expect(await end(1)).toBe(await end(2));
    await expect(cell(1, 3).locator("[data-pad]")).toHaveAttribute("data-pad", "0");
    // Seventy-two fields and what happened, of which the first sixty are drawn.
    await expect(table.getByRole("columnheader")).toHaveCount(62);
    await button(page, "Show all 72 fields").click();
    await expect(table.getByRole("columnheader")).toHaveCount(74);
  }, `pipeline: { name: t }
nodes:
  - type: source
    name: stock
    config:
      name: stock
      type: csv
      path: ./stock.csv
      schema:
        - { name: code, type: string }
        - { name: price, type: float }
${wide.map((f) => `        - { name: ${f}, type: string }`).join("\n")}
  - type: sink
    name: out
    input: stock
    config: { name: out, type: csv, path: ./out.csv }
error_handling:
  strategy: continue
  dlq: { path: ./errors.csv }
`);
});

test("records that all end at one step still show their values", async ({ page }) => {
  await workspace(async (at) => {
    await signIn(page, at);
    await button(page, "Choose a file").first().click();
    await page.locator("input[type=file]").first().setInputFiles({ name: "people.csv", mimeType: "text/csv", buffer: Buffer.from("name,age\nada,3\nbo,4\n") });
    await button(page, "Steps").click();
    await tested(page);
    await row(page, "grown").locator(".stage-name").click();
    const view = details(page);
    await button(page, "Records").click();
    const table = view.getByRole("grid", { name: /^Records/ });
    await expect(table.getByRole("row")).toHaveCount(3);
    await expect(table).toContainText("ada");
    await table.getByRole("row").nth(1).getByRole("button").click();
    await expect(view.getByRole("heading")).toContainText("Record 1 of people at grown");
    await expect(view.getByRole("table").getByRole("row").nth(1)).toHaveText("nameadaada");
  }, `pipeline: { name: t }
nodes:
  - type: source
    name: people
    config: { name: people, type: csv, path: ./people.csv, options: { has_header: true }, schema: [{ name: name, type: string }, { name: age, type: int }] }
  - type: transform
    name: grown
    input: people
    config: { cxl: "filter age > 17" }
  - type: sink
    name: out
    input: grown
    config: { name: out, type: csv, path: ./out.csv }
`);
});

test("a total of two lists says that each file gets its own", async ({ page }) => {
  const source = (name: string) => `  - type: source\n    name: ${name}\n    config: { name: ${name}, type: csv, path: ./${name}.csv, options: { has_header: true }, schema: [{ name: k, type: string }, { name: v, type: int }] }\n`;
  await workspace(async (at) => {
    await signIn(page, at);
    await button(page, "Form").click();
    for (const [name, rows] of [["north", "k,v\nx,1\ny,2\n"], ["south", "k,v\nx,10\ny,20\n"]]) {
      await row(page, name).locator(".stage-name").click();
      await row(page, name).locator("input[type=file]").setInputFiles({ name: `${name}.csv`, mimeType: "text/csv", buffer: Buffer.from(rows) });
    }
    await tested(page);
    await expect(row(page, "totals")).toContainText("4 groups");
    await expect(row(page, "totals")).toContainText("4 records came in. 4 rows go on, one for each group.");
    await expect(row(page, "totals")).toContainText("Groups by k, each file on its own");
    await row(page, "totals").locator(".stage-name").click();
    const hint = "Each file gets groups of its own, so one value can appear several times.";
    await expect(page.locator(".form")).toContainText(hint);
    await row(page, "both").locator(".stage-name").click();
    await expect(page.locator(".form")).not.toContainText(hint);
    await button(page, "Add a step after this one").click();
    await page.getByRole("region", { name: "New step" }).getByRole("button", { name: "Group and total", exact: true }).click();
    await page.getByLabel("One group for each").last().selectOption("k");
    await expect(page.locator(".form")).toContainText(hint);
  }, `pipeline: { name: t }\nnodes:\n${source("north")}${source("south")}  - type: merge
    name: both
    inputs: [north, south]
    config: {}
  - type: aggregate
    name: totals
    input: both
    config:
      group_by: [k]
      cxl: emit v = sum(v)
  - type: sink
    name: out
    input: totals
    config: { name: out, type: csv, path: ./out.csv }
`);
});

test("a setting that the form cannot read is not shown as the usual one", async ({ page }) => {
  await workspace(async (at) => {
    await signIn(page, at);
    await button(page, "Rejected").click();
    await expect(details(page).getByLabel("When a record fails")).toHaveValue("");
    await expect(details(page).getByLabel("When a record fails").locator("option:checked")).toHaveText("Set in the YAML");
    await button(page, "Steps").click();
    await row(page, "totals").locator(".stage-name").click();
    await button(page, "Form").click();
    await expect(row(page, "totals")).toContainText("Groups records");
    await expect(page.locator(".form")).toContainText("“One group for each” is written in a way that the form cannot change");
    await row(page, "sure").locator(".stage-name").click();
    await expect(row(page, "sure")).toContainText("Has settings that only the YAML shows");
    await expect(page.locator(".form")).toContainText("The settings of this step are written in a way that the form cannot change");
  }, `pipeline: { name: t }
error_handling: &errors { strategy: continue }
nodes:
  - type: source
    name: scans
    config: { name: scans, type: csv, path: ./scans.csv, options: { has_header: true }, schema: [{ name: depot, type: string }] }
  - type: transform
    name: sure
    input: scans
    config: &sure { cxl: "emit depot = depot" }
  - type: aggregate
    name: totals
    input: sure
    config:
      group_by: &by [depot]
      cxl: emit n = count(*)
  - type: sink
    name: out
    input: totals
    config: { name: out, type: csv, path: ./out.csv }
`);
});

test("a change that makes the run fail is not shown as lost records", async ({ page, demo }) => {
  await open(page, demo);
  await button(page, "Form").click();
  await page.getByRole("radio", { name: /Fail the whole run/ }).check();
  await expect(page.locator(".run")).toContainText("This run would fail.");
  await button(page, /^Review/).click();
  await expect(details(page)).toContainText("a version that fails does not finish its steps");
  await expect(details(page)).not.toContainText("→");
  await button(page, "Rejected").click();
  await expect(details(page)).toContainText("Not known, because this run fails");
  // Every step was counted, and none of them has a rule.
  await expect(details(page)).not.toContainText("The run stopped before these could be counted.");
  await expect(details(page)).not.toContainText(/No records|No errors$/);
});

test("rules inside a grouping or a look-up are not passed over", async ({ page }) => {
  const start = "pipeline: { name: t }\nerror_handling: { strategy: continue }\nnodes:\n";
  const read = (name: string) => `  - type: source\n    name: ${name}\n    config: { name: ${name}, type: csv, path: ./${name}.csv, options: { has_header: true }, schema: [{ name: depot, type: string }, { name: weight, type: int }] }\n`;
  const write = (input: string) => `  - type: sink\n    name: out\n    input: ${input}\n    config: { name: out, type: csv, path: ./out.csv }\n`;
  const send = async (name: string, text: string) => {
    await row(page, name).locator(".stage-name").click();
    await button(page, "Form").click();
    await page.locator("input[type=file]").first().setInputFiles({ name: `${name}.csv`, mimeType: "text/csv", buffer: Buffer.from(text) });
    await button(page, "Steps").click();
  };
  await workspace(async (at) => {
    await signIn(page, at);
    await send("scans", "depot,weight\nN,1\nN,2\n");
    await tested(page);
    await button(page, "Rejected").click();
    await expect(details(page)).toContainText("What heavy left out could not be counted.");
    // The filter shares a line with a field, so the form must not take either out.
    await button(page, "Steps").click();
    await row(page, "heavy").locator(".stage-name").click();
    await button(page, "Form").click();
    await expect(page.locator(".form")).toContainText("written in a way that the form cannot change");
  }, `${start}${read("scans")}  - type: aggregate\n    name: heavy\n    input: scans\n    config:\n      group_by: [depot]\n      cxl: |\n        emit n = count(*) filter(weight > 1)\n${write("heavy")}`);
  await workspace(async (at) => {
    await signIn(page, at);
    await send("scans", "depot,weight\nN,1\nS,2\n");
    await send("depots", "depot,weight\nN,1\n");
    await expect(page.locator(".run")).toContainText("This run would fail.");
    // One record did reach the look-up, and it ended the run.
    await row(page, "placed").locator(".stage-name").click();
    await button(page, "Records").click();
    await expect(details(page).getByRole("heading")).toHaveText("The run failed at placed");
    await button(page, "Form").click();
    await expect(page.locator(".form")).toContainText("Fail the whole run.");
    await expect(page.locator(".form")).not.toContainText(/this data|0 kept|0 left out/);
    await button(page, "YAML").click();
    await expect(page.locator(".cm-content")).toContainText("name: placed");
    await expect(page.locator(".cm-content")).not.toContainText(/\d (read|would be written|matched)/);
    await button(page, "Steps").click();
    await button(page, "Rejected").click();
    await expect(details(page)).toContainText("This run would fail before it lists any record.");
    await expect(details(page)).not.toContainText("No record failed");
  }, `${start}${read("scans")}${read("depots")}  - type: combine\n    name: placed\n    input: { s: scans, d: depots }\n    config:\n      where: s.depot == d.depot\n      match: first\n      on_miss: error\n      cxl: |\n        emit depot = s.depot\n      propagate_ck: driver\n${write("placed")}`);
});

test("counts after a total that cannot be worked out are not vouched for", async ({ page }) => {
  const text = `pipeline: { name: t }
error_handling: { strategy: continue }
nodes:
  - type: source
    name: scans
    config: { name: scans, type: csv, path: ./scans.csv, options: { has_header: true }, schema: [{ name: depot, type: string }, { name: load, type: int }, { name: share, type: int }] }
  - type: aggregate
    name: average
    input: scans
    config:
      group_by: [depot]
      cxl: |
        emit mean = weighted_avg(load, share)
  - type: sink
    name: out
    input: average
    config: { name: out, type: csv, path: ./out.csv }
`;
  await workspace(async (at) => {
    await signIn(page, at);
    await button(page, "Choose a file").first().click();
    const rows = Array.from({ length: 10 }, (_, i) => `D${i},${i},${i === 4 ? 0 : 1}`);
    await row(page, "scans").locator("input[type=file]").setInputFiles({ name: "scans.csv", mimeType: "text/csv", buffer: Buffer.from(["depot,load,share", ...rows].join("\n")) });
    await tested(page);
    const doubt = "These counts can differ in a real run, because a total could not be worked out.";
    await button(page, "Steps").click();
    await expect(row(page, "scans")).not.toContainText(doubt);
    await expect(row(page, "average")).toContainText(doubt);
    await expect(row(page, "out")).toContainText(doubt);
    await row(page, "out").locator(".stage-name").click();
    await button(page, "Records").click();
    await expect(details(page)).toContainText(doubt);
    await button(page, "Rejected").click();
    await expect(details(page)).toContainText("Clinker does not say for which group");
    await typeInYaml(page, "emit mean", " # the same");
    await expect(page.locator(".cm-counts", { hasText: doubt })).toHaveCount(2);
    await button(page, "Review 1 line and save").click();
    const effect = details(page).locator(".compared > tbody");
    await expect(effect).toHaveCount(2);
    await expect(effect.filter({ hasText: "out" }).first()).toContainText("Cannot be compared, because it can differ between runs");
  }, text);
});

test("a field keeps its name however the file lists fields", async ({ page }) => {
  for (const [list, item] of [["[{ name: depot, type: string }]", ", { name: "], ["\n        - { name: depot, type: string }", "- { name: "]]) {
    const text = `pipeline: { name: t }\nnodes:\n  - type: source\n    name: scans\n    config:\n      name: scans\n      type: csv\n      path: ./scans.csv\n      options: { has_header: true }\n      schema: ${list}\n  - type: sink\n    name: out\n    input: scans\n    config: { name: out, type: csv, path: ./out.csv }\n`;
    await workspace(async (at) => {
      await signIn(page, at);
      await button(page, "Form").click();
      for (const name of ["Price, EUR", "x, long_unique: true", "null", "plain"]) {
        await page.getByLabel("Name of another field in the file").fill(name);
        await button(page, "Add a field").click();
      }
      await button(page, "Changes").click();
      const lines = details(page).getByRole("region", { name: "Changed lines" });
      for (const written of ['"Price, EUR"', '"x, long_unique: true"', '"null"', "plain"]) await expect(lines).toContainText(`${item}${written}, type: string }`);
    }, text);
  }
});

test("typing on the last line of a step changes the draft", async ({ page }) => {
  await workspace(async (at) => {
    await signIn(page, at);
    await button(page, "Choose a file").first().click();
    await row(page, "scans").locator("input[type=file]").setInputFiles({ name: "scans.csv", mimeType: "text/csv", buffer: Buffer.from("parcel,at\nA,2026-01-01\n") });
    await tested(page);
    // The counts of the next step follow this line directly. Version 6.44.4
    // of the editor never finished reading a change made there.
    await typeInYaml(page, "emit day", " ");
    await expect(page.locator("header")).toContainText("Unsaved draft");
  }, parcels);
});

const grouped = (strategy: string) => `pipeline: { name: t }
nodes:
  - type: source
    name: scans
    config: { name: scans, type: csv, path: ./scans.csv, options: { has_header: true }, schema: [{ name: depot, type: string }] }
  - type: aggregate
    name: totals
    input: scans
    config:
      group_by: [depot]
      cxl: |
        emit n = count(*)
        emit at = max(now)
  - type: transform
    name: once
    input: totals
    config:
      cxl: |
        distinct by depot
        emit number = depot.to_int()
  - type: sink
    name: out
    input: once
    config: { name: out, type: csv, path: ./out.csv }
error_handling: { strategy: ${strategy} }
`;
test("a result that can change between runs is not stated as certain", async ({ page }) => {
  const send = async () => {
    await signIn(page, url);
    await button(page, "Choose a file").first().click();
    await row(page, "scans").locator("input[type=file]").setInputFiles({ name: "scans.csv", mimeType: "text/csv", buffer: Buffer.from("depot\nN\nS\n1\n") });
  };
  let url!: Parameters<typeof signIn>[1];
  const why = "Another run can end differently, because something here goes by the order of the records, and that order is not fixed.";
  await workspace(async (at) => {
    url = at;
    await send();
    await tested(page);
    await expect(page.locator(".run")).toContainText(why);
    await button(page, "Rejected").click();
    const view = details(page);
    await expect(view).toContainText("This test listed 2 in errors.csv.");
    await expect(view).toContainText(why);
    await expect(view).not.toContainText("A real run would list");
  }, grouped("continue, dlq: { path: ./errors.csv }"));
  await workspace(async (at) => {
    url = at;
    await send();
    await expect(page.locator(".run")).toContainText("This run failed.");
    await expect(page.locator(".run")).toContainText(why);
  }, grouped("fail_fast"));
});

test("a result that goes by the time of the run is not stated as certain", async ({ page }) => {
  const late = (strategy: string) => `pipeline: { name: late }
nodes:
  - type: source
    name: scans
    config: { name: scans, type: csv, path: ./scans.csv, schema: [{ name: n, type: int }] }
  - type: transform
    name: shares
    input: scans
    config:
      cxl: |
        emit share = 100 / (n * (now.year() - now.year()))
  - type: sink
    name: out
    input: shares
    config: { name: out, type: csv, path: ./out.csv }
error_handling: { strategy: ${strategy} }
`;
  const why = "A later run can end differently, because something here goes by a value that is new in every run, such as the time.";
  for (const strategy of ["fail_fast", "continue, dlq: { path: ./errors.csv }"])
    await workspace(async (at) => {
      await signIn(page, at);
      await button(page, "Choose a file").first().click();
      await row(page, "scans").locator("input[type=file]").setInputFiles({ name: "scans.csv", mimeType: "text/csv", buffer: Buffer.from("n\n1\n2\n") });
      await expect(page.locator(".run")).toContainText(why);
      if (strategy === "fail_fast") {
        await expect(page.locator(".run")).toContainText("This run failed.");
        return;
      }
      await expect(row(page, "shares")).toContainText("2 stopped: share could not be worked out");
      await button(page, "Rejected").click();
      await expect(details(page)).toContainText("This test listed 2 in errors.csv.");
      await expect(details(page)).toContainText(why);
    }, late(strategy));
});

test("a server that is stopped during a test leaves no files behind", async () => {
  // Each record becomes a file that is flushed to the disk, which can be slow.
  test.slow();
  const place = mkdtempSync(join(tmpdir(), "klinx-stop-"));
  try {
    const server = await serve(["--demo", "dist"], { TMPDIR: place });
    const document = { workspace: "demo", path: "customer_etl.yaml" };
    const text = [
      "pipeline: { name: t }",
      "nodes:",
      "  - type: source",
      "    name: a",
      "    config: { name: a, type: csv, path: ./a.csv, schema: [{ name: id, type: string }] }",
      "  - type: sink",
      "    name: out",
      "    input: a",
      "    config: { name: out, type: csv, path: ./out.csv, split: { max_records: 1 } }",
    ].join("\n");
    const inputs = { a: { files: [{ name: "a.csv", text: `id\n${Array.from({ length: 100 }, (_, i) => i).join("\n")}\n` }] } };
    const answer = fetch(`${server.url}/api/v1/demo/trial/start`, {
      method: "POST",
      headers: { "content-type": "application/json", "x-klinx": "1", origin: server.url },
      body: JSON.stringify({ document, text, inputs }),
    }).then((r) => r.status, () => 0);
    await expect.poll(() => readdirSync(place).length, { intervals: [10] }).toBe(1);
    server.stop();
    await server.stopped;
    expect(await answer).toBe(200);
    expect(readdirSync(place)).toEqual([]);
  } finally {
    rmSync(place, { recursive: true, force: true });
  }
});

test("a look-up is not added where it would lose a field that it cannot name", async ({ page }) => {
  const source = (name: string, fields: string) => `  - type: source\n    name: ${name}\n    config: { name: ${name}, type: csv, path: ./${name}.csv, options: { has_header: true }, schema: [{ name: k, type: string }, ${fields}] }\n`;
  await workspace(async (at) => {
    await signIn(page, at);
    await row(page, "orders").locator(".stage-name").click();
    await button(page, "Form").click();
    await button(page, "Add a step after this one").click();
    const panel = page.getByRole("region", { name: "New step" });
    // Conditions offer only fields that an expression can name.
    await expect(panel.getByRole("combobox", { name: "Field", exact: true }).locator("option")).toHaveText(["k"]);
    await button(page, "Look up").click();
    await expect(panel).toContainText("A look-up cannot name unit price, so that field would be missing after it.");
    await expect(button(page, "Add step")).toBeDisabled();
    await button(page, "Cancel").click();
    // The records that are looked up can have such a field. It is not needed.
    await row(page, "names").locator(".stage-name").click();
    await button(page, "Add a step after this one").click();
    await button(page, "Look up").click();
    await expect(panel.getByLabel("Field from orders").locator("option")).toHaveText(["k"]);
    await expect(button(page, "Add step")).toBeEnabled();
  }, `pipeline: { name: t }\nnodes:\n${source("orders", "{ name: unit price, type: int }")}${source("names", "{ name: label, type: string }")}  - type: sink\n    name: out\n    input: orders\n    config: { name: out, type: csv, path: ./out.csv }\n  - type: sink\n    name: rest\n    input: names\n    config: { name: rest, type: csv, path: ./rest.csv }\n`);
});

const card = (page: Page, stage: string) => page.locator(".card", { has: page.locator(".card-head strong", { hasText: new RegExp(`^${stage}$`) }) });
const field = (page: Page, stage: string, name: string) => card(page, stage).locator(".field", { has: page.locator("span", { hasText: new RegExp(`^${name}$`) }) });

test("a field picked on the graph is followed through every view until it is let go", async ({ page, demo }) => {
  const problems = await open(page, demo);
  await button(page, "Graph").click();
  await expect(card(page, "orders")).toContainText("5 read");
  await card(page, "normalize_fields").locator(".card-head").click();
  await expect(card(page, "normalize_fields").locator("li .field")).toHaveCount(6);
  await card(page, "normalize_fields").getByRole("button", { name: /^Show \d+ more$/ }).click();
  await field(page, "normalize_fields", "line_total").click();
  const following = page.locator(".following");
  await expect(following).toHaveText(/Following line_total of normalize_fields through 6 steps/);
  await expect(field(page, "orders", "quantity")).toContainText("read from the file");
  await expect(field(page, "product_lookup", "shipping_cost")).toContainText("line_total * 0.1");
  await expect(field(page, "priority_report", "is_high_value")).toBeVisible();
  // Steps the field does not pass are set back, and list nothing.
  await expect(card(page, "products")).not.toHaveClass(/on-path/);
  await expect(card(page, "products").locator(".field")).toHaveCount(0);
  await expect(page.locator(".cable").first()).toHaveAttribute("d", /^M/);

  await button(page, "Steps").click();
  await expect(row(page, "orders").locator(".passing")).toContainText("quantity read from the file");
  await expect(row(page, "fulfilled_orders").locator(".passing")).toContainText("line_total unchanged");
  await expect(row(page, "products").locator(".passing")).toHaveCount(0);
  await button(page, "Fields").click();
  const way = details(page).locator(".way > li");
  await expect(way).toHaveCount(6);
  await way.last().getByRole("button").click();
  await expect(details(page)).toContainText("at priority_report");
  await way.filter({ hasText: "quantity * unit_price" }).getByRole("button").click();
  await expect(following).toContainText("line_total of normalize_fields");

  // An edit keeps it, and shows the new way.
  await typeInYaml(page, "emit line_total", " + unit_price");
  await button(page, "Graph").click();
  await expect(field(page, "normalize_fields", "line_total")).toContainText("quantity * unit_price + unit_price");
  await page.keyboard.press("Escape");
  await expect(following).toHaveCount(0);
  await expect(page.locator(".cable")).toHaveCount(0);
  await expect(row(page, "orders").locator(".passing")).toHaveCount(0);
  expect(problems).toEqual([]);
});

test("the graph tells a field that decides from one that is passed on", async ({ page, demo }) => {
  await open(page, demo, "layout_benchmark_order_lifecycle.yaml");
  await button(page, "Graph").click();
  await page.getByLabel("Fields on every step").check();
  await field(page, "product_enriched", "category").click();
  await expect(card(page, "product_enriched").locator(".note")).toHaveText("Records are matched by product_code");
  await expect(field(page, "category_totals", "category")).toContainText("one group for each value");
  await expect(page.locator(".cable.dashed").first()).toBeAttached();
  // The whole of it fits when asked to.
  const hidden = () => page.locator(".graph").evaluate((e) => {
    const [frame, sheet] = [e.getBoundingClientRect(), e.firstElementChild!.getBoundingClientRect()];
    return Math.max(sheet.right - frame.right, sheet.bottom - frame.bottom, frame.left - sheet.left);
  });
  expect(await hidden()).toBeGreaterThan(0);
  await page.getByLabel("Fit the whole pipeline").check();
  await expect.poll(hidden).toBeLessThanOrEqual(1);
  await page.getByLabel("Fit the whole pipeline").uncheck();
  // Again lets go.
  await field(page, "product_enriched", "category").click();
  await expect(page.locator(".following")).toHaveCount(0);
});

test("the graph does not show a count where records cannot be followed", async ({ page, demo }) => {
  await open(page, demo);
  await row(page, "products").locator(".stage-name").click();
  await page.getByLabel("Field to search").selectOption("product_code");
  await page.getByLabel("Value to find").fill("PROD-A");
  await button(page, "Find").click();
  await expect(row(page, "product_lookup")).toContainText("Records cannot be followed here");
  await button(page, "Graph").click();
  await expect(card(page, "product_lookup")).toContainText("Records cannot be followed here from these conditions.");
  await expect(card(page, "product_lookup").locator(".tally")).toHaveCount(0);
  await expect(card(page, "products").locator(".tally")).toHaveText("1 read, 1 other");
});

test("the graph works from the keyboard", async ({ page, demo }) => {
  await open(page, demo);
  await button(page, "Graph").click();
  await card(page, "orders").locator(".card-head").focus();
  await page.keyboard.press("ArrowDown");
  await page.keyboard.press("ArrowDown");
  await expect(card(page, "normalize_fields").locator(".card-head")).toBeFocused();
  await expect(card(page, "normalize_fields").locator(".card-head")).toHaveAttribute("aria-pressed", "true");
  // Its number comes first, then its fields.
  await page.keyboard.press("Tab");
  await expect(card(page, "normalize_fields").locator(".tally")).toBeFocused();
  await page.keyboard.press("Tab");
  await page.keyboard.press("Enter");
  await expect(page.locator(".following")).toContainText("Following order_id");
});

const clicks = `pipeline: { name: clicks }
nodes:
  - type: source
    name: clicks
    config:
      name: clicks
      type: csv
      path: ./clicks.csv
      watermark: { column: seen }
      schema:
        - { name: page, type: string }
        - { name: seen, type: date_time }
  - type: transform
    name: tidy
    input: clicks
    config:
      cxl: |
        emit site = page.trim()
  - type: aggregate
    name: hourly
    input: tidy
    config:
      group_by: [site]
      time_window: { tumbling: { size: 1h } }
      cxl: |
        emit site = site
        emit views = count(*)
        emit first = min(page)
  - type: sink
    name: out
    input: hourly
    config:
      name: out
      type: csv
      path: ./out.csv
      include_unmapped: true
      exclude: [first]
      mapping: [{ visits: views }]
`;

test("a followed field is seen in its time window and under the name that is written", async ({ page }) => {
  await workspace(async (at) => {
    await signIn(page, at);
    await row(page, "out").locator(".stage-name").click();
    await button(page, "Fields").click();
    const fields = page.locator(".fields");
    await expect(fields.getByRole("rowheader")).toContainText(["visits", "site"]);
    await expect(fields).toContainText("hourly.views");
    await fields.getByRole("button", { name: "visits", exact: true }).click();
    const way = page.getByLabel("The way of the followed field");
    await expect(way).toContainText("Records are put in time windows by seen");
    await expect(way).toContainText("views count(*)");
    await expect(way).toContainText("visits was views");
    await button(page, "Graph").click();
    // The time goes from its source past the step in between.
    await expect(page.locator(".graph")).toContainText("Records are put in time windows by seen");
    await expect(field(page, "clicks", "seen")).toBeVisible();
    // One line to the step in between, and one on from there, besides the one
    // for the group.
    await expect(page.locator(".cable.dashed")).toHaveCount(3);
  }, clicks);
});

test("records left out before they are looked up can be chosen", async ({ page }) => {
  const original = readFileSync(join(examples, "order_fulfillment.yaml"), "utf8");
  const step = '  - type: transform\n    name: sold\n    input: products\n    config:\n      cxl: |\n        filter product_code != "PROD-B"\n';
  const text = original.replace("      products: products\n", "      products: sold\n").replace("  - type: combine\n", `${step}  - type: combine\n`);
  await workspace(
    async (at) => {
      await signIn(page, at);
      await button(page, "Form").click();
      for (const name of ["orders", "products"]) {
        await row(page, name).locator(".stage-name").click();
        await row(page, name).locator("input[type=file]").setInputFiles(join(examples, `data/${name}.csv`));
      }
      await tested(page);
      const left = row(page, "sold").locator(".counts").getByRole("button", { name: /left out by the filter/ });
      const bar = page.getByRole("group", { name: "Chosen records" });
      await left.click();
      await expect(bar).toContainText("sold: left out by the filter");
      await expect(row(page, "sold")).toContainText("1 other passed");
      await left.click();
      await expect(bar).toHaveCount(0);
      // The only number of a looked-up step opens it.
      await row(page, "products").locator(".counts").getByRole("button").click();
      await expect(details(page).getByRole("heading").first()).toContainText("at products");
      await expect(bar).toHaveCount(0);
    },
    text,
    `${text}# first\n`,
  );
});

const trips = `pipeline: { name: trips }
error_handling: { strategy: continue }
nodes:
${[["trips", "id", "driver", "depot"], ["drivers", "driver", "name"], ["depots", "depot", "town"]]
  .map(([name, ...fields]) => `  - type: source
    name: ${name}
    config: { name: ${name}, type: csv, path: ./${name}.csv, options: { has_header: true }, schema: [${fields.map((f) => `{ name: ${f}, type: string }`).join(", ")}] }
`)
  .join("")}  - type: combine
    name: full
    input: { t: trips, d: drivers, p: depots }
    config:
      where: 't.driver == d.driver and t.depot == p.depot'
      match: first
      on_miss: null_fields
      cxl: |
        emit id = t.id
        emit name = d.name
        emit town = p.town
      propagate_ck: driver
  - type: sink
    name: report
    input: full
    config: { name: report, type: csv, path: ./report.csv }
`;

test("Rejected says where it is not known which records found no match", async ({ page }) => {
  await workspace(async (at) => {
    await signIn(page, at);
    const data = { trips: "id,driver,depot\n1,a,x\n2,-,x\n3,a,-\n", drivers: "driver,name\na,Ann\n", depots: "depot,town\nx,Hull\n" };
    for (const [name, text] of Object.entries(data)) {
      await row(page, name).locator(".stage-name").click();
      await button(page, "Form").click();
      await page.locator("input[type=file]").first().setInputFiles({ name: `${name}.csv`, mimeType: "text/csv", buffer: Buffer.from(text) });
    }
    await expect(page.locator(".run")).toContainText("Nothing was written");
    await button(page, "Rejected").click();
    const note = details(page).getByRole("listitem").filter({ hasText: "does not say which" });
    await expect(note).toContainText("full looks in drivers and depots. Clinker does not say which records found nothing in the last one it searched. Any of the 2 that went on can be one of them.");
    await accessible(page, "a look-up that does not say what it found");
    await note.getByRole("button", { name: "Show 2 records" }).click();
    await expect(page.locator(".picked-out")).toContainText("went on from full");
    // They keep the numbers of their rows behind a step that left one out.
    await button(page, "Steps").click();
    await row(page, "report").locator(".stage-name").click();
    await button(page, "Records").click();
    await expect(details(page).getByRole("button", { name: /^Follow record/ })).toHaveText(["1", "3"]);
    await button(page, "Follow record 3").click();
    await expect(details(page).getByRole("heading")).toContainText("Record 3 of trips at report");
    await expect(page.locator(".picked-out")).toContainText("trips: record 3");
  }, trips);
});

test("records of several sources say where they were read", async ({ page, demo }) => {
  await page.goto(`${demo}/?pipeline=multi_source_session.yaml`);
  await row(page, "all_logins").locator(".stage-name").click();
  const table = details(page).getByRole("grid");
  await expect(table.getByRole("columnheader", { name: "read from" })).toBeVisible();
  await expect(table.getByRole("button", { name: "Follow record 1 of src_web", exact: true })).toBeVisible();
  await expect(table.getByRole("button", { name: "Follow record 1 of src_mobile", exact: true })).toBeVisible();
});

test("compact rows stay chosen for other steps and visits", async ({ page, demo }) => {
  await page.goto(`${demo}/?pipeline=order_fulfillment.yaml`);
  const height = () => details(page).locator("tbody tr").first().evaluate((e) => e.getBoundingClientRect().height);
  const compact = button(page, "Compact rows");
  await expect(compact).toHaveAttribute("aria-pressed", "false");
  const was = await height();
  await compact.click();
  await expect(compact).toHaveAttribute("aria-pressed", "true");
  const now = await height();
  expect(now).toBeLessThan(was - 5);
  expect(now).toBeGreaterThanOrEqual(24);
  await accessible(page, "compact rows");
  await page.reload();
  await expect(compact).toHaveAttribute("aria-pressed", "true");
  expect(await height()).toBe(now);
  await compact.click();
  await page.reload();
  await expect(compact).toHaveAttribute("aria-pressed", "false");
});
