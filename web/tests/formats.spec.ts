import type { Page } from "@playwright/test";
import { readFileSync } from "node:fs";
import { accessible, expect, test } from "./server";

const button = (page: Page, name: string) => page.getByRole("button", { name, exact: true });
const row = (page: Page, stage: string) => page.locator(".steps > li", { has: page.locator(".stage-name strong", { hasText: new RegExp(`^${stage}$`) }) });
const asks = (page: Page) => page.getByRole("dialog", { name: /^Records of/ });

type Sent = string | Buffer;
async function begin(page: Page, demo: string, name: string, content: Sent) {
  await page.goto(`${demo}/?pipeline=order_fulfillment.yaml`);
  await button(page, "New pipeline").click();
  await page.getByRole("dialog").locator("input[type=file]").setInputFiles({ name, mimeType: "", buffer: Buffer.from(content as string) });
}

/** What the new pipeline says, after the test of it is over. */
async function written(page: Page) {
  await expect(page.locator(".run")).toContainText("Your new pipeline. Tested on every record");
  await button(page, "Save this pipeline").click();
  const file = page.waitForEvent("download");
  await button(page, "Download the pipeline").click();
  return readFileSync(await (await file).path(), "utf8");
}

/** Every record that reaches the output, cell by cell. */
async function result(page: Page) {
  await row(page, "result").locator(".stage-name").click();
  const table = page.getByRole("region", { name: "Details" }).locator("table").first();
  await expect(table).toBeVisible();
  return table.locator("tbody tr").evaluateAll((rows) => rows.map((r) => [...r.querySelectorAll("td")].map((c) => c.textContent!.trim())));
}

