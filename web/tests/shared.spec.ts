import type { Page } from "@playwright/test";
import type { Counted } from "../src/api";
import { find } from "../src/Inside";
import { read } from "../src/pipeline";
import { sharedFile } from "../src/schemas";
import { answered, broke, ending, reason } from "../src/words";
import { accessible, expect, test } from "./server";

const button = (page: Page, name: string | RegExp) => page.getByRole("button", { name, exact: true });
const row = (page: Page, step: string) => page.locator(".steps > li", { has: page.locator(".stage-name strong", { hasText: new RegExp(`^${step}$`) }) });
const tag = (page: Page, step: string) => page.locator(".tag", { has: page.locator("> span:first-child", { hasText: new RegExp(`^${step}$`) }) });

/** Opens the demo with calls of calls, after changing its files. */
async function open(page: Page, demo: string, change: (path: string, text: string) => string = (_, text) => text) {
  await page.route("**/demo/examples", async (r) => {
    const all = (await (await r.fetch()).json()) as { document: { id: { path: string }; text: string } }[];
    for (const { document } of all) document.text = change(document.id.path, document.text);
    await r.fulfill({ json: all });
  });
  await page.goto(`${demo}/?pipeline=customer_nested.yaml`);
  await expect(page.locator(".run")).toContainText(/Nothing was written|would fail/);
}
async function look(page: Page, step: string) {
  await row(page, step).locator(".stage-name").click();
  await button(page, `Look inside ${step}`).click();
  await expect(page.locator(".inside h2")).toHaveText(step);
}

/** The inner call cannot turn a name into a number, and a step waits for it. */
const failing = (path: string, text: string) =>
  path.endsWith("/clean_names.comp.yaml")
    ? text.replace("emit full_name", "emit n = first_name.to_int()\n        emit full_name")
    : path.endsWith("/format_names.comp.yaml")
      ? `${text.replace("cleaned: nested", "cleaned: later").trimEnd()}\n  - { type: transform, name: later, input: nested, config: { cxl: "emit z = 1" } }\n`
      : text;

test("a file of shared steps is found from the file that runs it", () => {
  const step = (use: string) => read(`nodes:\n  - { type: composition, name: a, input: b, use: ${use}, inputs: { x: b } }\n`)!.stages[0];
  expect(sharedFile(step("./lib/a.comp.yaml"))).toBe("lib/a.comp.yaml");
  expect(sharedFile(step("./b.comp.yaml"), "lib/a.comp.yaml")).toBe("lib/b.comp.yaml");
  expect(sharedFile(step("./../b.comp.yaml"), "lib/a.comp.yaml")).toBeUndefined();
  expect(sharedFile(step("/etc/b.comp.yaml"))).toBeUndefined();
  const body = "_compose:\n  name: a\n  inputs: { x: { schema: [] } }\n  outputs: { y: last }\nnodes:\n  - { type: transform, name: last, input: x, config: { cxl: 'emit n = 1' } }\n";
  const pipeline = read(`nodes:\n  - { type: composition, name: a, input: b, use: ./a.comp.yaml, inputs: { x: b } }\n`);
  const call = find(pipeline, { "a.comp.yaml": body }, ["a"])!;
  expect(call.steps.stages.map((s) => [s.name, s.given])).toEqual([["x", "b"], ["last", undefined]]);
  expect(call.steps.gives).toEqual([["y", "last"]]);
  expect(find(pipeline, {}, ["a"])).toBeUndefined();
  expect(find(pipeline, { "a.comp.yaml": body }, ["a", "last"])).toBeUndefined();
});

test("a step that never ran is told from one that ran on nothing", () => {
  const step = (state: Counted["state"], total: number, seen = true) => ({ name: state, state, seen, outcomes: [{ total }] }) as Counted;
  expect(answered(step("finished", 0))).toBe(true);
  expect(ending(step("finished", 0))).toBeUndefined();
  expect(answered(step("finished", 0, false))).toBe(false);
  expect(ending(step("finished", 0, false))!.short).toBe("not counted");
  expect(answered(step("never", 0))).toBe(false);
  expect(ending(step("never", 0))!.short).toBe("did not run");
  expect(ending(step("stopped", 4))!.says).toContain("not all records");
  const counted = new Map([step("finished", 1), step("failed", 0), step("never", 0)].map((s) => [s.name, s]));
  expect(broke("combine 'never' failed", [...counted.keys()], counted)).toBe("failed");
  expect(reason(`in composition "a": in composition "b": row 1: no`)).toBe("In a › b: row 1: no");
});

