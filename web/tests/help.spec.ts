import { edits } from "../src/diff";
// Help while a pipeline is being changed: what a value gives before it is
// applied, problems in plain words, and which records a change affects.
import type { Page } from "@playwright/test";
import { reads } from "../src/Formula";
import { failing, fault, meant, namedAt, stopped, untold, waits } from "../src/faults";
import { fieldsSince } from "../src/fields";
import { usedLater } from "../src/lineage";
import { namesField } from "../src/renames";
import { removed } from "../src/StageForm";
import type { View } from "../src/lineage";
import { read } from "../src/pipeline";
import type { Counted } from "../src/api";
import { accessible, expect, test } from "./server";

const button = (page: Page, name: string | RegExp) => page.getByRole("button", { name, exact: typeof name === "string" });
const row = (page: Page, stage: string) => page.locator(".steps > li", { has: page.locator(".stage-name strong", { hasText: new RegExp(`^${stage}$`) }) });
const details = (page: Page) => page.getByRole("region", { name: "Details" });

async function form(page: Page, demo: string, step: string) {
  await page.goto(`${demo}/?pipeline=order_fulfillment.yaml`);
  await expect(page.locator(".headline")).toBeVisible();
  await row(page, step).locator(".stage-name").click();
  await button(page, "Form").click();
}

test("messages of the engine are said in plain words", () => {
  const says = (message: string, fields: string[] = []) => fault(message, () => fields).says;
  expect(says(`E203 CXL name resolution failed in "clean": unresolved identifier 'unitprice'`, ["quantity", "unit_price"])).toBe("clean uses unitprice, which no step before it provides. Did you mean unit_price?");
  expect(says(`E203 CXL name resolution failed in "clean": unresolved identifier 'a1'; unresolved identifier 'b1'\nE304 combine "find" where-clause references unknown field \`x.c\``, ["a2"])).toBe("clean uses a1 and b1, which no step before it provides.");
  expect(says(`E200 CXL type error in "clean": arithmetic operator cannot combine operands of type String and Int; field 'code' is declared as String in schema but used as Numeric here`)).toBe("clean uses code as a number, but it is text.");
  expect(says(`E200 CXL type error in "clean": cannot compare String and Int with an ordering operator`)).toBe("clean compares text and a whole number, which do not go together.");
  expect(says(`E200 CXL type error in "clean": cannot mix decimal and float without an explicit cast; field 'price' is declared as Decimal in schema but used as Float here`)).toBe(
    "clean mixes an exact decimal number, price, with one that is not exact. Turn one of them into the other, with .to_decimal() or .to_float().",
  );
  expect(says(`E200 CXL type error in "clean": cannot mix decimal and float without an explicit cast; field 'a' is declared as Float in schema but used as Decimal here`)).toBe(
    "clean mixes an exact decimal number with one that is not exact. Turn one of them into the other, with .to_decimal() or .to_float().",
  );
  expect(says(`E203 CXL name resolution failed in "clean": unknown vars key '$vars.limt'`)).toBe("clean uses the shared setting limt, which this pipeline does not have.");
  expect(says(`E001 duplicate node name: "clean"`)).toBe("Two steps are called clean. Give one of them another name.");
  expect(says(`E001 composition node "tidy": body file ./a.comp.yaml declares duplicate node name: "clean"`)).toBe("Two of the shared steps in tidy are called clean. Give one of them another name.");
  expect(says(`E202 CXL parse error in "clean": expected ')', got Newline`)).toBe("An expression in clean cannot be read. A closing bracket is missing on the same line.");
  expect(says("E304 combine \"find\" where-clause references unknown field `orders.nope`")).toBe("find matches records by orders.nope, which does not arrive there.");
  expect(says("E308 combine \"find\" cxl body references unknown field `orders.sum`")).toBe("find uses orders.sum, which does not arrive there.");
  expect(says(`E004 node "a" input "b" references an undeclared node`)).toBe("a reads from b, which is not in this pipeline.");
  const lost = fault(`E004 at line 53: combine "find" input 'shops' references undeclared upstream "shosp"`);
  expect(lost.says).toBe("find reads from shosp, which is not in this pipeline.");
  const file = `nodes:\n  - type: combine\n    name: find\n    input:\n      shosp: sales\n      shops: shosp\n    config: {}\n`;
  expect(namedAt(file, read(file)!.stages[0], lost)).toBe(file.lastIndexOf("shosp"));
  expect(says("YAML parse error: error: line 56 column 14: unknown variant `frist`, expected one of `first`, `all`, `collect`")).toBe("Line 56: frist cannot be used here. Use first, all or collect.");
  expect(says("YAML parse error: error: line 56 column 14: unknown variant `~`, expected one of `first`, `all`, `collect`")).toBe("Line 56: an empty value cannot be used here. Use first, all or collect.");
  // A rule inside a step has a name of its own there.
  expect(fault(`E203 CXL name resolution failed in "tidy:big:drop_group_when": unresolved identifier 'nope'`).step).toBe("tidy");
  expect(says(`E202 CXL parse error in "clean": expected ')', got Ident("b")`)).toBe("An expression in clean cannot be read. Something is missing or in the wrong place.");
  expect(fault(`E203 CXL name resolution failed in "framed:footer.end": unresolved identifier 'qtyy'`, (step) => (step === "framed" ? ["qty"] : []))).toMatchObject({ step: "framed", says: "framed uses qtyy, which no step before it provides. Did you mean qty?" });
  // A name is never offered in place of itself.
  expect(says(`E203 CXL name resolution failed in "clean": unresolved identifier 'net'`, ["net"])).toBe("clean uses net, which no step before it provides.");
  // What is not known is left as it is.
  expect(says("E999 something new\nmore")).toBe("E999 something new");
  expect(says(`E200 CXL type error in "clean": window mismatch`)).toContain("window mismatch");
  expect(meant("qty", ["quantity", "unit_price"])).toBeUndefined();
});

