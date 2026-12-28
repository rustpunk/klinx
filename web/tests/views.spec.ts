// Columns and records that stay in view, and setups of the table saved as views.
import type { Page } from "@playwright/test";
import { accessible, expect, test } from "./server";

const button = (page: Page, name: string | RegExp) => page.getByRole("button", { name, exact: typeof name === "string" });
const row = (page: Page, stage: string) => page.locator(".steps > li", { has: page.locator(".stage-name strong", { hasText: new RegExp(`^${stage}$`) }) });
const details = (page: Page) => page.getByRole("region", { name: "Details" });
const grid = (page: Page) => details(page).getByRole("grid");
const heads = (page: Page) => grid(page).locator("thead [data-field]");
const numbers = (page: Page) => grid(page).getByRole("button", { name: /^Follow record/ });

async function open(page: Page, demo: string) {
  await page.goto(`${demo}/?pipeline=order_fulfillment.yaml`);
  await expect(page.locator(".run")).toContainText("Nothing was written");
  await expect(grid(page)).toBeVisible();
}
/** Pin a field from its heading, without sorting by it. */
async function pin(page: Page, field: string) {
  await heads(page).and(page.locator(`[data-field="${field}"]`)).focus();
  await button(page, "Pin column").click();
}
const across = (page: Page, left: number) => grid(page).locator("..").evaluate((e, left) => ((e.scrollLeft = left), e.scrollLeft), left);
const save = async (page: Page, name: string) => {
  await button(page, /^View/).click();
  await page.getByLabel("Save the table as it is now").fill(name);
  await button(page, "Save view").click();
};

test("pinned columns come first and stay in view, at every step that has them", async ({ page, demo }) => {
  await open(page, demo);
  await pin(page, "line_total");
  await expect(heads(page).nth(0)).toHaveAttribute("data-field", "order_id");
  await expect(heads(page).nth(1)).toHaveAttribute("data-field", "line_total");
  const place = () => heads(page).nth(1).evaluate((e) => Math.round(e.getBoundingClientRect().left));
  const was = await place();
  expect(await across(page, 400)).toBeGreaterThan(100);
  expect(await place()).toBe(was);
  // The keyboard brings what it goes to out from under them.
  await heads(page).nth(1).focus();
  await page.keyboard.press("ArrowRight");
  await page.keyboard.press("ArrowRight");
  const [edge, now] = await Promise.all([heads(page).nth(1).boundingBox(), page.locator(":focus").boundingBox()]);
  expect(now!.x).toBeGreaterThanOrEqual(edge!.x + edge!.width - 1);
  await accessible(page, "pinned columns");

  // A step from before the field is made has its usual table.
  await row(page, "orders").locator(".stage-name").click();
  await expect(heads(page).locator(".pinned-mark")).toHaveCount(1);
  await row(page, "fulfilled_orders").locator(".stage-name").click();
  await expect(heads(page).nth(1)).toHaveAttribute("data-field", "line_total");
  await heads(page).nth(1).focus();
  await button(page, "Unpin column").click();
  await expect(heads(page).nth(1)).not.toHaveAttribute("data-field", "line_total");
});