test("the steps inside a call have their own numbers, also in a call in there", async ({ page, demo }) => {
  await open(page, demo, (path, text) => (path.endsWith("/clean_names.comp.yaml") ? text.replace("emit full_name", 'filter last_name != "Lee"\n        emit full_name') : text));
  await expect(row(page, "alternate_names")).toContainText("8 passed");
  await look(page, "primary_names");
  await expect(page.locator(".inside")).toContainText("8 came in and 7 went back.");
  await expect(row(page, "names")).toContainText("8 read");
  await expect(row(page, "trim_first")).toContainText("8 passed");
  await expect(row(page, "nested")).toContainText("7 passed");
  await accessible(page, "inside a call");
  await look(page, "nested");
  await expect(page.locator(".inside")).toContainText("go back to primary_names");
  await expect(row(page, "normalize_names")).toContainText("1 left out by the filter");
  await row(page, "normalize_names").getByRole("button", { name: /left out/ }).click();
  await expect(page.locator(".details")).toContainText("grace");
  await expect(page.locator(".picked-out")).toContainText("1 of 8");
  await button(page, "Graph").click();
  await expect(page.locator(".card", { hasText: "normalize_names" })).toContainText("7 others passed");
  await button(page, "Show all").click();
  await button(page, "3D").click();
  await expect(tag(page, "normalize_names")).toContainText("7");
  // The other call of the same file kept all of its records.
  await button(page, "customer_nested.yaml").click();
  await button(page, "Steps").click();
  await expect(row(page, "primary_names")).toHaveAttribute("data-on", "true");
  await look(page, "alternate_names");
  await expect(page.locator(".inside")).toContainText("8 came in and 8 went back.");
});

test("a run that fails inside a call shows where, and what never ran", async ({ page, demo }) => {
  await open(page, demo, failing);
  await expect(page.locator(".run")).toContainText("In primary_names › nested:");
  await expect(row(page, "primary_names")).toHaveAttribute("data-on", "true");
  await expect(row(page, "primary_names")).toContainText("The run failed here.");
  await expect(row(page, "primary_output")).toContainText("Did not run");
  await look(page, "primary_names");
  await expect(row(page, "trim_first")).toContainText("8 passed");
  await expect(row(page, "nested")).toContainText("The run failed here.");
  await expect(row(page, "later")).toContainText("Did not run");
  await button(page, "Graph").click();
  await expect(page.locator(".card", { hasText: "later" })).toContainText("Did not run");
  await button(page, "3D").click();
  await expect(tag(page, "later")).toContainText("did not run");
  await expect(tag(page, "nested")).toContainText("The run failed here");
});

test("a step that ran on nothing shows 0", async ({ page, demo }) => {
  await open(page, demo, (path, text) => (path === "customer_nested.yaml" ? text.replace("emit first_name = first_name\n", 'filter first_name == "nobody"\n        emit first_name = first_name\n') : failing(path, text)));
  // Nothing comes to the step that would fail.
  await look(page, "primary_names");
  await expect(row(page, "nested")).toContainText("0 passed");
  await expect(row(page, "nested")).not.toContainText("Did not run");
  await button(page, "3D").click();
  await expect(tag(page, "nested")).toContainText("0");
});

test("a rejected record leads to the step inside the call", async ({ page, demo }) => {
  await open(page, demo, (path, text) => (path === "customer_nested.yaml" ? `${text}error_handling: { strategy: continue }\n` : failing(path, text)));
  await button(page, "Rejected").click();
  await expect(page.locator(".kinds")).toContainText("primary_names › nested › normalize_names");
  await accessible(page, "rejected inside a call");
  await button(page, "Look inside primary_names › nested").click();
  await expect(page.locator(".inside h2")).toHaveText("nested");
  await expect(row(page, "normalize_names")).toHaveAttribute("data-on", "true");
  await expect(row(page, "normalize_names")).toContainText("8 stopped");
});

test("shared steps that are not there are named", async ({ page, demo }) => {
  await page.route("**/demo/examples", async (r) => {
    const all = (await (await r.fetch()).json()) as { document: { id: { path: string } } }[];
    await r.fulfill({ json: all.filter((e) => !e.document.id.path.endsWith("/clean_names.comp.yaml")) });
  });
  await page.goto(`${demo}/?pipeline=customer_nested.yaml`);
  await expect(page.locator(".run")).toContainText("The shared steps in compositions/clean_names.comp.yaml could not be opened");
  await expect(row(page, "primary_names")).toBeVisible();
});