test("a problem is placed where the step uses the name", () => {
  const text = `nodes:
  - type: transform
    name: gross
    description: About gross and tax
    input: tax
    config:
      cxl: |
        emit gross = price * 2 # needs tax
        emit note = "tax"
        emit net = gross - tax
  - type: route
    name: split
    input: gross
    config:
      conditions:
        big: "note == 'tax' and tax > 1"
      default: small
`;
  const { stages } = read(text)!;
  const line = (stage: number, name: string, steps = false) => text.slice(0, namedAt(text, stages[stage], { says: "", names: [name], steps })).split("\n").at(-1);
  expect(line(0, "gross")).toBe("        emit net = ");
  expect(line(0, "tax")).toBe("        emit net = gross - ");
  expect(line(0, "tax", true)).toBe("    input: ");
  expect(line(1, "tax")).toBe(`        big: "note == 'tax' and `);
  expect(namedAt(text, stages[0], { says: "", names: ["nope"] })).toBeUndefined();
  // Settings, branches and fixed words can have the same name as a field.
  const whole = `nodes:
  - type: route
    name: split
    input: a
    config:
      mode: exclusive
      conditions: { urgent: "n > 1", big: "urgent > 3 and mode > 1", exclusive: 'default' }
      default: small
`;
  const [split] = read(whole)!.stages;
  const placed = (name: string) => namedAt(whole, split, { says: "", names: [name] });
  expect(placed("urgent")).toBe(whole.indexOf("urgent > 3"));
  expect(placed("mode")).toBe(whole.indexOf("mode > 1"));
  expect(placed("default")).toBe(whole.indexOf("default'"));
  expect(placed("exclusive")).toBeUndefined();
  const block = `nodes:
  - type: transform
    name: t
    input: a
    config:
      cxl: |
        # it isn't cxl
        emit both = { cxl: 1, other: cxl }
`;
  expect(namedAt(block, read(block)!.stages[0], { says: "", names: ["cxl"] })).toBe(block.indexOf("cxl }"));
  // Inside its brackets the name of a value is right.
  const each = block.replace("emit both = { cxl: 1, other: cxl }", "emit each one in [1, 2] { emit part = one }\n        emit sum = one").replace("# it isn't cxl\n        ", "");
  const marked = (text: string) => namedAt(text, read(text)!.stages[0], { says: "", names: ["one"] });
  expect(marked(each)).toBeUndefined();
  expect(marked(each.replace("part = one }", "part = 1 }"))).toBe(each.replace("part = one }", "part = 1 }").indexOf("one\n"));
  // It is not known which of several uses is wrong.
  const twice = text.replace("gross - tax", "gross - tax + gross");
  const [one] = read(twice)!.stages;
  expect(namedAt(twice, one, { says: "", names: ["gross"] })).toBe(twice.indexOf("gross - tax"));
  expect(namedAt(twice, one, { says: "", names: ["gross"], any: true })).toBeUndefined();
});

test("a formula tells which fields it reads", () => {
  expect(reads('r.price * x.price.round(1) + tax.round(2) + round(n) + "a.b" # c')).toEqual([{ of: "r", field: "price" }, { of: "x", field: "price" }, { field: "tax" }, { field: "n" }]);
  expect(reads("$vars.limit")).toEqual([]);
});

test("records that a formula would stop are counted", () => {
  const stage = (outcomes: object[], received: number) => ({ outcomes, received }) as Counted;
  expect(stopped(stage([{ kind: "passed", total: 3 }], 3))).toBeUndefined();
  expect(stopped(stage([{ kind: "passed", total: 3 }, { kind: "stopped", total: 2, category: "type_coercion_failure", field: "x" }], 5))).toBe("2 of 5 records would stop here: x could not be worked out.");
  expect(stopped(stage([{ kind: "stopped", total: 5, category: "type_coercion_failure", field: "x" }], 5))).toBe("All 5 records would stop here: x could not be worked out.");
});

test("a formula says what it gives before it is applied", async ({ page, demo }) => {
  await form(page, demo, "normalize_fields");
  const box = page.getByLabel("Value of line_total");
  const says = page.locator(".formula", { has: box }).getByRole("status");
  await box.fill("quantity * unit_price * ");
  await page.getByRole("group", { name: "Fields to use" }).getByRole("button", { name: "quantity", exact: true }).click();
  await expect(box).toHaveValue("quantity * unit_price * quantity");
  await expect(says).toHaveText("First record: quantity 5, unit_price 29.99 gives 749.75");
  await expect(page.locator("header")).toContainText("Saved");
  // A name that no step provides is not put in place.
  await box.fill("quantity * unitprice");
  await expect(says).toHaveText("Not applied. normalize_fields uses unitprice, which no step before it provides. Did you mean unit_price?");
  await box.press("Enter");
  await expect(page.locator("header")).toContainText("Saved");
  await box.fill("quantity / 0");
  await expect(says).toContainText("would stop here: line_total could not be worked out. It divides by zero.");
  await box.fill("quantity.rond(2)");
  await expect(says).toContainText("It uses a function that Clinker does not have.");
  await box.press("Escape");
  await expect(box).toHaveValue("quantity * unit_price");
  await box.fill("quantity * unit_price * 2");
  await box.press("Enter");
  await expect(page.locator("header")).toContainText("Unsaved draft");
});

test("a formula with an unknown name waits for the answer before it is applied", async ({ page, demo }) => {
  await form(page, demo, "normalize_fields");
  const box = page.getByLabel("Value of line_total");
  const says = page.locator(".formula", { has: box }).locator(".says");
  await box.fill("quantity * unitprice");
  await box.press("Enter");
  await expect(says).toContainText(/^(Checking|Not applied)/);
  await expect(says).toContainText("Not applied. normalize_fields uses unitprice");
  // Leaving the box says the same, and applies nothing.
  await box.fill("quantity * unitprize");
  await page.getByRole("heading", { name: "Fields it sets" }).click();
  await expect(says).toContainText("Not applied. normalize_fields uses unitprize");
  await expect(page.locator("header")).toContainText("Saved");
  // Without an answer it is applied, as where tests are not available.
  await page.route("**/demo/trial/start", (r) => r.fulfill({ status: 500, json: {} }));
  await box.fill("quantity * unit_prices");
  await box.press("Enter");
  await expect(page.locator("header")).toContainText("Unsaved draft");
});