test("pinned records stay on top at every step and after an edit", async ({ page, demo }) => {
  await open(page, demo);
  const asked: number[] = [];
  page.on("request", (r) => {
    if (r.url().endsWith("/trial/ask") && r.postDataJSON().ask.named) asked.push(r.postDataJSON().ask.named.records.length);
  });
  const hold = async (n: number) => {
    await grid(page).locator("tbody tr", { has: page.getByRole("button", { name: `Follow record ${n}`, exact: true }) }).locator("td").nth(2).click();
    await button(page, "Pin record").click();
  };
  await expect(numbers(page)).toHaveText(["3", "1", "2", "4", "5"]);
  await hold(5);
  await hold(2);
  await expect(numbers(page)).toHaveText(["5", "2", "3", "1", "4"]);
  await expect(grid(page).locator(".pinned-rows tr")).toHaveCount(2);
  // One question for all of them.
  await expect.poll(() => asked).toEqual([1, 2]);
  await accessible(page, "pinned records");

  const list = page.getByRole("group", { name: "Pinned records" });
  await row(page, "priority_report").locator(".stage-name").click();
  await expect(list.getByRole("button")).toHaveText([/record 5/, /record 2/]);
  await expect(list).toContainText("not at this step");
  await row(page, "normalize_fields").locator(".stage-name").click();
  await expect(numbers(page)).toHaveText(["5", "2", "1", "3", "4"]);
  await expect(list).not.toContainText("not");

  // They are there to compare with, also when others are chosen.
  await row(page, "product_lookup").getByRole("button", { name: /no match found/ }).click();
  await expect(details(page).getByRole("heading")).toContainText("Record 3");
  await button(page, "Show all").click();
  await page.getByRole("region", { name: "Journeys" }).getByRole("button", { name: /matched to fulfilled/ }).click();
  await row(page, "normalize_fields").locator(".stage-name").click();
  await expect(grid(page).locator(".pinned-rows tr")).toHaveCount(2);
  await button(page, "Show all").click();

  await row(page, "product_lookup").locator(".stage-name").click();
  await button(page, "Form").click();
  await page.getByRole("radio", { name: /Leave the record out/ }).check();
  await expect(page.locator(".run")).toContainText("Nothing was written");
  await button(page, "Records").click();
  await expect(grid(page).locator(".pinned-rows tr")).toHaveCount(2);
  await list.getByRole("button", { name: "Unpin orders: record 5" }).click();
  await expect(numbers(page).first()).toHaveText("2");
  await expect(grid(page).locator(".pinned-rows tr")).toHaveCount(1);
});

test("what the keyboard goes to is not under the headings or the pinned records", async ({ page, demo }) => {
  await page.setViewportSize({ width: 1440, height: 340 });
  await page.goto(`${demo}/?pipeline=tumbling_clicks.yaml`);
  await page.locator(".steps .stage-name").first().click();
  const lies = () =>
    grid(page).evaluate((e) => {
      const over = e.querySelector(".pinned-rows.stay") ?? e.querySelector("thead th")!;
      return document.activeElement!.getBoundingClientRect().top - over.getBoundingClientRect().bottom;
    });
  const climb = async () => {
    await grid(page).locator("tbody").last().locator("td").nth(1).click();
    await page.keyboard.press("Control+ArrowDown");
    expect(await grid(page).locator("..").evaluate((e) => e.scrollTop)).toBeGreaterThan(20);
    for (let i = 0; i < 6; i++) {
      await page.keyboard.press("ArrowUp");
      expect(await lies()).toBeGreaterThanOrEqual(-1);
    }
  };
  await climb();
  await grid(page).locator("tbody tr").first().locator("td").nth(1).click();
  await button(page, "Pin record").click();
  await expect(grid(page).locator(".pinned-rows.stay")).toHaveCount(1);
  await climb();
});

test("a narrow screen keeps room beside what is pinned, and says so", async ({ page, demo }) => {
  await page.setViewportSize({ width: 390, height: 844 });
  await open(page, demo);
  await expect(grid(page).locator(".stays")).toHaveCount(0);
  await pin(page, "product_code");
  await expect(heads(page).first()).toHaveClass(/stays/);
  await across(page, 300);
  const box = (await grid(page).locator("..").boundingBox())!;
  const edge = (await heads(page).first().boundingBox())!;
  expect(box.x + box.width - edge.x - edge.width).toBeGreaterThanOrEqual(109);
  await pin(page, "product_name");
  await pin(page, "category");
  await expect(details(page)).toContainText(/Only product_code stays in view, because this table is narrow/);
  await accessible(page, "pinned on a narrow screen");
  await button(page, "Views").click();
  await accessible(page, "views on a narrow screen");
});

