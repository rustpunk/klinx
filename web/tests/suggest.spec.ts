// Names that are offered while the YAML is typed.
import type { Page } from "@playwright/test";
import { read } from "../src/pipeline";
import { offers } from "../src/suggest";
import { accessible, expect, test } from "./server";

const FILE = `pipeline:
  name: demo
  vars:
    limit: { type: int, default: 3 }
nodes:
  - type: source
    name: sales
    config:
      schema:
        - { name: shop, type: string }
  - name: shops
    type: source
    config:
      path: x.csv
  - type: transform
    name: clean
    description: |
      input: s
    input: sales
    config:
      cxl: |
        let half = price / 2
        emit net = price * 2
        emit code = shop
  - type: route
    name: split
    input: clean
    config:
      conditions:
        big: "net > 10"
      default: small
  - type: combine
    name: find
    input:
      a: split.big
      b: shops
    config:
      where: "a.shop == b.shop"
  - type: aggregate
    name: totals
    input: find
    config:
      group_by: [shop]
      cxl: |
        emit n = count(*)
  - type: sink
    name: out
    input: totals
    config:
      sort_order:
        - field: shop
      mapping:
        - Shop: shop
`;
const FIELDS: { [step: string]: { name: string; type?: string }[] } = {
  sales: [{ name: "shop", type: "string" }, { name: "price", type: "float?" }, { name: "Two words" }],
  shops: [{ name: "shop", type: "string" }, { name: "town", type: "string" }],
};
const fieldsOf = (step: string) => FIELDS[step] ?? [{ name: "shop", type: "string" }, { name: "net", type: "float" }];

/** What is offered after a part of the file and some more text. */
function after(until: string, typed: string, asked = false, file = FILE) {
  const end = file.indexOf(until) + until.length;
  expect(file).toContain(until);
  return offers(file.slice(0, end) + typed, read(FILE)!, fieldsOf, asked)?.names.map((n) => n.name);
}

test("a place in the text is offered the names that can stand there", () => {
  // Fields that arrive, names given above, and settings. A field that is set
  // here is known only in the next steps.
  expect(after("emit code = ", "s")).toEqual(["shop", "price", "half", "$vars.limit"]);
  expect(after("let half = price / 2", "\n          + s")).toEqual(["shop", "price", "$vars.limit"]);
  expect(after("emit code = shop", " + $vars.")).toEqual(["$vars.limit"]);
  expect(after('big: "', "n")).toEqual(["shop", "net", "$vars.limit"]);
  expect(after('where: "', "a.shop == b.")).toEqual(["b.shop", "b.town"]);
  expect(after("group_by: [", "shop, n")).toEqual(["shop", "net"]);
  expect(after("- field: ", "s")).toEqual(["shop", "net"]);
  expect(after("sort_order:\n", "        - { order: desc, field: n")).toEqual(["shop", "net"]);
  expect(after("config:\n      conditions:", ` { big: "net > 1, or n`)).toEqual(["shop", "net", "$vars.limit"]);
  expect(after("- Shop: ", "s")).toEqual(["shop", "net"]);
  // Steps, without those that already read from this one.
  expect(after("name: clean\n    description: |\n      input: s\n    input: ", "s")).toEqual(["sales", "shops"]);
  expect(after("a: ", "s")).toEqual(["sales", "shops", "clean", "split.big", "split.small"]);
  // A name that is complete is left as it is, that of a split too.
  expect(after("a: ", "spli")).toContain("split.big");
  for (const typed of ["split", "split.big", "shops"]) expect(after("a: ", typed), typed).toBeUndefined();
});

test("nothing is offered where a name would be wrong", () => {
  // A new name, a text, a comment, a function, a number, or a whole name.
  for (const typed of ["\n        emit s", '"s', "shop # s", "shop.s", "1", "shop"]) expect(after("emit code = ", typed), typed).toBeUndefined();
  expect(after("cxl: |\n        ", "s")).toBeUndefined();
  expect(after("description: |\n      ", "input: s")).toBeUndefined();
  expect(after("default: ", "s")).toBeUndefined();
  expect(after("name: totals\n    ", "in")).toBeUndefined();
  expect(after("mapping:\n        - ", "Sh")).toEqual(["shop", "net"]);
  expect(after("mapping:\n        - Shop: shop\n", "other:\n  input: s")).toBeUndefined();
  // The name of a setting, a word of the language, or a step on one line.
  for (const typed of ["- { fi", "- { field: shop, ord", "- { field: shop } "]) expect(after("sort_order:\n", `        ${typed}`), typed).toBeUndefined();
  for (const word of ["or", "and", "then", "not", "true"]) expect(after("emit code = shop ", word, false, FILE.replace("emit code = shop", "emit code = shop ")), word).toBeUndefined();
  expect(after("nodes:\n", "  - { type: transform, name: clean, input: c")).toBeUndefined();
  // Before the first letter only when it is asked for.
  expect(after("emit code = ", "")).toBeUndefined();
  expect(after("emit code = ", "", true)).toContain("price");
});

