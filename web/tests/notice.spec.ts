import type { Page } from "@playwright/test";
import { accessible, expect, test } from "./server";

const csv = { name: "mine.csv", mimeType: "text/csv", buffer: Buffer.from("id,v\n1,4\n2,5\n") };
const notice = (page: Page) => page.getByRole("dialog", { name: "Your file will leave this computer" });

/** Closed and also taken off the page, which comes a moment later. */
const gone = (page: Page) => expect(page.locator("[aria-labelledby=file-notice]")).toHaveCount(0);

/** The demo as the public sees it, under a name that is not this computer's. */
async function remote(page: Page, demo: string) {
  await page.route("http://klinx.test/**", async (route) => {
    const to = route.request().url().replace("http://klinx.test", demo);
    await route.fulfill({ response: await route.fetch({ url: to, headers: { ...route.request().headers(), host: new URL(demo).host, origin: demo } }) });
  });
  await page.goto("http://klinx.test/?pipeline=order_fulfillment.yaml");
  await expect(page.locator(".run")).toContainText("Nothing was written");
}

test("the public demo takes no file before the person agrees that it is sent away", async ({ page, demo }) => {
  await remote(page, demo);
  const chosen: string[] = [];
  page.on("filechooser", () => chosen.push("opened"));
  await page.getByRole("button", { name: "New pipeline" }).click();
  const start = page.getByRole("dialog", { name: "New pipeline" });
  await start.getByText("Choose a file", { exact: true }).click();

  await expect(notice(page)).toContainText("sent to a server run by Rustpunk");
  await expect(notice(page)).toContainText("Do not use personal, customer or confidential data");
  const go = notice(page).getByRole("button", { name: "Continue" });
  await expect(go).toBeDisabled();
  await notice(page).getByRole("button", { name: "Cancel" }).click();
  await gone(page);
  await expect(start).toBeVisible();

  // A file that comes without a click, as by dropping it, is not read either.
  await start.locator("input[type=file]").setInputFiles(csv);
  await expect(notice(page)).toBeVisible();
  await expect(page.locator(".run")).not.toContainText("mine");
  await page.keyboard.press("Escape");
  await gone(page);
  expect(chosen).toEqual([]);

  // With the keyboard alone.
  await start.locator("input[type=file]").focus();
  await page.keyboard.press("Space");
  await expect(go).toBeDisabled();
  await notice(page).getByRole("checkbox").focus();
  await page.keyboard.press("Space");
  await page.keyboard.press("Tab");
  await expect(go).toBeFocused();
  const chooser = page.waitForEvent("filechooser");
  await page.keyboard.press("Enter");
  const files = await chooser;
  await gone(page);
  await expect(start.locator("input[type=file]")).toBeFocused();
  await files.setFiles(csv);
  await expect(page.locator(".stage-name strong", { hasText: /^mine$/ })).toBeVisible();

  // The answer lasts for the tab, also for other buttons.
  await page.reload();
  const other = page.waitForEvent("filechooser");
  await page.locator(".add-input label").click();
  await other;
  await expect(notice(page)).toBeHidden();
});

test("the public demo says beside each file button where files go", async ({ page, demo }) => {
  await remote(page, demo);
  const says = /sent to a server run by Rustpunk.*personal, customer or confidential/;
  const add = page.locator(".add-input");
  await expect(add).toContainText(says);
  await expect(add.locator("input[type=file]")).toHaveAccessibleDescription(says);
  await page.locator(".stage-name", { hasText: "orders" }).first().click();
  await page.getByRole("button", { name: "Form", exact: true }).click();
  await expect(page.locator(".form .file-note")).toContainText(says);
  await page.getByRole("button", { name: "New pipeline" }).click();
  await expect(page.getByRole("dialog", { name: "New pipeline" })).toContainText(says);

  for (const [scheme, width] of [["light", 1440], ["dark", 320]] as const) {
    await page.emulateMedia({ colorScheme: scheme });
    await page.setViewportSize({ width, height: 850 });
    await accessible(page, scheme);
    if (process.env.SHOTS) await page.screenshot({ path: `${process.env.SHOTS}/beside-new-${width}.png` });
  }
  await page.keyboard.press("Escape");
  for (const [scheme, width] of [["dark", 320], ["light", 1440]] as const) {
    await page.emulateMedia({ colorScheme: scheme });
    await page.setViewportSize({ width, height: 850 });
    await add.scrollIntoViewIfNeeded();
    await accessible(page, scheme);
    if (process.env.SHOTS) await page.screenshot({ path: `${process.env.SHOTS}/beside-add-${width}.png` });
    if (process.env.SHOTS) await page.locator(".form .file-note").scrollIntoViewIfNeeded();
    if (process.env.SHOTS) await page.screenshot({ path: `${process.env.SHOTS}/beside-form-${width}.png` });
  }
});

test("a demo on this computer sends nothing away and does not ask", async ({ page, demo }) => {
  await page.goto(`${demo}/?pipeline=order_fulfillment.yaml`);
  await expect(page.locator(".add-input")).toBeVisible();
  await expect(page.locator(".file-note")).toHaveCount(0);
  const chooser = page.waitForEvent("filechooser");
  await page.locator(".add-input label").click();
  await chooser;
  await expect(notice(page)).toBeHidden();
});

for (const [scheme, width] of [["light", 1440], ["dark", 320]] as const)
  test(`the notice can be read by all, ${scheme} at ${width}`, async ({ page, demo }) => {
    await page.emulateMedia({ colorScheme: scheme });
    await page.setViewportSize({ width, height: 700 });
    await remote(page, demo);
    await page.locator(".add-input label").click();
    await expect(notice(page)).toBeVisible();
    await accessible(page, scheme);
    if (process.env.SHOTS) await page.screenshot({ path: `${process.env.SHOTS}/notice-${scheme}.png` });
  });