test("a formula tells nothing of a record that is left out", async ({ page, demo }) => {
  await page.route("**/demo/examples", async (r) => {
    const reply = await r.fetch();
    const all = (await reply.json()) as { document: { text: string } }[];
    for (const { document } of all) document.text = document.text.replace(/^( +)emit line_total = quantity \* unit_price$/m, "$1filter quantity != 5\n$&\n$1emit quantity = quantity * 1000");
    await r.fulfill({ json: all });
  });
  await form(page, demo, "normalize_fields");
  const box = page.getByLabel("Value of quantity");
  await box.fill("quantity * 100");
  await expect(page.locator(".formula", { has: box }).locator(".says")).toHaveText(/^Record 2: quantity (\d+) gives \1(00)$/);
});

test("a formula waits until it is known whether the pipeline had a problem", async ({ page, demo }) => {
  await page.route("**/demo/examples", async (r) => {
    const reply = await r.fetch();
    const all = (await reply.json()) as { document: { text: string } }[];
    for (const { document } of all) document.text = document.text.replace("line_total = quantity * unit_price", "line_total = quantty * unitprice");
    await r.fulfill({ json: all });
  });
  await page.route("**/demo/compile", async (r) => {
    await new Promise((go) => setTimeout(go, 3000));
    await r.continue().catch(() => {});
  });
  await page.goto(`${demo}/?pipeline=order_fulfillment.yaml`);
  await row(page, "normalize_fields").locator(".stage-name").click();
  await button(page, "Form").click();
  const box = page.getByLabel("Value of line_total");
  await box.fill("quantity * unitprice");
  await box.press("Enter");
  await expect(page.locator(".formula", { has: box }).locator(".says")).toHaveText(/unitprice|Checking/);
  await expect(page.locator("header")).toContainText("Unsaved draft");
  await expect(box).toHaveValue("quantity * unitprice");
});

test("a new step can have a formula of several lines", async ({ page, demo }) => {
  await form(page, demo, "normalize_fields");
  await button(page, "Add a step after this one").click();
  await button(page, "Calculate a field").click();
  await page.getByLabel("New field").fill("twice");
  await page.getByLabel("How it is worked out").fill("match {\nquantity > 4 => 10,\n_ => 2\n}");
  await expect(page.locator(".panel .says")).toHaveText("First record: quantity 5 gives 10");
  await button(page, "Add step").click();
  await expect(page.locator("header")).toContainText("Unsaved draft");
  await expect(page.locator(".run")).toContainText("Nothing was written");
});

test("a formula for a field that is set again later claims no result", async ({ page, demo }) => {
  await page.route("**/demo/examples", async (r) => {
    const reply = await r.fetch();
    const all = (await reply.json()) as { document: { text: string } }[];
    for (const { document } of all) document.text = document.text.replace(/^( +)emit line_total = quantity \* unit_price$/m, "$1emit line_total = quantity\n$&");
    await r.fulfill({ json: all });
  });
  await form(page, demo, "normalize_fields");
  const box = (n: number) => page.locator(".formula", { has: page.getByLabel("Value of line_total") }).nth(n);
  await box(1).getByRole("textbox").focus();
  await expect(box(1).locator(".says")).toHaveText("First record: quantity 5, unit_price 29.99 gives 149.95");
  await box(0).getByRole("textbox").focus();
  await expect(box(0).getByRole("group", { name: "Fields to use" })).toBeVisible();
  await page.waitForTimeout(1000);
  await expect(box(0).locator(".says")).toHaveText("");
});

test("a sample answers for one step, keeps nothing and refuses an unknown one", async ({ page, demo }) => {
  await page.goto(`${demo}/?pipeline=order_fulfillment.yaml`);
  await expect(page.locator(".headline")).toBeVisible();
  const answers = await page.evaluate(async () => {
    const post = (path: string, body: unknown) => fetch(path, { method: "POST", headers: { "content-type": "application/json", "x-klinx": "1" }, body: JSON.stringify(body) });
    const { document } = (await (await post("/api/v1/demo/examples", {})).json()).find((d: { document: { id: { path: string } } }) => d.document.id.path === "order_fulfillment.yaml");
    const start = async (sample: string) => {
      const response = await post("/api/v1/demo/trial/start", { document: document.id, text: document.text, sample });
      return { status: response.status, body: response.ok ? await response.json() : undefined };
    };
    return [await start("normalize_fields"), await start("nope")];
  });
  expect(answers[0].status).toBe(200);
  expect(Object.keys(answers[0].body)).toEqual(["sample"]);
  expect(answers[0].body.sample.stage.name).toBe("normalize_fields");
  expect(answers[1].status).toBe(400);
});

test("a formula that would fail the whole run says so", async ({ page, demo }) => {
  await page.route("**/demo/examples", async (route) => {
    const response = await route.fetch();
    const all = await response.json();
    const { document } = all.find((d: { document: { id: { path: string } } }) => d.document.id.path === "order_fulfillment.yaml");
    document.text = document.text.replace("strategy: continue", "strategy: fail_fast");
    await route.fulfill({ response, json: all });
  });
  await form(page, demo, "normalize_fields");
  const box = page.getByLabel("Value of line_total");
  await box.fill("quantity / 0");
  await expect(page.locator(".formula", { has: box }).locator(".says")).toContainText("The run would fail. The value of line_total divides by zero, here or in another step.");
});

test("a formula can be changed where the data cannot be tested", async ({ page, demo }) => {
  await page.goto(`${demo}/?pipeline=invoice_daily_rollup.yaml`);
  await expect(page.locator(".run")).toContainText("could not be");
  await row(page, "daily_totals").locator(".stage-name").click();
  await button(page, "Form").click();
  const box = page.getByLabel("Value of invoice_count");
  await box.fill("count(invoice_id) + 1");
  await page.waitForResponse((r) => r.url().endsWith("trial/start"));
  await box.press("Enter");
  await expect(page.locator("header")).toContainText("Unsaved draft");
  await expect(page.locator(".formula", { has: box }).locator(".says")).toHaveText("");
});