const ISA = "ISA*00*          *00*          *ZZ*SENDER         *ZZ*RECEIVER       *240101*1200*U*00401*000000001*0*P*:~";
const direct: [name: string, content: Sent, records: number, lines: string[]][] = [
  ["list.json", '\uFEFF[{"id":1,"who":{"name":"Ann","zip":"01"},"tags":["a","b"],"up":2.5},{"id":2,"who":{"name":"Bo"},"tags":[],"up":3,"x":null}]', 2, [
    "format: array", "{ name: who_name, source_name: \"who.name\", type: string }", "{ name: who_zip, source_name: \"who.zip\", type: { nullable: string } }", "{ name: tags, type: string, multiple: true }", "{ name: up, type: float }", "{ name: x, type: any }", "path: ./result.json",
  ]],
  ["lined.jsonl", '{"id":1,"mixed":"a"}\n\n{"id":2,"mixed":7}\n', 2, ["format: ndjson", "{ name: mixed, type: any }"]],
  ["one.json", '{"id":1}', 1, ["format: ndjson"]],
  // The browser rounds the large ones. The names are numbers to Clinker unless quoted.
  ["inf.jsonl", '{"id":9223372036854775807,"nan":9007199254740993,"small":9007199254740991,"huge":1e300}\n', 1, [
    'name: "inf"', "{ name: id, type: any }", '{ name: "nan", type: any }', "{ name: small, type: int }", "{ name: huge, type: float }",
  ]],
  ["wrapped.json", '{"meta":{"n":1},"data":{"rows":[{"id":1,"day":"2026-01-31"}]}}', 1, ["format: object", "record_path: data.rows", "{ name: day, type: date }"]],
  ["shop.xml", '<?xml version="1.0"?><shop xmlns:p="u"><p:order id="7"><who vip="yes">Ann &amp; Co</who><total cur="EUR">12.5</total><tag>a</tag><tag>b</tag></p:order><p:order id="8"><who><![CDATA[Bo]]></who><total>3</total><e/></p:order></shop>', 2, [
    "record_path: shop/order", '{ name: id, source_name: "@id", type: int }', '{ name: who_vip, source_name: "who.@vip", type: { nullable: string } }', "{ name: total, type: float }", "{ name: tag, type: { nullable: string }, multiple: true }", "path: ./result.xml",
  ]],
  // An element without a text counts as an empty value next to one that has it.
  ["notes.xml", '<orders><o id="1"><note lang="en"/><note>Hallo</note><at x="1"/></o><o id="2"><note>Hi</note><note>there</note><at x="2"/></o></orders>', 2, ["{ name: note, type: { nullable: string }, multiple: true }", '{ name: at_x, source_name: "at.@x", type: int }']],
  ["single.xml", "<file><order><id>1</id><note>x <b>y</b> z</note></order></file>", 1, ["record_path: file/order", "{ name: note, type: string, multiple: true }"]],
  // Clinker makes numbers of some of these codes before a field sees them.
  ["codes.xml", "<all>" + [["A12", "a", "007", "yes", "9223372036854775808"], ["100", "true", "012", "TRUE", "9223372036854775809"], ["1e5", "b", "7", "no", "x"]].map((r) => `<r>${r.map((v, i) => `<c${i}>${v}</c${i}>`).join("")}</r>`).join("") + "</all>", 3, [
    "{ name: c0, type: any }", "{ name: c1, type: any }", "{ name: c2, type: any } # Clinker reads 007 in XML as 7", "{ name: c3, type: string }", "{ name: c4, type: string }",
  ]],
  // Spaces stay in attributes and CDATA, and anything between two texts parts them.
  ["spaces.xml", '<all><r id="1" w="12 " xml:lang="en"><a>x<![CDATA[ y]]></a><b>1<!-- c -->2</b><c> 7 </c><d>&#32;3</d><e><![CDATA[ 4]]></e></r><r id="2" w="7"><a>z</a><b>3</b><c>8</c><d>4</d><e>5</e></r></all>', 2, [
    '{ name: id, source_name: "@id", type: int }', '{ name: w, source_name: "@w", type: any }', '{ name: xml_lang, source_name: "@xml:lang", type: { nullable: string } }', "{ name: a, type: string, multiple: true }", "{ name: b, type: int, multiple: true }", "{ name: c, type: int }", "{ name: d, type: any }", "{ name: e, type: any }",
  ]],
  ["old.csv", Buffer.from("city;n\nMalm\xf6;1\n", "latin1"), 1, ["encoding: iso-8859-1", 'delimiter: ";"']],
  ["order.x12", `${ISA}GS*PO*SENDER*RECEIVER*20240101*1200*1*X*004010~ST*850*0001~BEG*00*NE*PO12345**20240101~PO1*1*10*EA*9.99~SE*4*0001~GE*1*1~IEA*1*000000001~`, 3, ["type: x12", "{ name: e05, type: { nullable: string } }", "path: ./result.csv"]],
  ["order.edi", "UNB+UNOA:1+SENDER+RECEIVER+240101:1200+REF1'UNH+M1+ORDERS:D:96A:UN'BGM+220+12?+345'NAD+BY+ACME'UNT+4+M1'UNZ+1+REF1'", 3, ["type: edifact", "{ name: e02, type: { nullable: string } }"]],
  ["admit.hl7", "MSH|^~\\&|ADMIT|HOSP|REG|HOSP|20240101120000||ADT^A01|ADT0001|P|2.5\rEVN|A01|20240101120000\r\nPID|1||PATID123", 3, ["type: hl7", "{ name: f11, type: { nullable: string } }"]],
  ["pay.fin", "{1:F01BANKBEBBAXXX0000000000}{2:I103BANKDEFFXXXXN}{4:\r\n:20:REFERENCE12345\r\n:23B:CRED\r\n:32A:240101USD1000,00\r\n-}{5:{CHK:1234567890AB}}", 3, ["type: swift", "{ name: value, type: string }"]],
  ["bare.fin", "{4:\r\n:20:R\r\n:21:S\r\n-}\r\n", 2, ["type: swift", "{ name: value, type: string }"]],
];
for (const [name, content, records, lines] of direct)
  test(`a pipeline starts from ${name}`, async ({ page, demo }) => {
    await begin(page, demo, name, content);
    await expect(row(page, "result")).toContainText(`${records} would be written`);
    await expect(row(page, "result")).not.toContainText("problem");
    expect(await result(page)).toHaveLength(records);
    const text = await written(page);
    for (const line of lines) expect(text).toContain(line);
  });