test("a view brings back columns, order and records, also at another visit", async ({ page, demo }) => {
  await open(page, demo);
  await pin(page, "line_total");
  await button(page, "Choose fields").click();
  await page.getByRole("checkbox", { name: /^category/ }).uncheck();
  await page.keyboard.press("Escape");
  await details(page).getByTitle("Sort by line_total").click();
  await expect(heads(page).nth(1)).toHaveAttribute("aria-sort", "ascending");
  await grid(page).getByRole("gridcell", { name: "PROD-B" }).first().click();
  await button(page, "Show only records with this value").click();
  // The rows from before the choice stay until the new ones are there.
  await expect(numbers(page)).toHaveCount(2);
  const shown = await numbers(page).allTextContents();
  await button(page, "Views").click();
  await accessible(page, "saving a view");
  await page.keyboard.press("Escape");
  await save(page, "Totals");
  await expect(button(page, "View: Totals")).toBeFocused();

  // Another step has the same columns and order.
  await button(page, "Show all").click();
  await row(page, "fulfilled_orders").locator(".stage-name").click();
  await expect(heads(page).nth(1)).toHaveAttribute("aria-sort", "ascending");
  await expect(grid(page).locator('[data-field="category"]')).toHaveCount(0);

  await page.reload();
  await expect(button(page, "View: Totals")).toBeVisible();
  await row(page, "product_lookup").locator(".stage-name").click();
  await expect(numbers(page)).toHaveText(shown);
  await button(page, "View: Totals").click();
  await button(page, /^Usual table/).click();
  await expect(grid(page).locator('[data-field="category"]')).toHaveCount(1);
  await button(page, "Show all").click();
  await expect(numbers(page)).toHaveCount(5);
  await button(page, "Views").click();
  await button(page, /^Totals/).click();
  await expect(numbers(page)).toHaveText(shown);

  // What was changed since is said, and the same name replaces it.
  await button(page, "Compact rows").click();
  await expect(button(page, "View: Totals (changed)")).toBeVisible();
  await button(page, "View: Totals (changed)").click();
  await button(page, "Replace Totals").click();
  await expect(button(page, "View: Totals")).toBeVisible();
  // Rows are only compact in the view.
  await button(page, "View: Totals").click();
  await button(page, /^Usual table/).click();
  await expect(button(page, "Compact rows")).toHaveAttribute("aria-pressed", "false");

  await button(page, "Views").click();
  await button(page, "Remove Totals").click();
  await expect(button(page, /^Totals/)).toHaveCount(0);
  await button(page, "Undo").click();
  await expect(button(page, /^Totals/)).toBeVisible();
});

test("views are kept until the page is left where the browser keeps nothing", async ({ page, demo }) => {
  await page.addInitScript(() => {
    Storage.prototype.setItem = () => {
      throw new Error("full");
    };
  });
  await open(page, demo);
  await save(page, "First");
  await save(page, "Second");
  await button(page, "View: Second").click();
  await expect(button(page, /^First/)).toBeVisible();
  await expect(page.locator(".views-pop")).toContainText("until you leave this page");
});

test("views that cannot be read are passed over, and other pipelines have their own", async ({ page, demo }) => {
  await open(page, demo);
  await save(page, "Mine");
  await page.goto(`${demo}/?pipeline=multi_source_session.yaml`);
  await expect(button(page, "Views")).toBeVisible();
  await page.evaluate(() => {
    for (const key of Object.keys(localStorage)) if (key.startsWith("klinx-views")) localStorage.setItem(key, JSON.stringify({ views: [{ name: "Old" }, { name: "Good", hidden: [], widths: {} }], open: "Old" }));
  });
  await open(page, demo);
  await button(page, "Views").click();
  await expect(button(page, /^Good/)).toBeVisible();
  await expect(button(page, /^Old/)).toHaveCount(0);
});