test("a new field or step waits until its names are known", async ({ page, demo }) => {
  await form(page, demo, "normalize_fields");
  await button(page, "Add a field").click();
  await page.getByLabel("New field").fill("twice");
  await page.getByLabel("Value", { exact: true }).fill("quantty * 2");
  await expect(button(page, "Add field")).toBeDisabled();
  await expect(page.locator(".panel .says")).toContainText("Did you mean quantity?");
  await expect(button(page, "Add field")).toBeDisabled();
  await page.getByLabel("Value", { exact: true }).fill("quantity * 2");
  await expect(button(page, "Add field")).toBeEnabled();
  await button(page, "Cancel").click();
  await button(page, "Add a step after this one").click();
  await button(page, "Calculate a field").click();
  await page.getByLabel("New field").fill("twice");
  await page.getByLabel("How it is worked out").fill("quantty * 2");
  await expect(page.locator(".panel .says")).toContainText("Did you mean quantity?");
  await expect(button(page, "Add step")).toBeDisabled();
  await page.getByLabel("How it is worked out").fill("quantity * 2");
  await expect(button(page, "Add step")).toBeEnabled();
});

test("a word before a bracket is a name too unless it works out a total", async ({ page, demo }) => {
  await form(page, demo, "normalize_fields");
  const box = page.getByLabel("Value of line_total");
  await box.fill("round(quantity)");
  await box.press("Enter");
  await expect(page.locator(".formula", { has: box }).locator(".says")).toContainText("Not applied. normalize_fields uses round");
  await expect(page.locator("header")).toContainText("Saved");
});

for (const [to, leave] of [
  ["another step", (page: Page) => row(page, "orders").locator(".stage-name").click()],
  ["the YAML", (page: Page) => button(page, "YAML").click()],
  ["the records", (page: Page) => button(page, "Records").click()],
] as const)
  test(`a formula is kept when someone goes on to ${to} at once`, async ({ page, demo }) => {
    await form(page, demo, "product_lookup");
    await page.getByLabel("Value of is_high_value").fill("orders.line_total >= 100");
    await leave(page);
    await expect(page.locator("header")).toContainText("Unsaved draft");
    if (to === "another step") await expect(row(page, "orders").locator(".stage-name")).toHaveAttribute("aria-pressed", "true");
    // Also before it is known whether a name in it arrives.
    await page.reload();
    await form(page, demo, "product_lookup");
    await page.getByLabel("Value of is_high_value").fill("orders.line_totl >= 100");
    await leave(page);
    await expect(page.locator("header")).toContainText("Unsaved draft");
    await expect(page.locator("body")).toContainText("orders.line_totl");
  });

test("a formula can be begun from an example", async ({ page, demo }) => {
  await form(page, demo, "normalize_fields");
  await button(page, "Add a field").click();
  await expect(page.getByLabel("New field")).toBeFocused();
  await page.getByLabel("New field").fill("twice");
  await page.getByLabel("Value", { exact: true }).focus();
  await button(page, "Join two texts").click();
  await expect(page.locator(".panel .says")).toContainText("gives");
  await button(page, "Add field").click();
  await expect(page.getByLabel("Value of twice")).toBeVisible();
  await expect(button(page, "Add a field")).toBeFocused();
});

test("a formula in a look-up tells only values that it is sure of", async ({ page, demo }) => {
  await form(page, demo, "product_lookup");
  await button(page, "Add a field").click();
  await page.getByLabel("New field").fill("twice");
  const box = page.getByLabel("Value", { exact: true });
  const says = page.locator(".panel .says");
  await box.fill("orders.quantity * 2");
  await expect(says).toHaveText("First record: orders.quantity 5 gives 10");
  await box.fill("products.product_code");
  await expect(says).toHaveText("First record: PROD-A");
  await button(page, "Cancel").click();
  // The same goes for a field under the pointer.
  await button(page, "YAML").click();
  const over = async (text: string, word: string) => {
    const at = await page.locator(".cm-line", { hasText: text }).first().evaluate((e, word) => {
      const range = document.createRange();
      const walk = document.createTreeWalker(e, NodeFilter.SHOW_TEXT);
      for (let node = walk.nextNode(); node; node = walk.nextNode()) {
        const at = node.textContent!.lastIndexOf(word);
        if (at < 0) continue;
        range.setStart(node, at);
        range.setEnd(node, at + word.length);
        return range.getBoundingClientRect().toJSON() as DOMRect;
      }
    }, word);
    await page.mouse.move(at!.x + 8, at!.y + 8);
    return page.locator(".cm-about");
  };
  await expect(await over("orders.product_code == products.product_code", "product_code")).toHaveText("product_code: text");
  await page.mouse.move(5, 5);
  await expect(await over("emit order_id = orders.order_id", "order_id")).toHaveText(/^order_id: .*First record here: 1$/);
});

test("a total is tried before it is applied too", async ({ page, demo }) => {
  await page.goto(`${demo}/?pipeline=layout_benchmark_order_lifecycle.yaml`);
  await expect(page.locator(".headline")).toBeVisible();
  await row(page, "category_totals").locator(".stage-name").click();
  await button(page, "YAML").click();
  await page.locator(".cm-line", { hasText: "emit total_sales = sum(line_total)" }).click();
  await page.keyboard.press("End");
  await page.keyboard.press("Backspace");
  await page.keyboard.type(" * 2)");
  await expect(page.locator(".run")).toContainText("Your unsaved draft");
  await button(page, "Form").click();
  const box = page.getByLabel("Value of total_sales");
  const says = page.locator(".formula", { has: box }).locator(".says");
  await box.focus();
  await expect(says).toHaveText(/^First group: [\d.]+$/);
  await box.fill("sum(line_totl * 2)");
  await box.press("Enter");
  await expect(says).toHaveText("Not applied. category_totals uses line_totl, which no step before it provides. Did you mean line_total?");
  await expect(box).toHaveAttribute("aria-invalid", "true");
});

