import { mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import type { Page } from "@playwright/test";
import { blank, give, own, release } from "../src/overlay";
import { read } from "../src/pipeline";
import { setting } from "../src/words";
import { accessible, expect as plain, serve, test } from "./server";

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
// A debug build on a busy machine takes many seconds to read all of them.
test.describe.configure({ timeout: 90_000 });
const expect = plain.configure({ timeout: 20_000 });
const name = (i: number) => `site-${String(i).padStart(4, "0")}`;

/** A workspace with thousands of channels, open in the browser. */
async function workspace(page: Page, body: (at: { file: (path: string) => string; url: string }) => Promise<void>) {
  page.setDefaultTimeout(20_000);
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
  await workspace(page, async ({ file }) => {
    const press = (name: string) => page.getByRole("button", { name, exact: true }).click();
    const run = page.locator(".run");
    const out = page.locator(".steps > li", { has: page.getByText("out", { exact: true }) }).locator(".out");
    await press("Choose a file");
    await page.locator(".form input[type=file]").first().setInputFiles({ name: "readings.csv", mimeType: "text/csv", buffer: Buffer.from("sensor,level\na,5\nb,12\nc,60\n") });
    await expect(run).toContainText("The saved version. Tested on every record: 3 from readings.");
    await expect(out).toHaveText("3 went on");

    await press("Choose a channel");
    const dialog = page.getByRole("dialog");
    const rows = dialog.getByRole("list", { name: "Channels" }).getByRole("listitem").filter({ has: page.locator(".link") });
    // The first list reads every channel, which takes a busy machine a while.
    await expect(dialog.getByRole("status")).toHaveText("5,000 channels");
    await expect(rows).toHaveCount(50);
    await accessible(page, "the list of channels");
    await dialog.getByRole("button", { name: "Show more" }).click();
    await expect(rows).toHaveCount(100);
    await dialog.getByLabel("Only channels that change").selectOption({ label: "Delimiter of readings (500)" });
    await expect(dialog.getByRole("status")).toHaveText("500 of 5,000 channels");
    await expect(rows.first()).toContainText("Delimiter of readings ;");
    await dialog.getByLabel("Only channels that change").selectOption("");
    // On a narrow screen a name stands above what it changes, which has the whole width.
    await page.setViewportSize({ width: 320, height: 700 });
    const wide = (await rows.first().boundingBox())!.width;
    for (const part of await rows.first().locator("> *").all()) expect((await part.boundingBox())!.x).toBeLessThan((await rows.first().boundingBox())!.x + wide / 4);
    await accessible(page, "the list of channels on a narrow screen");
    await page.setViewportSize({ width: 1280, height: 720 });
    const search = dialog.getByLabel("Find a channel by its name or a label");
    await search.fill("tier: gold 432");
    await expect(dialog.getByRole("status")).toHaveText("5 of 5,000 channels");
    await search.fill("4335");
    await expect(rows).toHaveCount(1);
    await dialog.getByRole("button", { name: name(4335) }).click();

    // Its group asks for 20 or more. The levels are doubled first.
    const about = page.getByRole("region", { name: "Channel" });
    await expect(run).toContainText(`The saved version for ${name(4335)}.`);
    await expect(out).toHaveText("2 went on");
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
    await expect(page.locator(".compared")).toContainText("high");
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
    await expect(out).toHaveText("1 went on");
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
    await expect(out).toHaveText("1 went on");
    await expect(about).not.toContainText("does not run");

    await press("Another channel");
    await search.fill("4323");
    await dialog.getByRole("button", { name: name(4323) }).click();
    await expect(run).toContainText("This pipeline cannot run for this channel, so records are not shown.");
    await expect(run).toContainText("gone");

    await press("Show the pipeline alone");
    await expect(run).toContainText("The saved version. Tested");
    await expect(out).toHaveText("3 went on");
    expect(readFileSync(file("daily.yaml"), "utf8")).toBe(pipeline);
  });
});