/** The reading, the records, a line of the pipeline, and a value to find again. */
const mixes: [string, unknown[], string, string?][] = [
  ["entry of the list", [{ id: 1, a: [{ x: 1 }] }, { id: 2, a: 5 }], "{ name: a, type: any }"],
  ["entry of the list", [{ id: 1, a: [{ x: 1 }] }, { id: 2, a: [1, 2] }], "{ name: a, type: any }"],
  ["entry of the list", [{ id: 1, a: [{ x: 1 }] }, { id: 2, a: [] }, { id: 3, a: null }], "{ name: id, type: int }"],
  ["entry of a", [{ id: 1, a: [{ x: 1 }] }, { id: 2, a: 5 }], "{ name: a_x, "],
  ["entry of a", [{ id: 1, a: [{ x: 1 }] }, { id: 2, a: [[2]] }], "{ name: a, type: any }"],
  ["", [{ id: 1, a: [[1], [2]] }, { id: 2, a: 5 }], "{ name: a, type: any }"],
  ["", [{ id: 1, a: { x: 1 } }, { id: 2, a: 5 }], "{ name: a_x, "],
  ["", [{ id: 1, a: [1, 2] }, { id: 2, a: 5 }], "{ name: a, type: int, multiple: true }"],
  // A list of records below something that is nothing or a value elsewhere.
  ["entry of the list", [{ id: 1, c: { n: "A", o: [{ x: 1 }, { x: 2 }] } }, { id: 2, c: null }], '{ name: c_n, source_name: "c.n", type: { nullable: string } }'],
  ["entry of the list", [{ id: 1, c: { n: "A", o: [{ x: 1 }] } }, { id: 2, c: 5 }, { id: 3, c_value: 1 }], '{ name: c_value_2, source_name: "c", type: { nullable: int } }', "5"],
  ["entry of a", [{ id: 1, a: [{ n: "A", o: [{ x: 1 }] }] }, { id: 2, a: [] }], '{ name: a_n, source_name: "a.n", type: { nullable: string } }', "A"],
  ["entry of a", [{ id: 1, a: [{ n: "A", o: [{ x: 1 }] }] }, { id: 2, a: null }], '{ name: a_n, source_name: "a.n", type: { nullable: string } }', "A"],
  // The list keeps its name, so nothing else can have it.
  ["entry of the list", [{ id: 1, "line-items": 2, line_items: [{ sku: "a" }, { sku: "b" }] }], '{ name: line_items_2, source_name: "line-items", type: int }', "2"],
  ["entry of the list", [{ id: 1, order_lines: "z", order: { lines: [{ x: 1 }] } }], "{ name: order_lines, type: string }", "z"],
  // Clinker knows both by one name.
  ["", [{ id: 1, a: { b: 1 }, "a.b": 2 }, { id: 2, a: { b: 3 } }], '{ name: a_b, source_name: "a.b", type: int, multiple: true }'],
  ["", [{ id: 1, a: { b: [1, 2] }, "a.b": 3 }, { id: 2, "a.b": 4 }], '{ name: a_b, source_name: "a.b", type: any, multiple: true }'],
  // What an undeclared list is inside of is no name for a field either.
  ["entry of the list", [{ id: 1, "Ship to": "Rome", ship_to: { stops: [{ c: 1 }] } }], '{ name: ship_to_2, source_name: "Ship to", type: string }', "Rome"],
  ["entry of the list", [{ id: 1, order: { total: 5 }, order_total: { parts: [{ x: 1 }] } }], '{ name: order_total_2, source_name: "order.total", type: int }', "5"],
  // One list of records below another, and nothing beside a list.
  ["entry of the list", [{ id: 1, a: [{ x: 1 }], "a.b": [{ y: 2 }] }], "type: any }"],
  ["entry of the list", [{ id: 1, a: null, "a.b": [{ y: 2 }] }], "{ name: a_value, "],
];
for (const [reading, records, line, value] of mixes)
  test(`${reading || "all"} of ${JSON.stringify(records)} loses nothing`, async ({ page, demo }) => {
    await begin(page, demo, "mixed.json", JSON.stringify(records));
    if (reading) {
      await asks(page).getByRole("radio", { name: new RegExp(`^${reading} \\(`) }).check();
      await button(page, "Use this file").click();
    }
    await expect(row(page, "result")).toContainText(`${records.length} would be written`);
    const rows = await result(page);
    expect(rows).toHaveLength(records.length);
    if (value) expect(rows.flat()).toContain(value);
    expect(await written(page)).toContain(line);
  });