test("a new step is tried before it is added", async ({ page, demo }) => {
  await form(page, demo, "orders");
  await button(page, "Add a step after this one").click();
  await expect(button(page, "Keep some records")).toBeFocused();
  const panel = page.getByRole("region", { name: "New step" });
  await panel.getByRole("combobox", { name: "Field", exact: true }).selectOption("quantity");
  await panel.getByLabel("Comparison").selectOption(">");
  await panel.getByLabel("Value", { exact: true }).fill("3");
  await expect(panel).toContainText(/With the test data: \d passed, \d left out by the filter\./);
  await button(page, "Cancel").click();
  await expect(button(page, "Add a step after this one")).toBeFocused();
  await button(page, "Add a step after this one").click();
  await button(page, "Group and total").click();
  await expect(panel).toContainText("Choose which records belong to one group.");
  await expect(button(page, "Add step")).toBeDisabled();
  await expect(panel.getByRole("checkbox", { checked: true })).toHaveCount(1);
  await panel.getByLabel("One group for each").selectOption("product_code");
  await expect(panel).toContainText("Adding this would stop the pipeline from running.");
  await expect(panel).toContainText(/normalize_fields uses .*, which no step before it provides\./);
});

test("a new total does not warn of a field that it makes again", async ({ page, demo }) => {
  await page.route("**/demo/examples", async (r) => {
    const reply = await r.fetch();
    const all = (await reply.json()) as { document: { id: { path: string }; text: string } }[];
    for (const { document } of all)
      document.text = document.text
        .replace(/^( +)emit total_sales = sum\(line_total\)$/m, "$&\n$1emit record_count = count(*)")
        .replace("\nerror_handling:", `
  - type: transform
    name: some
    input: category_totals
    config:
      cxl: |
        filter record_count > 0 and total_sales > 0

error_handling:`);
    await r.fulfill({ json: all });
  });
  await page.goto(`${demo}/?pipeline=layout_benchmark_order_lifecycle.yaml`);
  await row(page, "category_totals").locator(".stage-name").click();
  await button(page, "Form").click();
  await button(page, "Add a step after this one").click();
  await button(page, "Group and total").click();
  const panel = page.getByRole("region", { name: "New step" });
  await panel.getByLabel("One group for each").selectOption({ index: 1 });
  await expect(panel).toContainText("some uses total_sales, which will no longer arrive from here.");
  await expect(panel).not.toContainText("record_count, which");
});

test("a step stays open when its problem is solved, and the keyboard stays with it", async ({ page, demo }) => {
  await page.goto(`${demo}/?pipeline=order_fulfillment.yaml`);
  await expect(page.locator(".headline")).toBeVisible();
  await button(page, "Change what happens").press("Enter");
  await expect(page.locator(".form :focus")).toBeVisible();
  await page.getByRole("radio", { name: /Leave the record out/ }).check();
  await expect(page.locator(".run")).toContainText("Your unsaved draft");
  await expect(row(page, "product_lookup").getByRole("region", { name: "Details" })).toBeVisible();
});

test("removing a field says what still uses it", async ({ page, demo }) => {
  await form(page, demo, "normalize_fields");
  await button(page, "Remove line_total").press("Enter");
  await expect(details(page)).toContainText("line_total removed. product_lookup uses it.");
  await expect(page.getByRole("heading", { name: "Fields it sets" })).toBeFocused();
  await expect(row(page, "product_lookup").locator(".stage-problem")).toContainText("product_lookup uses orders.line_total, which does not arrive there.");
  await row(page, "product_lookup").getByText("Message from Clinker").click();
  await expect(row(page, "product_lookup").locator(".stage-problem .code")).toContainText("E308");
  await details(page).getByRole("button", { name: "Undo" }).click();
  await expect(page.locator("header")).toContainText("Saved");
});

test("the fields of a draft with a problem are those it still has", () => {
  const old = `nodes:
  - type: source
    name: sales
    config:
      schema:
        - { name: shop, type: string }
        - { name: price, type: int }
  - type: transform
    name: clean
    input: sales
    config:
      cxl: |
        emit net = price * 2
        emit shop = shop
  - type: transform
    name: more
    input: clean
    config:
      cxl: |
        emit twice = net * 2
  - type: aggregate
    name: shops
    input: more
    config:
      group_by: [shop]
      cxl: |
        emit total = sum(twice)
`;
  const typed = (...all: string[]) => all.map((f) => ({ name: f.split(":")[0], type: f.split(":")[1] }));
  const known = {
    text: old,
    fields: new Map([
      ["sales", typed("shop:String", "price:Int")],
      ["clean", typed("shop:String", "price:Int", "net:Int")],
      ["more", typed("shop:String", "price:Int", "net:Int", "twice:Int")],
      ["shops", typed("shop:String", "total:Int")],
    ]),
  };
  const since = (text: string) => fieldsSince(known, text, read(text), (s) => typed(...(s.name === "sales" && text.includes("name: cost") ? ["shop:string", "cost:int"] : ["shop:string", "price:int"])));
  expect(since(old)).toEqual(known.fields);
  const has = (text: string, step: string) => since(text).get(step)?.map((f) => f.name);
  const removed = old.replace("        emit net = price * 2\n", "");
  expect(has(removed, "clean")).toEqual(["shop", "price"]);
  expect(has(removed, "more")).toEqual(["shop", "price", "twice"]);
  const renamed = old.replace("emit net", "emit nett");
  expect(has(renamed, "more")).toEqual(["shop", "price", "twice", "nett"]);
  // The type of a formula is not known once it can be another.
  expect(since(renamed).get("more")).toEqual([{ name: "shop" }, ...typed("price:Int"), { name: "twice" }, { name: "nett" }]);
  expect(has(old.replace("name: price,", "name: cost,"), "more")).toEqual(["shop", "net", "twice", "cost"]);
  expect(has(old.replace("[shop]", "[price]"), "shops")).toEqual(["total", "price"]);
  const added = old.replace("input: more", "input: next") + `  - type: transform
    name: next
    input: more
    config:
      cxl: |
        emit third = twice
`;
  expect(has(added, "next")).toEqual(["shop", "price", "net", "twice", "third"]);
});

