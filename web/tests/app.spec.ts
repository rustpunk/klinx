import { execFileSync } from "node:child_process";
import { cpSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import type { Page } from "@playwright/test";
import type Axe from "axe-core";
import { expect, serve, test } from "./server";

const axe = readFileSync("node_modules/axe-core/axe.min.js", "utf8");
const examples = new URL("../../examples/pipelines/", import.meta.url).pathname;
const button = (page: Page, name: string | RegExp) => page.getByRole("button", { name, exact: typeof name === "string" });
const row = (page: Page, stage: string) => page.locator(".steps > li", { has: page.locator(".stage-name strong", { hasText: new RegExp(`^${stage}$`) }) });
const details = (page: Page) => page.getByRole("complementary", { name: "Details" });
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
  await expect(row(page, "orders")).toContainText("1 of 5 read");
  await expect(row(page, "fulfilled_orders")).toContainText("0 of 3 would be written");
  await expect(details(page).getByRole("heading")).toContainText("Record 3 at product_lookup");
  await expect(details(page).getByRole("row", { name: /product_name/ })).toContainText("empty");
  await button(page, /^Stop showing only/).click();
  await expect(row(page, "orders")).toContainText(/^(?!.* of ).*5 read/s);
  await page.getByLabel("Field to search").selectOption("quantity");
  await page.getByLabel("Comparison").selectOption("above");
  await page.getByLabel("Value to find").fill("many");
  await button(page, "Find").click();
  await expect(page.getByRole("alert")).toHaveText("Enter a number to compare with.");
});

test("a form change is tested, compared and undone without touching other lines", async ({ page, demo }) => {
  await open(page, demo);
  await button(page, "Form").click();
  await page.getByRole("radio", { name: /Leave the record out/ }).check();
  await expect(page.locator("header")).toContainText("Unsaved draft");
  await button(page, "Review 1 line and save").click();
  const effect = details(page).getByRole("listitem");
  await expect(effect.filter({ hasText: "product_lookup" })).toContainText("5 → 4 out");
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
  await expect(details(page)).toContainText("have different values");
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
  await expect(page.locator(".run")).toContainText(/not complete|has a problem/);
  await button(page, "Steps").click();
  await expect(row(page, "product_lookup")).toBeVisible();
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
  await expect(row(page, "normalize_fields")).toContainText("1 stopped: order_date_parsed could not be converted");
  await button(page, "1 stage has a problem").click();
  await expect(details(page)).toContainText("1 of 60 records stopped");
  await button(page, "Next").click();
  await expect(details(page)).toContainText("21 to 40 of 60");
});

test("a pipeline with shared steps says why records are missing", async ({ page, demo }) => {
  await page.goto(`${demo}/?pipeline=customer_clean.yaml`);
  await expect(page.locator(".run")).toContainText("Test runs cannot include those yet");
  await expect(page.locator(".steps > li").first()).toBeVisible();
});

test("fields say where they come from and what uses them", async ({ page, demo }) => {
  await open(page, demo);
  await button(page, "Fields").click();
  await expect(details(page).getByRole("row", { name: /^order_id/ })).toContainText("normalize_fields");
  await expect(details(page).getByRole("row", { name: /^product_name/ })).toContainText("products");
  await expect(details(page).getByRole("row", { name: /^is_high_value/ })).toContainText("orders.line_total >= $vars.high_value_threshold");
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
      const narrow = width < 1000;
      const check = async (where: string) => {
        await page.evaluate(axe);
        const found = await page.evaluate(async () => {
          const { axe } = window as unknown as { axe: typeof Axe };
          const run = await axe.run({ runOnly: ["wcag2a", "wcag2aa", "wcag21a", "wcag21aa", "wcag22aa"] });
          return run.violations.flatMap((v) => v.nodes.map((n) => `${v.id} ${n.html.slice(0, 120)}`));
        });
        expect(found, where).toEqual([]);
        expect(await page.evaluate(() => document.documentElement.scrollWidth - innerWidth), where).toBeLessThanOrEqual(0);
      };
      const part = async (name: string) => narrow && (await page.locator(".narrow").getByRole("button", { name }).click());
      const lens = page.getByRole("group", { name: "Details", exact: true });
      await check("steps");
      await part("Details");
      await check("records");
      await lens.getByRole("button", { name: "Fields" }).click();
      await check("fields");
      await part("Pipeline");
      await button(page, "Form").click();
      await page.getByRole("radio", { name: /Leave the record out/ }).check();
      await tested(page);
      await button(page, "Add a step after this one").click();
      await check("form");
      await button(page, "YAML").click();
      await check("yaml");
      await button(page, /^Review/).click();
      await expect(details(page)).toContainText("5 → 4 out");
      await check("changes");
    });

/** A checkout with two committed versions, served in local mode. */
async function workspace(use: (at: { url: string; token: string; file: string }) => Promise<void>) {
  const root = mkdtempSync(join(tmpdir(), "klinx-web-"));
  const checkout = join(root, "work");
  mkdirSync(checkout);
  const file = join(checkout, "orders.yaml");
  const git = (...args: string[]) =>
    execFileSync("git", ["-c", "user.name=Test", "-c", "user.email=test@example.invalid", "-c", "commit.gpgsign=false", "-C", checkout, ...args]);
  const text = readFileSync(join(examples, "order_fulfillment.yaml"), "utf8");
  writeFileSync(file, text.replace("default: 500", "default: 900"));
  git("init", "-q");
  git("add", "orders.yaml");
  git("commit", "-qm", "First version");
  writeFileSync(file, text);
  git("commit", "-qam", "Lower the threshold");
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
  await expect(row(page, "product_lookup")).toBeVisible();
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
    await expect(button(page, "Form")).toHaveAttribute("aria-pressed", "true");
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