test("only names that the engine reads there are offered", () => {
  const cxl = "group_by: [shop]\n      cxl: |\n        ";
  // Outside its totals a group has only the values that make it.
  expect(after(cxl, "emit z = 1 + s")).toEqual(["shop"]);
  expect(after(cxl, "emit z = sum(n")).toEqual(["shop", "net", "$vars.limit"]);
  expect(after(cxl, "emit z = sum(net) + s")).toEqual(["shop"]);
  expect(after(cxl, "emit z = sum(\n          (net + 1) * s")).toEqual(["shop", "net", "$vars.limit"]);
  expect(after(cxl, "let part = net\nlet more = p".replace("\n", "\n        "))).toEqual(["shop", "net", "part", "$vars.limit"]);
  expect(after(cxl, "filter n")).toEqual(["shop", "net", "$vars.limit"]);
  // A complete name is not replaced, also one that cannot be used there.
  expect(after(cxl, "let ne = net\n        emit z = ne")).toBeUndefined();
  expect(after(cxl, "emit z = net")).toBeUndefined();
  // The same goes for the rule that removes a group, and other places have rules of their own.
  const cull = (rule: string) => `  - type: cull\n    name: some\n    input: clean\n    config:\n      partition_by: [shop]\n      rules:\n        - drop_group_when: "${rule}`;
  const culled = read(FILE.replace("  - type: route", `${cull('count(*) > 1"')}\n  - type: route`))!;
  const rule = (typed: string) => offers(FILE.slice(0, FILE.indexOf("  - type: route")) + cull(typed), culled, fieldsOf, false)?.names.map((n) => n.name);
  expect(rule("count(*) > s")).toEqual(["shop"]);
  expect(rule("sum(n")).toEqual(["shop", "net", "$vars.limit"]);
  expect(after("emit code = shop", "\n        distinct by s")).toEqual(["shop", "price", "half"]);
  const windowed = read(FILE.replace("      cxl: |", "      analytic_window: { group_by: [shop] }\n      cxl: |"))!;
  expect(offers(FILE.slice(0, FILE.indexOf("emit code = ") + 12) + "s", windowed, fieldsOf, false)?.names.map((n) => n.name)).toEqual(["shop", "price", "$vars.limit"]);
  // Several lines of an expression in one of YAML.
  // Names that an expression cannot read, also of settings.
  const odd = read(FILE.replace("limit: {", "max-age: { type: int }\n    match: { type: int }\n    limit: {"))!;
  expect(offers(FILE.slice(0, FILE.indexOf("emit code = ") + 12) + "$vars.", odd, fieldsOf, false)?.names.map((n) => n.name)).toEqual(["$vars.limit"]);
  // A look-up knows no input there, and an envelope writes groups of settings.
  expect(after('where: "a.shop == b.shop"', "\n      cxl: |\n        distinct by s")).toBeUndefined();
  const framed = read(`${FILE}\n  - type: envelope\n    name: framed\n    body: clean\n    config: {}\n`)!;
  const frame = (typed: string) => offers(`${FILE}\n  - type: envelope\n    name: framed\n    body: clean\n    config:\n${typed}`, framed, fieldsOf, false)?.names.map((n) => n.name);
  expect(frame("      header:\n        Head: s")).toBeUndefined();
  expect(frame("      header:\n        Head:\n          day: $v")).toEqual(["$vars.limit"]);
  expect(frame("      footer:\n        End:\n          all: sum(p")).toEqual(["shop", "net"]);
  expect(frame("      footer:\n        End: { all: sum(price), more: p")).toBeUndefined();
  // Where only an operator, an equals sign or a new name can stand.
  for (const typed of ["emit a = shop s", "emit a = (price + 1) s", 'emit a = "x" s', "emit a s", "let a s", "fn s"]) expect(after("emit code = shop", `\n        ${typed}`), typed).toBeUndefined();
  for (const typed of ["emit a = not s", "emit a = if s", "emit a = if true then s", "filter s", "emit a = price > 1 and s", 'emit a = "x" + s', "emit a = [x for x in s"]) expect(after("emit code = shop", `\n        ${typed}`), typed).toContain("shop");
  // The order of a window names its fields one level deeper.
  const sorted = (typed: string) => after("input: sales\n    config:", `\n      analytic_window:\n        group_by: [shop]\n        sort_by:${typed}`);
  expect(sorted("\n          - s")).toBeUndefined();
  expect(sorted(" [s")).toBeUndefined();
  expect(sorted("\n          - field: s")).toEqual(["shop", "price"]);
  // A comment is no part of a name or a kind.
  const noted = FILE.replace("- type: transform\n    name: clean", "- type: transform # tidy\n    name: clean # up").replace("type: aggregate", "type: 'aggregate' # sums");
  const inNoted = (upTo: string, typed: string, asked = false) => offers(noted.slice(0, noted.indexOf(upTo) + upTo.length) + typed, read(noted)!, fieldsOf, asked)?.names.map((n) => n.name);
  expect(inNoted("name: clean # up\n", "    input: s")).toEqual(["sales", "shops"]);
  expect(inNoted("group_by: [shop]\n      cxl: |\n        ", "emit z = n")).toEqual(["shop"]);
  // Nor is a step offered to itself where its name stands below.
  expect(after("  - type: transform\n", "    input: s")).toEqual(["sales", "shops"]);
  // At the start of a statement only a word such as emit can stand.
  expect(after("emit code = shop", "\n        ", true)).toBeUndefined();
  expect(after("emit code = shop", "\n        emit each one in shop.split(1) {\n          ", true)).toBeUndefined();
  expect(after("emit code = shop", "\n        emit a = [\n          ", true)).toContain("shop");
  // The kind of a step can stand below what is typed.
  const below = `nodes:\n  - name: totals\n    input: find\n    config:\n      group_by: [shop]\n      cxl: |\n        emit z = n`;
  expect(offers(below, read(FILE)!, fieldsOf, false)?.names.map((n) => n.name)).toEqual(["shop"]);
  const line = (typed: string) => after("input: sales\n    config:", `\n      cxl: "let q = shop\\n${typed}`);
  expect(line("emit s")).toBeUndefined();
  expect(line("emit a = s")).toEqual(["shop", "price", "q", "$vars.limit"]);
  // YAML takes these for true or false.
  const short = (step: string) => (step === "find" ? [{ name: "n" }, { name: "no" }, { name: "note" }] : fieldsOf(step));
  expect(offers(FILE.slice(0, FILE.indexOf("group_by: [") + 11) + "no", read(FILE)!, short, true)?.names.map((n) => n.name)).toEqual(["note"]);
  // Words of the language, although a field has that name.
  const own = (step: string) => (step === "sales" ? [...FIELDS.sales, { name: "match" }, { name: "by" }] : fieldsOf(step));
  expect(offers(FILE.slice(0, FILE.indexOf("emit code = ") + 12) + "s", read(FILE)!, own, false)?.names.map((n) => n.name)).toEqual(["shop", "price", "half", "$vars.limit"]);
  // Where a module or a new name belongs, and settings with fixed words.
  for (const typed of ["use s", "emit each s", "emit a = [1 for s", "emit a = [sh for sh in shop.split(1) if sh", "distinct s", "emit a = { s", "emit a = { x: price, s", "emit a = { x: { y: 1 }, s"]) expect(after("emit code = shop", `\n        ${typed}`), typed).toBeUndefined();
  for (const typed of ["emit a = { x: s", "emit a = { x: [1, s", "emit a = { x: 1 }.y + s", "emit a = match { s", "emit a = match shop { price => s"]) expect(after("emit code = shop", `\n        ${typed}`), typed).toContain("shop");
  const each = "\n        emit each one in shop.split(1) {\n          ";
  expect(after("emit code = shop", `${each}emit a = o`)).toContain("one");
  expect(after("emit code = shop", `${each}emit a = one\n        }\n        emit b = o`)).not.toContain("one");
  // A name given between the braces is known only there too.
  const twice = `${each}let part = one\n          emit each two in part.split(2) {\n            let piece = two\n            emit c = piece\n`;
  expect(after("emit code = shop", `${twice}            emit d = p`)).toEqual(expect.arrayContaining(["part", "piece", "price"]));
  expect(after("emit code = shop", `${twice}          }\n          emit d = p`)).toEqual(["shop", "price", "half", "one", "part", "$vars.limit"]);
  expect(after("emit code = shop", `${twice}          }\n        }\n        emit d = p`)).toEqual(["shop", "price", "half", "$vars.limit"]);
  expect(after("emit code = shop", `${each}emit a = one\n        }\n        emit each two in shop.split(1) {\n          emit b = o`)).not.toContain("one");
  expect(after("emit code = shop", `\n        let kind = match shop {\n          "a" => 1,\n        }\n        emit b = k`)).toContain("kind");
  expect(after("path: x.csv", "\n      files:\n        sort_by: s")).toBeUndefined();
  expect(after("path: x.csv", "\n      sort_order: [s")).toEqual(["shop", "town"]);
  expect(after("input: sales\n    config:", "\n      log:\n        - when: s")).toBeUndefined();
  expect(after("input: sales\n    config:", "\n      log:\n        - condition: s")).toContain("price");
});