test("records without a field that can be read are not used", async ({ page, demo }) => {
  await begin(page, demo, "empty.json", '[{"tags":{}}]');
  await expect(asks(page)).toContainText("These records have no fields.");
  await expect(button(page, "Use this file")).toBeDisabled();
});

test("a list inside each record can give the records", async ({ page, demo }) => {
  const orders = [{ id: 1, lines: [{ sku: "x", n: 1 }, { sku: "y", n: 2 }] }, { id: 2, lines: [] }, { id: 3 }];
  await begin(page, demo, "orders.json", JSON.stringify({ data: { orders } }));
  await expect(asks(page).getByRole("radio")).toHaveCount(2);
  await expect(asks(page)).toContainText("Fields: id");
  await asks(page).getByRole("radio", { name: "entry of data.orders.lines (4 records)" }).check();
  await expect(asks(page)).toContainText("Fields: id, lines_sku, lines_n");
  await accessible(page);
  await button(page, "Use this file").click();
  // The orders without lines are still there.
  await expect(row(page, "result")).toContainText("4 would be written");
  expect(await written(page)).toContain("- { field: lines, mode: split }");
});

test("an element inside each record can give the records", async ({ page, demo }) => {
  const order = (id: number, items: string) => `<order id="${id}"><items>${items}</items></order>`;
  await begin(page, demo, "orders.xml", `<shop>${order(1, '<item no="1"><sku>x</sku></item><item no="2"><sku>y</sku></item>')}${order(2, "")}</shop>`);
  await expect(asks(page)).toContainText("Fields: id, items_item_no, items_item_sku");
  await asks(page).getByRole("radio", { name: "item of an order (3 records)" }).check();
  await button(page, "Use this file").click();
  await expect(row(page, "result")).toContainText("3 would be written");
  expect(await written(page)).toContain("{ name: items_item_sku, source_name: \"items.item.sku\", type: { nullable: string } }");
});

test("entries that Clinker cannot split are not offered", async ({ page, demo }) => {
  await begin(page, demo, "parts.xml", '<all><r id="1"><e k="1">a<b>1</b>c</e><e k="2">d</e></r><r id="2"><e k="3">f</e></r></all>');
  // There is one way to read the file, so nothing is asked.
  await expect(row(page, "result")).toContainText("2 would be written");
  await expect(asks(page)).toHaveCount(0);
  expect(await written(page)).toContain("{ name: e, type: string, multiple: true }");
});

// Clinker cannot split a list without a name, and writes one of two values that
// have the same path in an entry.
for (const content of ['[{"id":1,"":[{"":5,"a":2}]}]', '[{"id":1,"a":[{"b.c":1,"b":{"c":2}}]}]'])
  test(`the list inside of ${content} does not give the records`, async ({ page, demo }) => {
    await begin(page, demo, "blank.json", content);
    // There is one way to read the file, so nothing is asked.
    await expect(row(page, "result")).toContainText("1 would be written");
    await expect(asks(page)).toHaveCount(0);
  });

const refused: [string, string, string][] = [
  ["mark.x12", `\uFEFF${ISA}GS*PO~`, "needs an X12 file to begin with ISA"],
  ["blank.x12", `\n${ISA}GS*PO~`, "needs an X12 file to begin with ISA"],
  ["bare.fin", "{4:\r\n:20:R\r\n-}{4:\r\n:20:S\r\n-}", "reads one SWIFT message from a file"],
  ["two.fin", "{1:A}{2:B}{4:\r\n:20:R\r\n-}{1:A}{2:B}{4:\r\n:20:S\r\n-}", "reads one SWIFT message from a file"],
];
for (const [name, content, why] of refused)
  test(`${name} is refused before a pipeline is made`, async ({ page, demo }) => {
    await begin(page, demo, name, content);
    await expect(page.getByRole("alert")).toContainText(why);
  });