test("an entry of the workspace file that leads nowhere is named", async ({ page }) => {
  await workspace(page, async ({ file }) => {
    writeFileSync(file("clinker.toml"), readFileSync(file("clinker.toml"), "utf8").replace("[catalog.channels]", 'weekly = "weekly.yaml"\n[catalog.channels]'));
    await page.getByRole("button", { name: "Choose a channel", exact: true }).click();
    const dialog = page.getByRole("dialog");
    await expect(dialog).toContainText("clinker.toml lists the pipeline weekly, but there is nothing at weekly.yaml. Clinker starts no run in this workspace until");
    await expect(dialog.getByRole("status")).toHaveText("5,000 channels");
    await accessible(page, "channels of a workspace that cannot run");
    // The engine counts every entry, and refuses a file with more than this.
    const lines = (n: number) => Array.from({ length: n }, (_, i) => `"rule-${i}" = ".rules/${i}.cxl"\n`).join("");
    const settings = readFileSync(file("clinker.toml"), "utf8").replace('weekly = "weekly.yaml"\n', "");
    const again = async (rules: number) => {
      writeFileSync(file("clinker.toml"), `${settings}[catalog.rules]\n${lines(rules)}`);
      await dialog.getByRole("button", { name: "Close" }).click();
      // The server looks for changes every two seconds.
      await page.waitForTimeout(2_100);
      await page.getByRole("button", { name: "Choose a channel", exact: true }).click();
    };
    await again(60_536);
    await expect(dialog).toContainText("clinker.toml lists 65537 channels, pipelines and other files. This version of Clinker accepts 65536 and starts no run in a workspace with more.");
    await expect(dialog.getByRole("button", { name: "New channel" })).toBeHidden();
  });
});