test("a removed field is not offered in its own place", async ({ page, demo }) => {
  await page.goto(`${demo}/?pipeline=layout_benchmark_order_lifecycle.yaml`);
  await expect(page.locator(".headline")).toBeVisible();
  await row(page, "normalize_orders").locator(".stage-name").click();
  await button(page, "Form").click();
  await button(page, "Remove line_total").click();
  await expect(page.locator(".stage-problem").first()).toContainText("uses line_total, which no step before it provides.");
  await expect(page.locator("body")).not.toContainText("Did you mean line_total?");
});

test("long names of fields fit a narrow screen", async ({ page, demo }) => {
  await page.setViewportSize({ width: 320, height: 800 });
  const long = "customer_shipping_address_postal_code_of_order";
  await page.route("**/demo/examples", async (route) => {
    const response = await route.fetch();
    const all = await response.json();
    const { document } = all.find((d: { document: { id: { path: string } } }) => d.document.id.path === "order_fulfillment.yaml");
    document.text = document.text.replaceAll("line_total", long);
    await route.fulfill({ response, json: all });
  });
  const fits = async (where: string) => expect(await page.evaluate(() => document.documentElement.scrollWidth), where).toBeLessThanOrEqual(320);
  await form(page, demo, "normalize_fields");
  await page.getByLabel(`Value of ${long}`).focus();
  await fits("a formula");
  await button(page, "Add a field").click();
  await page.getByLabel("Value", { exact: true }).focus();
  await expect(page.getByRole("group", { name: "Fields to use" }).last()).toBeVisible();
  await fits("a new field");
  await button(page, "Cancel").click();
  await button(page, "Add a step after this one").click();
  for (const kind of ["Keep some records", "Calculate a field", "Look up", "Group and total", "Write an output"]) {
    await button(page, kind).click();
    if (kind === "Calculate a field") await page.getByLabel("How it is worked out").focus();
    if (kind === "Group and total") await page.getByLabel("One group for each").selectOption(long);
    await fits(kind);
  }
  await button(page, "Cancel").click();
  await button(page, `Remove ${long}`).click();
  await expect(page.locator(".stage-problem").first()).toBeVisible();
  await fits("a problem");
});

test("a change names some of the records it affects", async ({ page, demo }) => {
  await form(page, demo, "normalize_fields");
  await page.getByLabel("Value of line_total").fill("quantity * unit_price * 2");
  await page.getByLabel("Value of line_total").press("Enter");
  await expect(page.locator(".run")).toContainText("Your unsaved draft");
  await button(page, /^Review/).click();
  const step = (name: string) => details(page).locator(".compared > tbody", { has: page.getByRole("button", { name, exact: true }) });
  const some = details(page).getByRole("region", { name: "Some of the records that differ at normalize_fields" });
  await expect(step("normalize_fields").locator("th").first()).toContainText("you changed this");
  await expect(some.locator("thead")).toHaveText(/record.*order_id.*line_total.*quantity.*unit_price/);
  await expect(some.locator("tbody tr").first()).toHaveText(/1 of orders.*149\.95 → 299\.9/);
  // Later steps tell only when asked.
  await expect(details(page).locator(".examples")).toHaveCount(1);
  await step("priority_report").getByRole("button", { name: /show some/ }).click();
  await expect(details(page).locator(".examples")).toHaveCount(2);
});

test("a change shows from and to, and where records go now", async ({ page, demo }) => {
  await form(page, demo, "product_lookup");
  await page.getByRole("radio", { name: /Leave the record out/ }).check();
  await expect(page.locator(".run")).toContainText("Your unsaved draft");
  await button(page, /^Review/).click();
  const rows = details(page).locator(".compared > tbody > tr:not(:has(.shown))");
  // As many as the counts in Steps say, before and after.
  await expect(rows.filter({ has: page.getByRole("button", { name: "product_lookup", exact: true }) })).toHaveText(/product_lookup.*54−1/);
  await expect(rows.filter({ hasText: "left out, no match" })).toHaveText(/01\+1/);
  await expect(rows.filter({ hasText: "no match found" })).toHaveText(/10−1/);
  await expect(details(page).locator(".examples .goes").first()).toHaveText("no match found → left out, no match");
  // A record that is gone further on is told as it was.
  const report = rows.filter({ has: page.getByRole("button", { name: "priority_report", exact: true }) });
  await expect(report).toHaveText(/21−1/);
  await report.getByRole("button", { name: /^Show some/ }).click();
  await expect(details(page).getByRole("region", { name: /differ at priority_report/ })).toContainText("no longer comes here");
});

test("the editor marks what differs from the saved file", async ({ page, demo }) => {
  await form(page, demo, "normalize_fields");
  await page.getByLabel("Value of line_total").fill("quantity * unit_price * 2");
  await page.getByLabel("Value of line_total").press("Enter");
  await button(page, "YAML").click();
  await expect(page.locator(".cm-came")).toHaveText(/emit line_total = .*\* 2/);
  await expect(page.locator(".cm-edits .came")).toHaveAttribute("title", /^Before: emit line_total = quantity/);
  await accessible(page, "a marked line");
  await button(page, "Undo").click();
  await expect(page.locator(".cm-came")).toHaveCount(0);
});