test("columns without separators are marked and named", async ({ page, demo }) => {
  await begin(page, demo, "stock.dat", "001Oslo   12\r\n002Rome    7\r\n003Malmö 30\r\n");
  const at = asks(page).getByLabel("Values start at these places in a line");
  // Klinx sees where digits turn into letters and where all lines have a gap.
  await expect(at).toHaveValue("1, 4, 11");
  await expect(asks(page).getByRole("alert")).toHaveCount(0);
  await expect(at).not.toHaveAttribute("aria-invalid");
  await accessible(page);
  await page.setViewportSize({ width: 320, height: 800 });
  expect(await asks(page).evaluate((e) => e.scrollWidth - e.clientWidth)).toBe(0);
  await at.fill("1, 4, 4");
  await expect(asks(page).getByRole("alert")).toContainText("each larger than the one before");
  await expect(button(page, "Use this file")).toBeDisabled();
  await at.fill("1, 4, 9");
  await expect(asks(page).getByRole("alert")).toContainText("in the middle of a letter in line 3");
  await at.fill("1, 4, 10");
  // The same place in the first line, by pressing it: joined, then parted again.
  const place = asks(page).locator(".lines > div").first().locator("span").nth(9);
  await place.click();
  await expect(at).toHaveValue("1, 4");
  await place.click();
  await expect(at).toHaveValue("1, 4, 10");
  for (const [place, name] of [[1, "code"], [4, "city"], [10, "city"]] as const) await asks(page).getByLabel(`Name of the value at ${place}`, { exact: true }).fill(name);
  await expect(asks(page).getByRole("alert")).toHaveText("Two fields are called city.");
  await asks(page).getByLabel("Name of the value at 10").fill("pieces");
  await button(page, "Use this file").click();
  await expect(row(page, "result")).toContainText("3 would be written");
  const text = await written(page);
  expect(text).toContain("line_separator: cr_lf");
  expect(text).toContain("{ name: city, type: string, start: 3, width: 6 }");
  expect(text).toContain("{ name: pieces, type: int, start: 9, width: 3 }");
});

test("a file that cannot be read says why", async ({ page, demo }) => {
  await page.goto(`${demo}/?pipeline=order_fulfillment.yaml`);
  await button(page, "New pipeline").click();
  const cases: [string, Sent, string][] = [
    ["a.json", '{"a":1,\n"b":2}', "a.json holds one record and no list of records."],
    ["a.json", '{"a":1}\n{"a":\n', "a.json is not complete JSON. Check line 2."],
    ["a.json", "[1,2]", "a.json does not hold a list of records."],
    ["a.json", '[{"id":1,"of":{"${HOME}":2}}]', "${HOME} has ${ in it, which Clinker takes for a value of the machine it runs on."],
    ["a.json", '{"my.rows":[{"id":1},{"id":2}]}', "a.json keeps its records under my.rows. Clinker cannot find them there, because the name has a dot in it."],
    ["a.xml", "<a><b></a>", "a.xml is not complete XML."],
    ["a.xml", '<?xml version="1.0" encoding="windows-1252"?><a><b><c>1</c></b></a>', "Clinker reads XML in UTF-8 only."],
    ["a.json", Buffer.from('[{"a":"\xe9"}]', "latin1"), "Clinker reads JSON in UTF-8 only."],
    ["a.hl7", Buffer.from("MSH|^~\\&|A|B|C|D|20260101||ADT^A01|1|P|2.5\rPID|1||7||Zo\xeb\r", "latin1"), "Clinker reads HL7 messages in UTF-8 only."],
    ["a.edi", Buffer.from("UNB+UNOY:4+A+B+260101:1200+1'UNH+1+ORDERS:D:96A:UN'FTX+AAA+++Zo\xeb'UNT+3+1'UNZ+1+1'", "latin1"), "Clinker reads EDIFACT files that say UNOY in UTF-8 only."],
    ["a.hl7", "MSH|^~\\&|A|B\nEVN|A01\nPID|1", "a.hl7 starts new lines without a carriage return."],
    ["a.txt", "\n\n", "a.txt does not hold any rows of text."],
  ];
  for (const [name, content, why] of cases) {
    await page.getByRole("dialog").locator("input[type=file]").setInputFiles({ name, mimeType: "", buffer: Buffer.from(content as string) });
    await expect(page.getByRole("dialog").getByRole("alert")).toContainText(why);
  }
});