async function typing(page: Page, demo: string) {
  await page.goto(`${demo}/?pipeline=order_fulfillment.yaml`);
  await expect(page.locator(".headline")).toBeVisible();
  await page.getByRole("button", { name: "YAML", exact: true }).click();
  await page.locator(".cm-line", { hasText: "emit line_total = quantity * unit_price" }).first().click();
  await page.keyboard.press("End");
}
const list = (page: Page) => page.getByRole("listbox", { name: "Names" });

test("a name is taken with Enter or Tab, and Enter is a new line after a whole name", async ({ page, demo }) => {
  await typing(page, demo);
  const line = page.locator(".cm-activeLine");
  await page.keyboard.type(" + quan");
  await expect(list(page).getByRole("option").first()).toContainText("quantity");
  await expect(list(page).getByRole("option").first()).toContainText("number");
  await page.waitForTimeout(100);
  await page.keyboard.press("Enter");
  await expect(line).toHaveText(/emit line_total = quantity \* unit_price \+ quantity$/);
  await expect(list(page)).toHaveCount(0);
  await page.keyboard.type(" * unit_pri");
  await expect(list(page)).toBeVisible();
  await page.waitForTimeout(100);
  await page.keyboard.press("Tab");
  await expect(line).toHaveText(/\* unit_price$/);
  await page.keyboard.type(" - quantity");
  await expect(list(page)).toHaveCount(0);
  await page.keyboard.press("Enter");
  await expect(line).toHaveText(/^\s*$/);
  // Nothing is offered within a word, where its end would stay behind the name.
  await page.keyboard.type("emit part = unit_price");
  for (let i = 0; i < 5; i++) await page.keyboard.press("ArrowLeft");
  await page.keyboard.press("Control+Space");
  await page.waitForTimeout(300);
  await expect(list(page)).toHaveCount(0);
  await page.keyboard.press("End");
  await page.keyboard.press("Enter");
  // A word of the language is no beginning of a name.
  await page.keyboard.type("filter quantity > 1 or");
  await page.waitForTimeout(300);
  await expect(list(page)).toHaveCount(0);
  await page.keyboard.press("Enter");
  await expect(line).toHaveText(/^\s*$/);
  // Escape closes the list and leaves what was typed.
  await page.keyboard.type("emit again = uni");
  await expect(list(page)).toBeVisible();
  await page.keyboard.press("Escape");
  await expect(list(page)).toHaveCount(0);
  await expect(line).toHaveText(/emit again = uni$/);
});