test("changed lines know what they were, and gone ones where they stood", () => {
  const told = (before: string, after: string) => {
    const { came, gone } = edits(before, after);
    return [[...came], [...gone]];
  };
  expect(told("a\nb\nc\nd", "a\nB\nc\nd")).toEqual([[[2, "b"]], []]);
  expect(told("a\nb\nc\nd", "a\nb\nx\nc\nd")).toEqual([[[3, undefined]], []]);
  expect(told("a\nb\nc\nd", "a\nd")).toEqual([[], [[2, ["b", "c"]]]]);
  expect(told("a\nb", "a")).toEqual([[], [[2, ["b"]]]]);
  // One more above, and one fewer below it.
  expect(told("a\nb\nc\nd", "x\na\nb\nd")).toEqual([[[1, undefined]], [[4, ["c"]]]]);
});

test("only the steps behind a branch count as later ones", () => {
  const edge = (from_node: number, to_node: number, kind: string) => ({ from_node, from_field: "price", to_node, to_field: "price", kind });
  const view = { stages: ["split", "cheap", "dear", "sums"].map((id) => ({ id })), field_edges: [edge(0, 1, "passthrough"), edge(1, 3, "computed"), edge(0, 2, "computed")] } as unknown as View;
  expect(usedLater(view, "split", "price")).toEqual(["dear", "sums"]);
  expect(usedLater(view, "split", "price", ["cheap"])).toEqual(["sums"]);
  expect(usedLater(view, "split", "price", ["dear"])).toEqual(["dear"]);
  // A step that writes the field on by name stops working without it.
  expect(usedLater(view, "split", "price", undefined, (step) => step === "cheap")).toEqual(["cheap", "dear", "sums"]);
  expect(usedLater(view, "new", "price")).toBeUndefined();
  expect(removed("price", usedLater(undefined, "split", "price"))).toBe("price removed. Which steps use it is not known yet.");
});

test("a step that only writes a field on names it", () => {
  const text = `nodes:
  - { type: source, name: a }
  - { type: source, name: b }
  - type: transform
    name: same
    input: a
    config:
      cxl: |
        emit price = price
        # total is told in a note
        emit label = "total"
        emit count = 1
  - type: combine
    name: find
    input: { l: a, r: b }
    config:
      where: "l.id == r.id"
      cxl: |
        emit price = r.price
  - type: sink
    name: out
    input: same
    config:
      sort_order: [day]
      split: { max_records: 1, group_key: zone }
      mapping:
        - Cost: price
`;
  const pipeline = read(text)!;
  const names = (step: string, from: string, field: string) => namesField(text, pipeline.stages.find((s) => s.name === step)!, from, field);
  expect(names("same", "a", "price")).toBe(true);
  for (const field of ["total", "label", "count"]) expect(names("same", "a", field), field).toBe(false);
  expect(names("find", "b", "price")).toBe(true);
  expect(names("find", "a", "price")).toBe(false);
  expect(names("out", "same", "price")).toBe(true);
  expect(names("out", "same", "day")).toBe(true);
  expect(names("out", "same", "Cost")).toBe(false);
  // A field that is only written on is not used there. One to sort by is.
  const used = (step: string, from: string, field: string, all = text) => namesField(all, read(all)!.stages.find((s) => s.name === step)!, from, field, true);
  expect(used("same", "a", "price")).toBe(false);
  expect(used("find", "b", "price")).toBe(false);
  expect(used("find", "b", "id")).toBe(true);
  expect(used("out", "same", "price")).toBe(false);
  expect(used("out", "same", "day")).toBe(true);
  expect(used("out", "same", "zone")).toBe(true);
  for (const [line, is] of [["emit price = price emit x = 1", false], ["emit price = price * 2", true], ["emit cost = price", true], ["emit $record.kept = price", true], ['emit note = price == ""', true]] as const)
    expect(used("same", "a", "price", text.replace("emit price = price\n", `${line}\n`)), line).toBe(is);
});

test("a step that only writes a removed field on is told too", async ({ page, demo }) => {
  await form(page, demo, "products");
  await expect(page.locator(".run")).toContainText("Nothing was written");
  await button(page, "Remove product_name").click();
  await expect(details(page)).toContainText("product_name removed. product_lookup uses it.");
});

test("a value that fails the run elsewhere is not put down to the formula", async ({ page, demo }) => {
  await page.route("**/demo/examples", async (route) => {
    const response = await route.fetch();
    const all = await response.json();
    const { document } = all.find((d: { document: { id: { path: string } } }) => d.document.id.path === "order_fulfillment.yaml");
    document.text = document.text.replace("strategy: continue", "strategy: fail_fast").replace("emit quantity = orders.quantity", "emit quantity = orders.quantity / 0");
    expect(document.text).toContain("orders.quantity / 0");
    await route.fulfill({ response, json: all });
  });
  await page.goto(`${demo}/?pipeline=order_fulfillment.yaml`);
  await row(page, "normalize_fields").locator(".stage-name").click();
  await button(page, "Form").click();
  await page.getByLabel("Value of line_total").fill("quantity * unit_price * 2");
  await expect(page.locator(".formula .says", { hasText: "The run would fail." })).toContainText("The run would fail. The value of quantity divides by zero.");
  // The engine does not always say which one it was.
  expect(failing("evaluation error: division by zero")).toBe("A value divides by zero, here or in another step.");
});

test("a run that fails keeps the message of the engine", async ({ page, demo }) => {
  await form(page, demo, "product_lookup");
  await page.getByRole("radio", { name: /Fail the whole run/ }).check();
  await expect(page.locator(".run")).toContainText("This run would fail.");
  await page.locator(".run").getByText("Message from Clinker").click();
  await expect(page.locator(".run .original")).toContainText("E319");
});

test("records from before a change that cannot be tested say so", async ({ page, demo }) => {
  await form(page, demo, "product_lookup");
  await page.route("**/demo/trial/start", (r) => r.fulfill({ status: 500, json: {} }));
  await page.getByRole("radio", { name: /Leave the record out/ }).check();
  await expect(page.locator(".run")).toContainText("The test did not run.");
  await expect(page.locator(".choice .hint")).toHaveCount(0);
  await button(page, "Records").click();
  await expect(details(page)).toContainText("These records are from before your latest change.");
});