test("an output is written in any format", async ({ page, demo }) => {
  await begin(page, demo, "sales.csv", "id,city,amount,day\n1,Oslo,2.5,2026-01-02\n2,,,\n");
  await expect(row(page, "result")).toContainText("2 would be written");
  await button(page, "Form").click();
  const kind = page.getByLabel("Kind of file");
  const add = async (label: string, name: string, fill: () => Promise<void> = async () => {}) => {
    await row(page, "sales").locator(".stage-name").click();
    await button(page, "Add a step after this one").click();
    await button(page, "Write an output").click();
    await page.getByLabel("Step name").fill(name);
    await kind.selectOption({ label });
    await fill();
    await button(page, "Add step").click();
    await expect(row(page, name)).toContainText("2 would be written");
  };
  await add("JSON, one list", "a_list");
  await add("JSON, one record per line", "a_line");
  await add("XML", "an_xml", async () => {
    await page.getByLabel("Name of each record").fill("a sale");
    await expect(page.getByRole("region", { name: "New step" }).getByRole("status")).toContainText("use letters");
    await page.getByLabel("Name of each record").fill("Sale");
  });
  await add("Text in columns", "a_text", async () => {
    await page.getByRole("textbox", { name: "city", exact: true }).fill("30");
    await page.getByRole("textbox", { name: "day", exact: true }).fill("");
    await accessible(page);
  });
  // An output can change its kind while it has no settings of its own.
  await row(page, "result").locator(".stage-name").click();
  await kind.selectOption({ label: "JSON" });
  await expect(page.getByLabel("Real runs write")).toHaveValue("./result.json");
  await expect(row(page, "result")).toContainText("2 would be written");
  await row(page, "a_text").locator(".stage-name").click();
  await expect(kind).toHaveCount(0);
  await expect(page.locator(".form")).toContainText("Text in columns");
  const text = await written(page);
  for (const line of ["path: ./output/a_line.jsonl", "record_element: Sale", "- { name: city, type: string, width: 30 }", "- { name: amount, type: float, width: 12 }", "exclude: [day]", "path: ./result.json"]) expect(text).toContain(line);
});