for (const colorScheme of ["light", "dark"] as const)
  for (const width of [1440, 320])
    test(`the offered names are readable for everyone in ${colorScheme} at ${width}`, async ({ page, demo }) => {
      await page.setViewportSize({ width, height: 900 });
      await page.emulateMedia({ colorScheme });
      await typing(page, demo);
      await page.keyboard.type(" + ");
      await page.keyboard.press("Control+Space");
      await expect(list(page)).toBeVisible();
      if (process.env.SHOTS) await page.screenshot({ path: `${process.env.SHOTS}/${colorScheme}-${width}-all.png` });
      // The keys of the editor go through a long list, which the check for
      // areas that scroll cannot know. A short one does not scroll.
      await page.waitForTimeout(100);
      await page.keyboard.press("ArrowUp");
      await expect(list(page).getByRole("option").last()).toHaveAttribute("aria-selected", "true");
      await expect(list(page).getByRole("option").last()).toBeInViewport();
      await page.keyboard.type("q");
      await expect(list(page).getByRole("option")).toHaveCount(1);
      await accessible(page, "the offered names");
      const box = (await list(page).boundingBox())!;
      expect(box.x).toBeGreaterThanOrEqual(0);
      expect(box.x + box.width).toBeLessThanOrEqual(width);
      if (process.env.SHOTS) await page.screenshot({ path: `${process.env.SHOTS}/${colorScheme}-${width}.png` });
    });