test("the YAML says what is wrong below the line, and what a field is", async ({ page, demo }) => {
  await page.goto(`${demo}/?pipeline=order_fulfillment.yaml`);
  await expect(page.locator(".headline")).toBeVisible();
  await button(page, "YAML").click();
  const line = page.locator(".cm-line", { hasText: "emit line_total = quantity * unit_price" }).first();
  await line.click();
  const word = await line.evaluate((e) => {
    const range = document.createRange();
    const walk = document.createTreeWalker(e, NodeFilter.SHOW_TEXT);
    for (let node = walk.nextNode(); node; node = walk.nextNode()) {
      const at = node.textContent!.indexOf("unit_price");
      if (at < 0) continue;
      range.setStart(node, at);
      range.setEnd(node, at + 10);
      return range.getBoundingClientRect().toJSON() as DOMRect;
    }
  });
  await page.mouse.move(word!.x + 20, word!.y + 8);
  await expect(page.locator(".cm-about")).toHaveText(/^unit_price: a number.*First record here: 29\.99$/);
  await page.keyboard.press("End");
  await page.keyboard.type("s");
  // The step after it cannot be judged yet, which is no second mistake.
  await expect(page.locator(".cm-says").last()).toHaveText("product_lookup cannot be checked until normalize_fields is put right.");
  await expect(page.locator(".cm-says").first()).toHaveText("normalize_fields uses unit_prices, which no step before it provides. Did you mean unit_price?");
  await expect(page.locator(".cm-problem").first()).toHaveText("unit_prices");
});

test("a step after a wrong one is unchecked only where its fields are not known", () => {
  const pipeline = read(`nodes:
  - { type: source, name: a }
  - { type: source, name: b }
  - { type: transform, name: clean, input: a }
  - { type: route, name: split, input: clean, config: { conditions: { big: x }, default: small } }
  - { type: merge, name: both, inputs: [split.big, b] }
  - { type: merge, name: other, inputs: [b, split.big] }
  - { type: combine, name: find, input: { l: both, r: b } }
  - { type: combine, name: found, input: { l: other, r: b } }
`)!;
  const step = (name: string) => pipeline.stages.find((s) => s.name === name)!;
  const wrong = (name: string) => untold(pipeline, [fault(`E203 CXL name resolution failed in "${name}": unresolved identifier 'z'`)]);
  const lacks = (name: string, field: string) => fault(`E304 combine "${name}" where-clause references unknown field \`${field}\``);
  expect(waits(lacks("find", "l.x"), step("find"), wrong("clean"))).toBe("clean");
  // The other input is known, and so is the one that a merge takes its fields from.
  expect(waits(lacks("find", "r.x"), step("find"), wrong("clean"))).toBeUndefined();
  expect(waits(lacks("found", "l.x"), step("found"), wrong("clean"))).toBeUndefined();
  // A look-up that is wrong itself, and a shared step with a fault in its file.
  expect(waits(lacks("find", "l.x"), step("find"), untold(pipeline, [lacks("clean", "l.q")]))).toBe("clean");
  expect(waits(lacks("find", "l.x"), step("find"), untold(pipeline, [], ["clean"]))).toBe("clean");
  expect(waits(lacks("find", "l.x"), step("find"), wrong("a"))).toBeUndefined();
  // A wrong split still says which fields it has.
  expect(waits(lacks("find", "l.x"), step("find"), wrong("split (branch big)"))).toBeUndefined();
  expect(waits(fault(`E004 at line 9: combine "find" input 'l' references undeclared upstream "bth"`), step("find"), wrong("clean"))).toBeUndefined();
});

test("a mistake after a wrong split is told as what it is", async ({ page, demo }) => {
  await page.goto(`${demo}/?pipeline=layout_benchmark_order_lifecycle.yaml`);
  await expect(page.locator(".headline")).toBeVisible();
  await button(page, "YAML").click();
  // Only the lines in view are drawn.
  await page.locator(".cm-scroller").evaluate((e) => (e.scrollTop = e.scrollHeight * 0.2));
  await page.locator(".cm-line", { hasText: 'high_value: "line_total >= 500"' }).click();
  await page.keyboard.press("End");
  await page.keyboard.press("ArrowLeft");
  await page.keyboard.type(" + totl");
  await page.locator(".cm-line", { hasText: /^\s*emit line_total = line_total$/ }).last().click();
  await page.keyboard.press("End");
  await page.keyboard.type("s");
  await expect(page.locator(".cm-says", { hasText: /_work uses line_totals, which no step before it provides\. Did you mean line_total\?/ })).toHaveCount(1);
  await expect(page.locator(".cm-says", { hasText: "cannot be checked" })).toHaveCount(0);
  await expect(page.locator(".cm-problem", { hasText: "line_totals" })).toHaveCount(1);
});

for (const colorScheme of ["light", "dark"] as const)
  for (const width of [1440, 320])
    test(`help is readable for everyone in ${colorScheme} at ${width}`, async ({ page, demo }) => {
      await page.setViewportSize({ width, height: 900 });
      await page.emulateMedia({ colorScheme });
      await form(page, demo, "normalize_fields");
      await page.getByLabel("Value of line_total").fill("quantity * unit_price * 2");
      await expect(page.locator(".formula .says strong")).toBeVisible();
      await accessible(page, "a formula");
      await page.getByLabel("Value of line_total").press("Enter");
      await expect(page.locator(".run")).toContainText("Your unsaved draft");
      await button(page, /^Review/).click();
      await expect(page.locator(".examples tbody tr").first()).toBeVisible();
      await accessible(page, "examples");
      await button(page, "Steps").click();
      await button(page, "Form").click();
      await button(page, "Remove line_total").click();
      await expect(page.locator(".stage-problem").first()).toBeVisible();
      await accessible(page, "a removed field");
      await button(page, "Add a step after this one").click();
      await button(page, "Group and total").click();
      await accessible(page, "a new step");
      await button(page, "YAML").click();
      await expect(page.locator(".cm-says").first()).toBeVisible();
      await accessible(page, "the YAML");
    });