test("a file of segments is written with the settings it needs", async ({ page, demo }) => {
  const content = (name: string) => direct.find(([n]) => n === name)![1];
  const cases: [from: string, label: string, name: string, asks: [string, string, string][], lines: string[]][] = [
    ["order.x12", "X12", "x", [["Sender", "ACME", "Enter the receiver."], ["Receiver", "SHOP", "Enter the number of the transaction set"], ["Transaction set", "850", "With the test data: 3 would be written."]], ['set_type: "850"', '["PO", "ACME", "SHOP"', "exclude: [extra]"]],
    ["order.edi", "EDIFACT", "e", [["Sender", "ACME", "Enter the receiver."], ["Receiver", "SHOP", "Enter the message type"], ["Message type", "ORDERS:D:96A:UN", "With the test data: 3 would be written."]], ['message_type: "ORDERS:D:96A:UN"']],
    ["admit.hl7", "HL7", "h", [], ["type: hl7"]],
    ["pay.fin", "SWIFT", "s", [["Basic header", "F01BANKBEBBAXXX0000000000", "With the test data: 3 would be written."]], ['basic_header: "F01BANKBEBBAXXX0000000000"']],
  ];
  for (const [from, label, name, asks, lines] of cases) {
    await begin(page, demo, from, content(from));
    const stage = from.split(".")[0];
    let at = stage;
    await expect(row(page, "result")).toContainText("3 would be written");
    await button(page, "Form").click();
    if (label === "X12") {
      await row(page, stage).locator(".stage-name").click();
      await button(page, "Add a step after this one").click();
      await button(page, "Calculate a field").click();
      await page.getByLabel("New field").fill("extra");
      await page.getByLabel("How it is worked out").fill("1");
      await button(page, "Add step").click();
      at = "calculate";
      await expect(row(page, at)).toBeVisible();
    }
    await row(page, at).locator(".stage-name").click();
    await button(page, "Add a step after this one").click();
    await button(page, "Write an output").click();
    await page.getByLabel("Step name").fill(name);
    await page.getByLabel("Kind of file").selectOption({ label });
    const status = page.getByRole("region", { name: "New step" }).getByRole("status");
    for (const [ask, value, then] of asks) {
      await page.getByLabel(ask, { exact: true }).fill(value);
      await expect(status).toContainText(then);
    }
    await button(page, "Add step").click();
    await expect(row(page, name)).toContainText("3 would be written");
    const text = await written(page);
    for (const line of lines) expect(text).toContain(line);
  }
  // Other records have nowhere to go in such a file.
  await begin(page, demo, "sales.csv", "id\n1\n");
  await expect(row(page, "result")).toContainText("1 would be written");
  await button(page, "Form").click();
  await row(page, "sales").locator(".stage-name").click();
  await button(page, "Add a step after this one").click();
  await button(page, "Write an output").click();
  await page.getByLabel("Kind of file").selectOption({ label: "SWIFT" });
  await expect(page.getByRole("region", { name: "New step" }).getByRole("status")).toContainText("These records have no tag and value.");
  await expect(button(page, "Add step")).toBeDisabled();
});

const kind = (page: Page, tag: string) => asks(page).getByRole("region", { name: `Kind ${tag}`, exact: true });

test("lines of several kinds each get their own values", async ({ page, demo }) => {
  await begin(page, demo, "bank.dat", "HBATCH0042\r\nP00001 1250\r\nN00001rent for january\r\nP00002  890\r\nN00002\r\nT00004\r\n");
  // The lines of a kind differ in length here, so the person says so.
  await asks(page).getByLabel("How the file is laid out").selectOption({ label: "It has several kinds of line" });
  await expect(asks(page).getByRole("region", { name: /^Kind / })).toHaveCount(4);
  await expect(kind(page, "P")).toContainText("2 lines");
  await expect(asks(page).getByLabel("What H is")).toHaveValue("header");
  await expect(asks(page).getByLabel("What T is")).toHaveValue("trailer");
  await expect(asks(page).getByLabel("What P is")).toHaveCount(0);
  for (const [tag, name] of [["H", "batch"], ["P", "payment"], ["N", "note"], ["T", "end"]]) await asks(page).getByLabel(`Name of the kind ${tag}`).fill(name);
  await kind(page, "P").getByRole("textbox", { name: /start at these places/ }).fill("2, 7");
  await kind(page, "N").getByRole("textbox", { name: /start at these places/ }).fill("2, 7");
  await asks(page).getByLabel("Name of the value at 2 of P").fill("pay_no");
  await asks(page).getByLabel("Name of the value at 7 of P").fill("amount");
  await asks(page).getByLabel("Name of the value at 7 of N").fill("amount");
  await expect(kind(page, "N").getByRole("alert")).toContainText("amount is string here and int in another kind.");
  await expect(button(page, "Use this file")).toBeDisabled();
  await asks(page).getByLabel("Name of the value at 7 of N").fill("remark");
  await accessible(page);
  await page.setViewportSize({ width: 320, height: 800 });
  expect(await asks(page).evaluate((e) => e.scrollWidth - e.clientWidth)).toBe(0);
  await page.setViewportSize({ width: 1280, height: 800 });
  await button(page, "Use this file").click();
  await expect(row(page, "result")).toContainText("4 would be written");
  await expect(row(page, "result")).not.toContainText("problem");
  expect((await result(page)).flat()).toContain("1250");
  const text = await written(page);
  for (const line of ["discriminator: { start: 0, width: 1 }", "line_separator: cr_lf", "- { name: pay_no, type: string, start: 1, width: 5 }", "- { name: amount, type: int, start: 6, width: 5 }", "- { name: remark, type: { nullable: string }, start: 6, width: 16 }", "- { record: end, count: end_1 }", "extract: { record_type: H }"]) expect(text).toContain(line);
});

