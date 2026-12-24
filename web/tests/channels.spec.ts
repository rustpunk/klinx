import { mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import type { Page } from "@playwright/test";
import { setting } from "../src/words";
import { accessible, expect, serve, test } from "./server";

const pipeline = `pipeline:
  name: daily
  vars:
    least: { type: int, default: 1 }
nodes:
  - type: source
    name: readings
    config:
      name: readings
      type: csv
      path: ./readings.csv
      schema:
        - { name: sensor, type: string }
        - { name: level, type: int }
  - type: transform
    name: doubled
    input: readings
    config:
      cxl: |
        emit level = level * 2
  - type: transform
    name: high
    input: doubled
    config:
      cxl: |
        filter level >= $vars.least
  - type: sink
    name: out
    input: high
    config: { name: out, type: csv, path: ./out.csv }
`;
const MANY = 5_000;
const name = (i: number) => `site-${String(i).padStart(4, "0")}`;

/** A workspace with thousands of channels, open in the browser. */
async function workspace(page: Page, body: (at: { file: (path: string) => string; url: string }) => Promise<void>) {
  page.setDefaultTimeout(10_000);
  const root = mkdtempSync(join(tmpdir(), "klinx-channels-"));
  const file = (path: string) => join(root, "work", path);
  mkdirSync(file("group"), { recursive: true });
  let settings = '[catalog.pipelines]\ndaily = "daily.yaml"\n[catalog.channels]\n';
  for (let i = 0; i < MANY; i++) {
    settings += `"${name(i)}" = "channel/${name(i)}"\n`;
    mkdirSync(file(`channel/${name(i)}`), { recursive: true });
    writeFileSync(file(`channel/${name(i)}/channel.cfg.yaml`), `channel: { name: ${name(i)}, targets: [daily] }\nlabels: { tier: ${i % 2 ? "gold" : "basic"} }\n`);
    writeFileSync(file(`channel/${name(i)}/daily.channel.yaml`), `channel: { target: daily }\n${i % 10 ? "" : "sources: { readings: { options: { delimiter: ';' } } }\n"}`);
  }
  const only = (i: number, text: string) => writeFileSync(file(`channel/${name(i)}/daily.channel.yaml`), `channel: { target: daily }\n${text}`);
  only(4321, "vars: { static: { least: { type: int, default: 50 }, laest: { type: int, default: 9 } } }\noverrides: [{ op: bypass, target: doubled }]\n");
  only(4323, "overrides: [{ op: bypass, target: gone }]\n");
  writeFileSync(file("group/gold.group.yaml"), "group: { name: gold, targets: { pipelines: [daily] }, match: 'tier == \"gold\"', priority: 1 }\nvars: { static: { least: { type: int, default: 20 } } }\n");
  writeFileSync(file("clinker.toml"), settings);
  writeFileSync(file("daily.yaml"), pipeline);
  const server = await serve(["--local", "dist", "daily.yaml", file("")]);
  try {
    // The server names the file that holds the token to sign in with.
    const token = readFileSync(/token file (\S+)/.exec(server.lines.join("\n"))![1], "utf8").trim();
    await page.goto(server.url);
    await page.locator("input").first().fill(token);
    await page.keyboard.press("Enter");
    await body({ file, url: server.url });
  } finally {
    server.stop();
    await server.stopped;
    rmSync(root, { recursive: true, force: true });
  }
}

test("one of thousands of channels is found, and the pipeline tested for it", async ({ page }) => {
  test.setTimeout(90_000);
  await workspace(page, async ({ file }) => {
    const press = (name: string) => page.getByRole("button", { name, exact: true }).click();
    const run = page.locator(".run");
    const out = page.locator(".steps > li", { has: page.getByText("out", { exact: true }) }).locator(".out");
    await press("Choose a file");
    await page.locator(".form input[type=file]").first().setInputFiles({ name: "readings.csv", mimeType: "text/csv", buffer: Buffer.from("sensor,level\na,5\nb,12\nc,60\n") });
    await expect(run).toContainText("The saved version. Tested on every record: 3 from readings.");
    await expect(out).toHaveText("3 out");

    await press("Choose a channel");
    const dialog = page.getByRole("dialog");
    const rows = dialog.getByRole("list", { name: "Channels" }).getByRole("listitem").filter({ has: page.locator(".link") });
    await expect(dialog.getByRole("status")).toHaveText("5,000 channels");
    await expect(rows).toHaveCount(50);
    await accessible(page, "the list of channels");
    await dialog.getByRole("button", { name: "Show more" }).click();
    await expect(rows).toHaveCount(100);
    await dialog.getByLabel("Only channels that change").selectOption({ label: "Delimiter of readings (500)" });
    await expect(dialog.getByRole("status")).toHaveText("500 of 5,000 channels");
    await expect(rows.first()).toContainText("Delimiter of readings ;");
    await dialog.getByLabel("Only channels that change").selectOption("");
    const search = dialog.getByLabel("Find a channel by its name or a label");
    await search.fill("tier: gold 432");
    await expect(dialog.getByRole("status")).toHaveText("5 of 5,000 channels");
    await search.fill("4335");
    await expect(rows).toHaveCount(1);
    await dialog.getByRole("button", { name: name(4335) }).click();

    // Its group asks for 20 or more. The levels are doubled first.
    const about = page.getByRole("region", { name: "Channel" });
    await expect(run).toContainText(`The saved version for ${name(4335)}.`);
    await expect(out).toHaveText("2 out");
    await about.getByText("No changes of its own. In the group gold").click();
    await expect(about).toContainText("Variable least, set by the group gold");
    await accessible(page, "a chosen channel");

    // A draft is tested for the channel too, and compared for it.
    await press("YAML");
    await page.locator(".cm-line", { hasText: "level * 2" }).click();
    await page.keyboard.press("End");
    await page.keyboard.type("0");
    await expect(run).toContainText(`Your unsaved draft for ${name(4335)}.`);
    await press("Changes");
    await expect(page.locator(".effects")).toContainText("high");
    await press("Undo last change");
    await press("Steps");

    await press("Another channel");
    await search.fill("4321");
    await dialog.getByRole("button", { name: name(4321) }).click();
    await expect(about).toContainText("doubled does not run for it.");
    await expect(page.locator(".steps")).toContainText(`Does not run for ${name(4321)}`);
    await expect(about).toContainText("3 changes of its own. In the group gold");
    await page.setViewportSize({ width: 390, height: 844 });
    await accessible(page, "a chosen channel on a phone");
    await page.setViewportSize({ width: 1280, height: 720 });
    await expect(about).toContainText("Its file sets laest, but this pipeline has no variable of that name.");
    await expect(out).toHaveText("1 out");
    // Someone changes its file meanwhile. The next check notices.
    writeFileSync(file(`channel/${name(4321)}/daily.channel.yaml`), "channel: { target: daily }\nvars: { static: { least: { type: int, default: 100 } } }\n");
    await page.waitForTimeout(2_100);
    await press("YAML");
    await page.locator(".cm-line", { hasText: "level * 2" }).click();
    await page.keyboard.press("End");
    await page.keyboard.type(" ");
    await expect(about).not.toContainText("laest");
    await press("Undo");
    await press("Steps");
    await expect(out).toHaveText("1 out");
    await expect(about).not.toContainText("does not run");

    await press("Another channel");
    await search.fill("4323");
    await dialog.getByRole("button", { name: name(4323) }).click();
    await expect(run).toContainText("This pipeline cannot run for this channel, so records are not shown.");
    await expect(run).toContainText("gone");

    await press("Show the pipeline alone");
    await expect(run).toContainText("The saved version. Tested");
    await expect(out).toHaveText("3 out");
    expect(readFileSync(file("daily.yaml"), "utf8")).toBe(pipeline);
  });
});

test("what a channel changes is said in words", () => {
  const says = (place: string, value?: string) => setting(place, value).filter((p) => p !== undefined);
  expect(says("vars.static.least", "5")).toEqual(["Variable least", "5"]);
  expect(says("vars.source.orders.zone", "utc")).toEqual(["Variable zone of orders", "utc"]);
  expect(says("vars.record.seen", "1")).toEqual(["Variable seen of each record", "1"]);
  expect(says("sources.orders.options.has_header", "false")).toEqual(["Has header of orders", "false"]);
  expect(says("sources.orders.path", "a.csv")).toEqual(["Path of orders", "a.csv"]);
  expect(says("steps.keep.set", "config.cxl: filter a > 1")).toEqual(["Rules of keep", "filter a > 1"]);
  expect(says("steps.keep.all.bypass", "")).toEqual(["Leaves out keep.all"]);
  expect(says("config.check.limit", "5")).toEqual(["Setting limit of check", "5"]);
});