test("a pipeline is checked for thousands of channels while the user goes on", async ({ page }) => {
  test.setTimeout(240_000);
  await workspace(page, async ({ file }) => {
    const press = (name: string) => page.getByRole("button", { name, exact: true }).click();
    const dialog = page.getByRole("dialog");
    const check = page.getByRole("region", { name: "Check of channels" });
    const status = check.getByRole("status");
    const only = (i: number, text: string) => writeFileSync(file(`channel/${name(i)}/daily.channel.yaml`), `channel: { target: daily }\n${text}`);
    for (const i of [4001, 4003]) only(i, "overrides: [{ op: bypass, target: gone }]\n");
    for (const [i, least] of [30, 30, 40].entries()) only(4101 + i, `vars: { static: { least: { type: int, default: ${least} } } }\n`);

    // Which channels have which value.
    await press("Choose a channel");
    await dialog.getByLabel("Only channels that change").selectOption({ label: "Variable least (4)" });
    const values = dialog.getByRole("group", { name: "Values of Variable least" });
    await expect(values.getByRole("button")).toHaveText(["30 in 2 channels", "40 in 1 channel", "50 in 1 channel"]);
    await values.getByRole("button", { name: "30 in 2 channels" }).click();
    await expect(dialog.getByRole("status")).toHaveText("2 of 5,000 channels");
    await accessible(page, "the values of a setting");
    await press("Check the pipeline for these 2");
    await expect(status).toHaveText("Checked 2 channels. It can start for all of them.");
    await expect(check).toContainText("Only the channels you searched for.");

    // All of them, with an edit on the way. The reply is about what was sent.
    await press("Choose a channel");
    await press("Check the pipeline for all 5,000");
    await expect(status).toContainText("for 5,000 channels. You can go on working.");
    await accessible(page, "a running check of channels");
    await press("YAML");
    await page.locator(".cm-line", { hasText: "level * 2" }).click();
    await page.keyboard.press("End");
    await page.keyboard.type("0");
    await expect(check).toContainText("You have changed the pipeline since.");
    await press("Undo");
    await press("Stop");
    await expect(status).toContainText("Stopped after");
    await expect(status).not.toContainText("all of them");
    await press("Go on");
    await expect(status).toHaveText("Checked 5,000 channels. It would not start for 3.", { timeout: 180_000 });
    const fails = check.locator("details", { hasText: "The pipeline would not start" });
    await expect(fails).toContainText("3 channels");
    await expect(fails).toContainText("gone");
    await expect(fails.getByRole("button")).toHaveText([name(4001), name(4003), name(4323)]);
    await check.getByText("Sets a variable that this pipeline does not have").click();
    await expect(check).toContainText("1 channel: laest");
    await accessible(page, "a finished check of channels");
    await fails.getByRole("button", { name: name(4003) }).click();
    await expect(page.getByRole("region", { name: "Channel", exact: true })).toContainText(`Shown for ${name(4003)}`);
    await check.getByRole("button", { name: "Close" }).click();
    await expect(check).toBeHidden();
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

test("a channel gets a value of its own, tried before it is saved", async ({ page }) => {
  await workspace(page, async ({ file }) => {
    const press = (name: string) => page.getByRole("button", { name, exact: true }).click();
    const run = page.locator(".run");
    const out = page.locator(".steps > li", { has: page.getByText("out", { exact: true }) }).locator(".out");
    const dialog = page.getByRole("dialog");
    const about = page.getByRole("region", { name: "Channel" });
    const overlay = file(`channel/${name(4335)}/daily.channel.yaml`);
    // As a program on Windows writes it.
    const before = "channel: { target: daily }\r\n";
    writeFileSync(overlay, before);
    await press("Choose a file");
    await page.locator(".form input[type=file]").first().setInputFiles({ name: "readings.csv", mimeType: "text/csv", buffer: Buffer.from("sensor,level\na,5\nb,12\nc,60\n") });
    await press("Choose a channel");
    await dialog.getByLabel("Find a channel by its name or a label").fill("4335");
    await dialog.getByRole("button", { name: name(4335) }).click();
    await expect(out).toHaveText("2 went on");

    await press("Change its settings");
    const least = about.getByLabel(`least for ${name(4335)}`);
    await expect(about).toContainText("The group gold sets it.");
    await least.fill("lots");
    await expect(about).toContainText("Enter a number.");
    await least.fill("100");
    await least.press("Enter");
    // All three are at least 10 once doubled, and one is at least 100.
    await expect(out).toHaveText("1 went on");
    expect(readFileSync(overlay, "utf8")).toBe(before);
    await expect(run).toContainText(`The saved version with unsaved changes for ${name(4335)}.`);
    await expect(about).toContainText("Before your changes: no changes of its own");
    await accessible(page, "the settings of a channel");
    await press("Discard");
    await expect(out).toHaveText("2 went on");
    await least.fill("8");
    await least.press("Enter");
    await expect(out).toHaveText("3 went on");
    await press(`Save for ${name(4335)}`);
    await expect(about.getByRole("button", { name: "Another channel" })).toBeVisible();
    expect(readFileSync(overlay, "utf8")).toBe(`${before}vars:\r\n  static:\r\n    least: { type: int, default: 8 }\r\n`);
    await expect(run).toContainText(`The saved version for ${name(4335)}.`);
    await expect(out).toHaveText("3 went on");
    await expect(about).toContainText("1 change of its own");

    // A mistake in the file is said before it is saved, and refused then.
    await press("Edit its file");
    const raw = about.getByLabel(`File of ${name(4335)} for this pipeline`);
    await raw.fill("channel: { target: other }\n");
    await expect(run).toContainText("cannot run for this channel");
    await press(`Save for ${name(4335)}`);
    await expect(page.locator(".said")).toContainText("must be complete and name this pipeline");
    await press("Discard");
    // A text box shows other line endings than those of the file.
    await raw.press("Control+End");
    await page.keyboard.type("# tried\n");
    await press(`Save for ${name(4335)}`);
    await expect(about.getByRole("button", { name: "Another channel" })).toBeVisible();
    expect(readFileSync(overlay, "utf8")).toBe(`${before}vars:\r\n  static:\r\n    least: { type: int, default: 8 }\r\n# tried\r\n`);

    // Someone else was faster.
    await least.fill("9");
    await least.press("Enter");
    await expect(out).toHaveText("3 went on");
    // The check of the 9 can come after this, and reads the file again as well.
    const again = page.waitForResponse((r) => r.url().endsWith("/api/v1/channel"));
    writeFileSync(overlay, `${before}# theirs\n`);
    await press(`Save for ${name(4335)}`);
    await expect(page.locator(".said")).toContainText("Someone else changed them since you started.");
    // Going on makes the page read the changed file, which leaves the message.
    await least.fill("10");
    await least.press("Enter");
    await again;
    await expect(out).toHaveText("3 went on");
    await expect(page.locator(".said")).toContainText("Someone else changed them since you started.");
    expect(readFileSync(overlay, "utf8")).toBe(`${before}# theirs\n`);
    expect(readFileSync(file("daily.yaml"), "utf8")).toBe(pipeline);
  });
});

test("a change for one channel is never shown or saved for another", async ({ page }) => {
  await workspace(page, async ({ file }) => {
    const press = (name: string) => page.getByRole("button", { name, exact: true }).click();
    const dialog = page.getByRole("dialog");
    const about = page.getByRole("region", { name: "Channel", exact: true });
    const check = page.getByRole("region", { name: "Check of channels" });
    const [one, two] = [name(4001), name(4002)];
    const own = (id: string) => file(`channel/${id}/daily.channel.yaml`);
    const broken = "channel: { target: daily }\noverrides: [{ op: bypass, target: gone }]\n";
    for (const id of [one, two]) writeFileSync(own(id), broken);
    await press("Choose a channel");
    await dialog.getByLabel("Find a channel by its name or a label").fill("400");
    await dialog.getByRole("button", { name: /^Check the pipeline for/ }).click();
    await expect(check).toContainText("2 channels");
    await check.getByRole("button", { name: one }).click();
    await expect(about).toContainText(`Shown for ${one}`);
    await press("Change its settings");
    const least = about.getByLabel(`least for ${one}`);
    await least.fill("77");
    await least.press("Enter");
    await check.getByRole("button", { name: two }).click();
    await expect(page.locator(".said")).toContainText(`You have unsaved changes for ${one}. Save or discard them before you choose ${two}.`);
    await expect(about).toContainText(`Shown for ${one}`);
    await press(`Save for ${one}`);
    await expect(about.getByRole("button", { name: "Another channel" })).toBeVisible();
    // Whoever uses the keyboard goes on from the channel, not from the top.
    await expect(about).toBeFocused();
    expect(readFileSync(own(one), "utf8")).toContain("default: 77");
    expect(readFileSync(own(two), "utf8")).toBe(broken);
    await check.getByRole("button", { name: two }).click();
    await expect(about).toContainText(`Shown for ${two}`);

    // Changes made while the next channel is on its way are kept as well.
    let send = () => {};
    const held = new Promise<void>((done) => (send = done));
    await page.route("**/channel", async (route) => {
      if (route.request().postData()?.includes(one)) await held;
      await route.continue();
    });
    await press("Change its settings");
    await check.getByRole("button", { name: one }).click();
    const other = about.getByLabel(`least for ${two}`);
    await other.fill("55");
    await other.press("Enter");
    send();
    await expect(page.locator(".said")).toContainText(`You have unsaved changes for ${two}.`);
    await expect(about).toContainText(`Shown for ${two}`);
    await expect(about.getByRole("button", { name: `Save for ${two}` })).toBeVisible();
  });
});

test("a change made while a channel is being saved is kept", async ({ page }) => {
  await workspace(page, async ({ file }) => {
    // A request can get lost while the last route is taken away, so one stays.
    await page.route("**/none", (route) => route.continue());
    const press = (name: string) => page.getByRole("button", { name, exact: true }).click();
    const about = page.getByRole("region", { name: "Channel", exact: true });
    const one = name(4001);
    const saved = () => readFileSync(file(`channel/${one}/daily.channel.yaml`), "utf8");
    await press("Choose a channel");
    await page.getByRole("dialog").getByLabel("Find a channel by its name or a label").fill(one);
    await page.getByRole("dialog").getByRole("button", { name: one }).click();
    await press("Change its settings");
    const least = about.getByLabel(`least for ${one}`);
    const set = async (value: string) => {
      await least.fill(value);
      await least.press("Enter");
    };
    const save = about.getByRole("button", { name: `Save for ${one}` });
    /** Save, and do something before the server gets to it. */
    const meanwhile = async (act: () => Promise<void>) => {
      let send = () => {};
      const held = new Promise<void>((done) => (send = done));
      await page.route("**/channel-save", async (route) => (await held, route.continue()), { times: 1 });
      await save.click();
      await act();
      send();
    };
    await set("5");
    await meanwhile(() => set("42"));
    await expect(save).toBeEnabled();
    await expect(least).toHaveValue("42");
    expect(saved()).toContain("default: 5 }");
    await save.click();
    await expect(about.getByRole("button", { name: "Another channel" })).toBeVisible();
    expect(saved()).toContain("default: 42 }");

    // Going back to what was there before the save is a change as well.
    await set("7");
    await meanwhile(() => set("42"));
    await expect(save).toBeEnabled();
    await expect(least).toHaveValue("42");
    expect(saved()).toContain("default: 7 }");
    await save.click();
    await expect(about.getByRole("button", { name: "Another channel" })).toBeVisible();
    expect(saved()).toContain("default: 42 }");

    // The file was written, and only the reply is lost.
    await set("9");
    await page.route("**/channel-save", async (route) => (await route.fetch(), route.abort()), { times: 1 });
    await save.click();
    await expect(about.getByRole("button", { name: "Another channel" })).toBeVisible();
    expect(saved()).toContain("default: 9 }");

    // It was written, but cannot be read again until later.
    await set("10");
    await page.route("**/channel", (route) => route.abort());
    await save.click();
    await expect(page.locator(".said")).toContainText(`The settings of ${one} were saved, but could not be read again.`);
    expect(saved()).toContain("default: 10 }");
    await page.unroute("**/channel");
    await save.click();
    await expect(about.getByRole("button", { name: "Another channel" })).toBeVisible();
    await expect(page.locator(".said")).toBeHidden();
  });
});

test("a new channel is added and set up without YAML", async ({ page }) => {
  await workspace(page, async ({ file }) => {
    const press = (name: string) => page.getByRole("button", { name, exact: true }).click();
    const dialog = page.getByRole("dialog");
    const about = page.getByRole("region", { name: "Channel" });
    const settings = readFileSync(file("clinker.toml"), "utf8");
    await press("Choose a channel");
    await press("New channel");
    const id = dialog.getByLabel("Name", { exact: true });
    await id.fill("Köln");
    await expect(dialog).toContainText("Use letters without accents");
    await id.fill("nul.north");
    await expect(dialog).toContainText("Windows does not allow a folder of this name.");
    await id.fill(name(1));
    await press("Add channel");
    await expect(dialog.getByRole("alert")).toContainText("There is a channel or a folder of that name already.");
    await id.fill("tenant.north");
    await dialog.getByLabel("Label 1", { exact: true }).fill("tier");
    await expect(dialog).toContainText("A label needs a name and a value.");
    await dialog.getByLabel("Value of label 1").fill("gold");
    await accessible(page, "a new channel");
    await press("Add channel");
    await expect(about).toContainText("Shown for tenant.north (tier: gold)");
    expect(readFileSync(file("clinker.toml"), "utf8")).toBe(`${settings}"tenant.north" = "channel/tenant.north"\n`);
    const overlay = file("channel/tenant.north/daily.channel.yaml");
    const start = readFileSync(overlay, "utf8");
    expect(start).toBe('channel:\n  target: "daily"\n');
    await press("Change its settings");
    // Its label puts it in the group at once.
    await expect(about).toContainText("The group gold sets it.");
    const least = about.getByLabel("least for tenant.north");
    await least.fill("70");
    await least.press("Enter");
    await press("Save for tenant.north");
    await expect(about).toContainText("1 change of its own");
    expect(readFileSync(overlay, "utf8")).toBe(`${start}vars:\n  static:\n    least: { type: int, default: 70 }\n`);
    await press("Another channel");
    await expect(dialog.getByRole("status")).toHaveText("5,001 channels");
  });
});

test("a value of a channel changes only its own characters", () => {
  const settings = read(pipeline.replace("least: { type: int, default: 1 }", "least: { type: int, default: 1 }\n    unit: { type: string, default: kg }\n    from: { type: date, default: \"2024-01-01\" }"))!.settings;
  const [least, unit, from] = settings;
  const start = blank("daily");
  const one = give(start, least, " 5 ")!;
  expect(one).toBe("channel:\n  target: daily\nvars:\n  static:\n    least: { type: int, default: 5 }\n");
  const two = give(one, unit, "7")!;
  expect(two).toBe(`${one}    unit: { type: string, default: "7" }\n`);
  expect(give(two, from, "2025-02-03")).toContain('from: { type: date, default: "2025-02-03" }');
  expect(own(two, "unit")).toBe("7");
  expect(give(two, least, "6")).toBe(two.replace("default: 5", "default: 6"));
  // The engine takes no number in quotes, whoever put them there.
  expect(give(two.replace("default: 5", "default: '5'"), least, "6")).toBe(two.replace("default: 5", "default: 6"));
  expect(give(two.replace("default: 5", 'default: "5"'), least, "many")).toBe(two.replace("default: 5", 'default: "many"'));
  expect(release(two, "unit")).toBe(one);
  expect(release(one, "least")).toBe(start);
  expect(release(start, "least")).toBeUndefined();

  // Everything else in the file stays as it is written.
  const theirs = `# north\r\nchannel: { target: daily }\r\nvars:\r\n  static:   # ours\r\n    # why\r\n    unit: { type: string, default: 'g', fixed: true } # grams\r\n    least: { type: int, default: 2 }\r\noverrides: [{ op: bypass, target: doubled }]\r\n`;
  expect(give(theirs, unit, "it's")).toBe(theirs.replace("'g'", "'it''s'"));
  expect(release(theirs, "least")).toBe(theirs.replace("    least: { type: int, default: 2 }\r\n", ""));
  const flow = "{ channel: { target: daily }, vars: { static: { a: { type: int, default: 1 } } } }\n";
  expect(give(flow, least, "3")).toBe("{ channel: { target: daily }, vars: { static: { a: { type: int, default: 1 }, least: { type: int, default: 3 } } } }\n");
  expect(release(flow, "a")).toBe("{ channel: { target: daily } }\n");
  expect(give("{ channel: { target: daily } }\n", least, "3")).toBe("{ channel: { target: daily }, vars: { static: { least: { type: int, default: 3 } } } }\n");
  // A value that another place repeats cannot go, and one that is no map stays.
  expect(release("channel: { target: daily }\nvars:\n  static:\n    a: &x { type: int, default: 1 }\n    b: *x\n", "a")).toBeUndefined();
  const block = "vars:\n  static:\n    unit:\n      type: string\n      default: | # why\n        yes\n# end\n";
  expect(give(block, unit, "no")).toBe('vars:\n  static:\n    unit:\n      type: string\n      default: "no" # why\n# end\n');
  expect(give("channel: { target: daily }\nvars: 3\n", least, "3")).toBeUndefined();
  expect(give("channel:\n\ttarget: daily\n", least, "3")).toBeUndefined();
});

test("a list of channels waits for a busy server", async ({ page }) => {
  await workspace(page, async () => {
    let refused = 0;
    await page.route("**/api/v1/channels", (route) => (refused < 3 ? (refused++, route.fulfill({ status: 503, json: {} })) : route.continue()));
    await page.getByRole("button", { name: "Choose a channel", exact: true }).click();
    const dialog = page.getByRole("dialog");
    await page.keyboard.type("4001");
    await expect(dialog.getByRole("status")).toHaveText("1 of 5,000 channels");
    await expect(dialog.getByRole("alert")).toHaveCount(0);
    expect(refused).toBe(3);
  });
});

test("the keyboard keeps its place when a channel is chosen and left", async ({ page }) => {
  await workspace(page, async () => {
    const about = page.getByRole("region", { name: "Channel", exact: true });
    const choose = page.getByRole("button", { name: "Choose a channel", exact: true });
    await choose.focus();
    await page.keyboard.press("Enter");
    await expect(page.getByLabel("Find a channel by its name or a label")).toBeFocused();
    await page.keyboard.type("4001");
    await expect(page.getByRole("dialog").getByRole("status")).toHaveText("1 of 5,000 channels");
    await page.getByRole("dialog").getByRole("button", { name: name(4001), exact: true }).press("Enter");
    await expect(about).toBeFocused();
    await about.getByRole("button", { name: "Show the pipeline alone" }).press("Enter");
    await expect(choose).toBeFocused();
  });
});

test("what a look-up went by is not told for a channel that can replace it", async ({ page }) => {
  await workspace(page, async ({ file }) => {
    const source = (name: string, fields: string) => `  - { type: source, name: ${name}, config: { name: ${name}, type: csv, path: ./${name}.csv, schema: [${fields.split(" ").map((f) => `{ name: ${f}, type: string }`).join(", ")}] } }\n`;
    const look = (by: string) => `{ type: combine, name: look, input: { o: orders, p: products }, config: { where: "o.${by} == p.sku", match: first, on_miss: null_fields, propagate_ck: driver, cxl: "emit id = o.id" } }`;
    writeFileSync(file("daily.yaml"), `pipeline: { name: daily }\nnodes:\n${source("orders", "id code alt")}${source("products", "sku")}  - ${look("code")}\n  - { type: sink, name: out, input: look, config: { name: out, type: csv, path: ./out.csv } }\n`);
    writeFileSync(file(`channel/${name(4323)}/daily.channel.yaml`), `channel: { target: daily }\noverrides: [{ op: replace, target: look, node: ${look("alt")} }]\n`);
    await page.reload();
    const press = (name: string) => page.getByRole("button", { name, exact: true }).click();
    const step = (name: string) => page.locator(".steps > li", { has: page.getByText(name, { exact: true }) });
    for (const [name, text] of [["orders", "id,code,alt\n1,B,A\n2,A,B\n"], ["products", "sku\nA\n"]]) {
      await step(name).locator(".stage-name").click();
      await press("Form");
      await page.locator(".form input[type=file]").first().setInputFiles({ name: `${name}.csv`, mimeType: "text/csv", buffer: Buffer.from(text) });
    }
    const details = page.locator(".details");
    // The record without a match is listed first.
    const unmatched = async (record: number) => {
      await step("look").locator(".stage-name").click();
      await press("Records");
      const first = details.getByRole("button", { name: /^Follow record/ }).first();
      await expect(first).toHaveText(`${record}`);
      await first.click();
    };
    await unmatched(1);
    await expect(details).toContainText("record 1 of orders at look", { ignoreCase: true });
    await expect(details).toContainText("It looked in products for sku B and found nothing.");
    await press("Show all");
    await press("Choose a channel");
    const dialog = page.getByRole("dialog");
    await dialog.getByLabel("Find a channel by its name or a label").fill("4323");
    await dialog.getByRole("button", { name: name(4323) }).click();
    await expect(page.locator(".run")).toContainText(`The saved version for ${name(4323)}. Tested`);
    await unmatched(2);
    await expect(details).toContainText("record 2 of orders at look", { ignoreCase: true });
    await expect(details).not.toContainText("It looked in");
  });
});