test("rows of several kinds each get their own columns", async ({ page, demo }) => {
  await begin(page, demo, "till.csv", 'kind;who;what;price\nS;Ada\nV;1;"Lamp; red";19.5\nV;2;;45\nS;Tom\nV;3;Desk;120\nE;5\n');
  await expect(asks(page).getByLabel("What kind is")).toHaveValue("names");
  await expect(asks(page).getByLabel("What E is")).toHaveValue("trailer");
  await asks(page).getByLabel("Name of the kind V").fill("sale");
  await asks(page).getByLabel("Name of the value in column 4 of V").fill("price");
  await accessible(page);
  await button(page, "Use this file").click();
  await expect(row(page, "result")).toContainText("5 would be written");
  expect((await result(page)).flat()).toContain("Lamp; red");
  const text = await written(page);
  for (const line of ['delimiter: ";"', "has_header: true", "discriminator: { field: kind }", "- id: sale", "tag: V", "- { name: price, type: float }", "- { name: sale_2, type: { nullable: string } }", "- { record: E, count: e_1 }"]) expect(text).toContain(line);
});

test("the example with several kinds of line needs no more than names", async ({ page, demo }) => {
  await begin(page, demo, "payments.dat", readFileSync("../examples/pipelines/data/payments.dat"));
  await expect(asks(page).getByRole("region", { name: /^Kind / })).toHaveCount(4);
  await button(page, "Use this file").click();
  await expect(row(page, "result")).toContainText("5 would be written");
  await expect(row(page, "result")).not.toContainText("problem");
  // The form shows the same kinds.
  await row(page, "payments").locator(".stage-name").click();
  await button(page, "Form").click();
  await expect(page.getByRole("region", { name: "Records of the kind P" })).toContainText("P");
});

test("an input with several kinds of row is added to a pipeline", async ({ page, demo }) => {
  await page.goto(`${demo}/?pipeline=order_fulfillment.yaml`);
  await page.locator(".add-input input[type=file]").setInputFiles({ name: "daily.csv", mimeType: "", buffer: Buffer.from("H,2026-01-02,true,1.5\nD,1,a\nD,2,b\nT,2\n") });
  await button(page, "Use this file").click();
  await expect(row(page, "daily")).toContainText("2 read");
  await expect(page.locator(".run")).not.toContainText("fail");
});

test("a header can have nothing but its mark, and marks can be numbers", async ({ page, demo }) => {
  await begin(page, demo, "coded.csv", "01\n02,a,2026-01-02\n02,b,2026-01-03\n03,7\n");
  await button(page, "Use this file").click();
  await expect(row(page, "result")).toContainText("3 would be written");
  const text = await written(page);
  expect(text).toContain('tag: "02"');
  expect(text).toContain('extract: { record_type: "01" }');
});

test("the end of a file has to hold the number of records", async ({ page, demo }) => {
  await begin(page, demo, "odd.dat", "HX1\nPA00001\nPB00002\nT9\n\n");
  await expect(asks(page).getByLabel("What T is")).toHaveValue("records");
  await asks(page).getByLabel("What T is").selectOption("trailer");
  await expect(kind(page, "T").getByRole("alert")).toContainText("No value in this line is 2, the number of records.");
  await asks(page).getByLabel("Length of the kind of a line").fill("4");
  await asks(page).getByLabel("Length of the kind of a line").press("Enter");
  await expect(asks(page).getByRole("alert")).toContainText("Line 1 ends inside this place.");
});

test("rows of different lengths can still be of one kind", async ({ page, demo }) => {
  await begin(page, demo, "short.csv", "state,city,n\nopen,Oslo,1\nshut,Rome\nopen,Bern,2\nshut,Kyiv\n");
  await asks(page).getByLabel("How the file is laid out").selectOption({ label: "All rows are alike, and the first one names the columns" });
  await expect(asks(page)).toContainText("Fields: state, city, n");
});
