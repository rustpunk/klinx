import type { Page } from "@playwright/test";
import type { Counted, Ends, Journey, Totals } from "../src/api";
import { schedule } from "../src/Flow";
import { consequence } from "../src/Details";
import type { Stage } from "../src/pipeline";
import { draw, unitFor } from "../src/strands";
import { chosen, doubled, repeated, sure, tally, tell, whole } from "../src/words";
import { expect, test } from "./server";

const outcome = (key: string, total: number, kind = "passed", ends = false) => ({ key, kind, total, shown: total, ends });
const step = (name: string, kind: string, inputs: string[], outcomes: object[], more: object = {}) =>
  ({ name, kind, inputs: inputs.map((stage) => ({ stage, port: null, lookup: false })), outcomes, out: 0, seen: true, supply: false, ...more }) as unknown as Counted;
const way = (count: number, steps: [string, string | null][], trouble = false) => ({ key: steps.map((s) => s.join()).join(), start: steps[0][0], count, shown: count, trouble, sure: true, way: steps }) as Journey;

const stages = [
  step("orders", "source", [], [outcome("ok", 20_000)]),
  step("prices", "source", [], [outcome("ok", 2)], { supply: true }),
  step("priced", "combine", ["orders"], [outcome("ok", 19_796), outcome("miss", 200, "unmatched"), outcome("bad", 4, "stopped", true)], {
    inputs: [
      { stage: "orders", port: null, lookup: false },
      { stage: "prices", port: null, lookup: true },
    ],
  }),
  step("out", "sink", ["priced"], [outcome("written", 19_996, "written")]),
];
const journeys = [
  way(19_796, [["orders", "ok"], ["priced", "ok"], ["out", "written"]]),
  way(200, [["orders", "ok"], ["priced", "miss"], ["out", "written"]], true),
  way(4, [["orders", "ok"], ["priced", "bad"]], true),
];

test("a line stands for a round number of records, and the smallest group still has one", () => {
  expect(unitFor([5])).toBe(1);
  expect(unitFor([25])).toBe(2);
  expect(unitFor([19_796, 200, 4])).toBe(1000);
  // More journeys than lines fit still get a line each.
  expect(unitFor(Array(40).fill(3))).toBe(5);
});

test("records without a problem and those with one are drawn from their input to their end", () => {
  const drawing = draw(stages, journeys)!;
  expect(drawing.unit).toBe(1000);
  const into = (row: number, journey: number) => drawing.segments.filter((s) => s.to === row && s.journey === journey);
  expect([0, 1, 2].map((j) => into(2, j).length)).toEqual([20, 1, 1]);
  // They are marked from the step where it happens, not before it.
  expect(into(2, 1).map((s) => s.hot)).toEqual([false]);
  expect(into(3, 1).map((s) => s.hot)).toEqual([true]);
  expect(into(3, 0).some((s) => s.hot)).toBe(false);
  expect(into(3, 2)).toEqual([]);
  expect(drawing.stubs).toMatchObject([{ row: 2, journey: 2, stopped: true }]);
  expect(drawing.supplies).toMatchObject([{ from: 1, to: 2 }]);
  // No two lines share a place.
  const places = drawing.segments.filter((s) => s.to === 2).map((s) => s.x);
  expect(new Set(places).size).toBe(places.length);
  expect(Math.max(...places)).toBeLessThan(drawing.width);
});

test("a looked-up source that is also read has a line to where it is looked up", () => {
  const both = [stages[0], { ...stages[1], supply: false }, stages[2], step("rows", "sink", ["prices"], [outcome("written", 2, "written")])];
  const drawing = draw(both, [journeys[0], way(2, [["prices", "ok"], ["rows", "written"]])])!;
  expect(drawing.supplies).toMatchObject([{ from: 1, to: 2 }]);
});

test("records that stop at a step that is only looked up are drawn to there", () => {
  const drawing = draw(
    [
      step("a", "source", [], [outcome("ok", 4)]),
      step("p", "transform", ["a"], [outcome("ok", 3), outcome("bad", 1, "stopped", true)], { supply: true }),
      step("q", "transform", ["p"], [outcome("ok", 3)], { supply: true }),
      step("c", "combine", [], [outcome("ok", 4)], {
        inputs: [
          { stage: "a", port: null, lookup: false },
          { stage: "q", port: null, lookup: true },
        ],
      }),
    ],
    [way(3, [["a", "ok"], ["p", "ok"], ["q", "ok"], ["c", "ok"]]), way(1, [["a", "ok"], ["p", "bad"], ["c", "ok"]], true)],
  )!;
  const into = (row: number) => drawing.segments.filter((s) => s.to === row).map((s) => s.journey).sort();
  expect([into(1), into(2), into(3)]).toEqual([[0, 0, 0, 1], [0, 0, 0], [0, 0, 0, 1]]);
  expect(drawing.stubs).toMatchObject([{ row: 1, journey: 1, stopped: true }]);
  expect(drawing.supplies).toMatchObject([{ from: 2, to: 3 }]);
  expect(drawing.stations).toHaveLength(4);
});

test("the lines fit beside the steps on a phone", () => {
  const drawing = draw(stages, journeys, true)!;
  expect(drawing.width).toBeLessThanOrEqual(80);
  expect(Math.max(...drawing.stations.map((s) => s.to))).toBeLessThan(drawing.width);
});

test("a step that makes many records from few does not get a line for each", () => {
  const many = [
    step("a", "source", [], [outcome("ok", 20)]),
    step("pairs", "combine", ["a"], [outcome("ok", 60_000)]),
    step("t", "transform", ["pairs"], [outcome("ok", 60_000)]),
  ];
  const drawing = draw(many, [way(20, [["a", "ok"], ["pairs", null]]), way(60_000, [["pairs", "ok"], ["t", "ok"]])])!;
  expect(drawing.unit).toBe(5000);
  expect(drawing.segments.length).toBeLessThan(50);
});

test("nothing is drawn when a step is listed before one that it reads", () => {
  expect(draw([stages[2], stages[0], stages[1], stages[3]], journeys)).toBeUndefined();
});

test("lines take only the connections that records took", () => {
  const to = (port: string, n: number) => ({ ...outcome(`to:${port}`, n, "to"), port });
  const drawing = draw(
    [
      step("a", "source", [], [outcome("ok", 4)]),
      step("r", "cull", ["a"], [outcome("kept", 2), to("gone", 2)]),
      step("t", "transform", [], [outcome("ok", 2)], { inputs: [{ stage: "r", port: "gone", lookup: false }] }),
      step("m", "merge", ["r", "t"], [outcome("ok", 4)]),
    ],
    [way(2, [["a", "ok"], ["r", "kept"], ["m", "ok"]]), way(2, [["a", "ok"], ["r", "to:gone"], ["t", "ok"], ["m", "ok"]])],
  )!;
  const taken = (from: number, to: number) => drawing.segments.filter((s) => s.from === from && s.to === to).map((s) => s.journey);
  expect([taken(1, 3), taken(1, 2), taken(2, 3)]).toEqual([[0, 0], [1, 1], [1, 1]]);
});

test("the headline claims no more than is known", () => {
  const ends = (records: number, through: number, unmatched: number, lost: number, clean: boolean, stopped = false): Ends => ({ records, through, unmatched, lost, stopped, clean });
  const plain = [step("orders", "source", [], [outcome("ok", 4)])];
  const only = (kind: string) => [step("priced", "combine", [], [outcome("x", 1, kind)])];
  const missed = (n: number) => [step("priced", "combine", [], [outcome("miss", n, "unmatched"), outcome("bad", 1, "stopped")])];
  const cases: [Ends, string, Counted[]?][] = [
    [ends(4, 4, 0, 0, true), "All 4 records go through without a problem"],
    [ends(1, 1, 0, 0, true), "The record goes through without a problem"],
    [ends(4, 2, 0, 0, true), "2 of 4 records go through"],
    [ends(4, 4, 0, 0, false, true), "4 records go through, but records stopped at priced and found no match at priced"],
    [ends(4, 3, 1, 0, false, true), "3 of 4 records go through, 1 of them without a match, but records stopped at priced", missed(1)],
    [ends(4, 4, 1, 0, false), "4 records go through, 1 of them without a match", missed(1)],
    [ends(5, 2, 1, 0, false), "2 of 5 records go through, but records found no match at priced", missed(3)],
    [ends(4, 2, 1, 2, false), "4 records were read, and 2 of them cannot be followed to the end. Records found no match at priced", missed(1)],
    [ends(4, 1, 0, 3, false, true), "4 records were read, and 3 of them cannot be followed to the end. Records stopped at priced and found no match at priced"],
    [ends(2, 1, 0, 0, false, true), "1 of 2 records goes through, but records were rejected", plain],
    [ends(2, 1, 0, 0, false, true), "1 of 2 records goes through, but records stopped at priced", only("stopped")],
    [ends(2, 1, 0, 0, false), "1 of 2 records goes through, but records found no match at priced", only("unmatched")],
    [ends(2, 2, 0, 0, false), "2 records go through, but it is not known whether all found a match at full", [step("full", "combine", [], [outcome("ok", 2)], { unsaid: true })]],
    [ends(2, 2, 0, 0, false), "2 records go through, but it is not certain that nothing went wrong", plain],
    [ends(4, 0, 0, 4, true), "4 records were read, and they cannot be followed to the end"],
    [ends(4, 1, 0, 3, true), "4 records were read, and 3 of them cannot be followed to the end"],
    [ends(0, 0, 0, 0, true), "No records were read"],
    [ends(1, 0, 0, 0, true), "The record does not go through"],
    [ends(1, 0, 0, 0, false, true), "0 of 1 record goes through, but records stopped at priced", only("stopped")],
    // One group without a match counts for its records, which are as many as the misses.
    [ends(5, 5, 2, 0, false), "5 records go through, but records found no match at priced and named", [step("sums", "aggregate", [], []), step("priced", "combine", ["sums"], [outcome("miss", 1, "unmatched")]), step("named", "combine", ["priced"], [outcome("miss", 1, "unmatched")])]],
  ];
  // Where a problem is only possible beside the numbers, the steps say so.
  for (const [facts, says, at] of cases) expect(whole(facts, at ?? (facts.clean ? plain : stages))).toBe(says);
  // A way that leaves something open is not called free of problems.
  const [open] = tell([{ ...journeys[0], sure: false }], stages);
  expect(open.says(3)).toBe("3 records go to out");
  const [lost] = tell([way(3, [["orders", "ok"], ["priced", null]])], stages);
  expect(lost.says(3)).toBe("3 records go to priced, and cannot be followed past priced");
  // Copies that go on elsewhere are not passed over.
  const branch = [stages[0], step("few", "transform", ["orders"], [outcome("no", 2, "left_out", true), outcome("bad", 2, "stopped", true)]), step("m", "merge", ["orders"], [])];
  const [left, stopped] = tell([way(2, [["orders", "ok"], ["few", "no"], ["m", null]]), way(2, [["orders", "ok"], ["few", "bad"], ["m", null]])], branch);
  expect(left.where).toContain("but also not followed past m");
  expect(left.says(2)).toBe("2 records are left out at few, but also go to m, and cannot be followed past m");
  expect(stopped.where).toContain("but also not followed past m");
  expect(stopped.says(2)).toContain("but also go to m, and cannot be followed past m");
});

test("every problem of a journey is named", () => {
  const steps = [...stages.slice(0, 3), step("few", "transform", ["priced"], [outcome("no", 2, "left_out", true), outcome("bad", 2, "stopped", true)])];
  const [plain, missed, stopped, twice] = tell(
    [
      way(2, [["orders", "ok"], ["priced", "ok"], ["few", "no"]]),
      way(2, [["orders", "ok"], ["priced", "miss"], ["few", "no"]], true),
      way(1, [["orders", "ok"], ["priced", "miss"], ["few", "bad"]], true),
      way(1, [["orders", "ok"], ["priced", "bad"], ["few", "bad"]], true),
    ],
    steps,
  );
  expect(plain).toMatchObject({ what: "left out at few", bad: false });
  expect(missed).toMatchObject({ what: "no match at priced, left out at few", bad: true, at: "priced" });
  expect(missed.says(2)).toBe("2 records found no match at priced and are left out at few");
  expect(stopped.what).toBe("no match at priced, stopped at few");
  expect(twice.what).toBe("stopped at priced and few");
  expect(twice.says(1)).toBe("1 record stopped at priced and few");
});

const bar = (page: Page) => page.getByRole("region", { name: "Journeys" });
const row = (page: Page, stage: string) => page.locator(".steps > li", { has: page.locator(".stage-name strong", { hasText: new RegExp(`^${stage}$`) }) });

test("records that went the same way are counted, shown and followed together", async ({ page, demo }) => {
  await page.goto(`${demo}/?pipeline=order_fulfillment.yaml`);
  await expect(page.locator(".headline")).toHaveText("5 records go through, 1 of them without a match");
  await expect(bar(page).getByRole("button")).toHaveText(["5all recordsin 3 journeys", "3matchedto fulfilled_orders", "1matchedto priority_report", /1.*no matchto priority_report/]);
  await expect(page.locator(".strands .strand.hot")).toHaveCount(2);

  await bar(page).getByRole("button", { name: /no match/ }).click();
  await expect(bar(page).getByRole("button", { name: /no match/ })).toHaveAttribute("aria-pressed", "true");
  await expect(row(page, "orders")).toContainText("1 read, 4 others");
  await expect(row(page, "priority_report")).toContainText("1 would be written, 1 other");
  await expect(row(page, "fulfilled_orders")).toContainText("3 others would be written");
  // The lines of all other records step back.
  await expect(page.locator(".strands .strand:not(.faint)")).toHaveCount(4);

  await bar(page).getByRole("button", { name: /all records/ }).click();
  await expect(row(page, "orders")).toContainText(/^(?!.*other).*5 read/s);
});

const choice = (page: Page) => page.getByRole("group", { name: "Chosen records" });
const number = (page: Page, stage: string, name: RegExp) => row(page, stage).locator(".counts").getByRole("button", { name });

test("copies of a chosen record are not called others", () => {
  const to = (port: string, total: number, shown: number) => ({ ...outcome(`to:${port}`, total, "to"), port, shown }) as Counted["outcomes"][number];
  const split = (...outcomes: Counted["outcomes"]) => step("r", "route", ["a"], outcomes, { received: 3 });
  const said = (s: Counted) => s.outcomes.map((o) => tally(o, s, true, repeated([s]).has("r"))).map((t) => `${t.n} ${t.says}${t.rest && `, ${t.rest}`}`);
  expect(said(split(to("low", 3, 3), to("high", 3, 0)))).toEqual(["3 to low", "3 to high, not chosen"]);
  expect(said(split(to("low", 2, 1), to("high", 2, 0)))).toEqual(["1 to low, 1 not chosen", "2 to high, not chosen"]);
  expect(said(split(to("low", 2, 2), to("high", 1, 0)))).toEqual(["2 to low", "1 other to high"]);
});

test("copies are known wherever they go", () => {
  const at = (name: string, kind: string, reads: [string, string | null][], total: number, received = total) =>
    ({ ...step(name, kind, [], [outcome("ok", total)], { received }), inputs: reads.map(([stage, port]) => ({ stage, port, lookup: false })) }) as Counted;
  const branches = (sent: number) => [at("a", "source", [], 5), at("r", "route", [["a", null]], sent, 5), at("x", "transform", [["r", "big"]], 3), at("y", "transform", [["r", "low"]], 3), at("both", "merge", [["x", null], ["y", null]], sent)];
  expect([...repeated(branches(5))]).toEqual([]);
  expect([...repeated(branches(8))].sort()).toEqual(["both", "r", "x", "y"]);
  // Without a split, a step that two others read gives a copy to each.
  const read = [at("a", "source", [], 5), at("x", "transform", [["a", null]], 5), at("y", "transform", [["a", null]], 5), at("both", "merge", [["x", null], ["y", null]], 10), at("sums", "aggregate", [["both", null]], 2, 10), at("out", "sink", [["sums", null]], 2)];
  expect([...repeated(read)]).toEqual(["both"]);
  expect([...repeated([...read].reverse())]).toEqual(["both"]);
  // One record can become several in a calculation.
  const lists = [at("a", "source", [], 1), at("each", "transform", [["a", null]], 3, 1), at("out", "sink", [["each", null]], 3)];
  expect([...repeated(lists)]).toEqual(["each", "out"]);
  // Records that are not counted can hide them.
  const pairs = [at("a", "source", [], 2), at("found", "combine", [["a", null]], 2), at("all", "merge", [["found", null]], 2), at("sums", "aggregate", [["all", null]], 1, 2)];
  expect([...repeated(pairs)]).toEqual([]);
  expect([...repeated(pairs, true)]).toEqual(["found", "all"]);
  expect([...repeated(pairs.map((s) => ({ ...s, seen: s.name !== "found" })))]).toEqual(["found", "all"]);
});

test("a group stops copies, but its groups are others", () => {
  const at = (name: string, kind: string, reads: string[], outcomes: object[], received: number) => step(name, kind, reads, outcomes, { received });
  const some = (key: string, total: number, kind: string, shown: number) => ({ ...outcome(key, total, kind), shown }) as Counted["outcomes"][number];
  const sums = at("sums", "aggregate", ["both"], [some("groups", 3, "groups", 1), { ...some("bad", 2, "stopped", 1), category: "aggregate_finalize" }], 8);
  const all = [at("a", "source", [], [outcome("ok", 4)], 4), at("both", "transform", ["a"], [outcome("ok", 8)], 4), sums];
  const said = sums.outcomes.map((o) => tally(o, sums, true, doubled(sums, repeated(all))));
  expect(said.map((t) => t.rest)).toEqual(["2 others", "1 not chosen"]);
  expect(repeated(all).has("sums")).toBe(false);
});

test("nothing fits where nothing does at the step of the condition", () => {
  const lost = { ...step("a", "source", [], [{ ...outcome("ok", 4), shown: 0 }]), followed: false } as Counted;
  const sums = step("sums", "aggregate", ["a"], [{ ...outcome("groups", 3, "groups"), shown: 0 }]);
  expect(chosen([lost, sums], ["sums"])).toEqual({ shown: 0, total: 4 });
  expect(chosen([lost, sums], ["a"])).toBeUndefined();
  expect(chosen([lost, { ...sums, outcomes: [outcome("groups", 3, "groups") as Counted["outcomes"][number]] }], ["sums"])).toBeUndefined();
  // Each of two conditions can fit another copy of the same record.
  const read = step("a", "source", [], [{ ...outcome("ok", 3), shown: 1 }]);
  const found = step("c", "combine", ["a"], [{ ...outcome("matched", 3), shown: 0 }]);
  const copies = new Set(["c"]);
  expect(chosen([read, found], ["c", "c"], copies)).toEqual({ shown: 1, total: 3 });
  expect(chosen([lost, found], ["c", "c"], copies)).toBeUndefined();
  expect(chosen([lost, found], ["c"], copies)).toEqual({ shown: 0, total: 4 });
  // It is not known what fits where the step of a condition cannot be followed to.
  const unread = step("b", "source", [], [{ ...outcome("ok", 4), shown: 0 }]);
  expect(chosen([unread, { ...found, followed: false } as Counted], ["b", "c"])).toBeUndefined();
  // Nothing came to the step at all, which says less if the run failed.
  const empty = step("out", "sink", ["sums"], [outcome("written", 0, "written")]);
  expect(chosen([lost, empty], ["out"])).toEqual({ shown: 0, total: 4 });
  expect(chosen([lost, empty], ["out"], new Set(), true)).toBeUndefined();
  // Copies can also be in different groups, wherever those go.
  const after = step("s1", "sink", ["sums"], [{ ...outcome("written", 2, "written"), shown: 0 }]);
  expect(chosen([lost, { ...found, outcomes: [{ ...found.outcomes[0], shown: 0 }] }, after], ["c", "s1"], copies)).toBeUndefined();
  expect(chosen([lost, after], ["a", "s1"])).toBeUndefined();
  expect(chosen([lost, after], ["s1", "s1"])).toEqual({ shown: 0, total: 4 });
  // A group is chosen when each of them fits another of its records.
  const none = { ...read, outcomes: [{ ...read.outcomes[0], shown: 0 }] };
  const group = step("sums", "aggregate", ["a"], [{ ...outcome("groups", 2, "groups"), shown: 1 }]);
  expect(chosen([none, group], ["a", "a"])).toBeUndefined();
});

test("an errors file is not said to list chosen records when others may be the listed ones", () => {
  const says = (shown: number) => consequence({ ...outcome("bad", 3, "stopped", true), shown, listed: 1 } as Counted["outcomes"][number], { name: "n" } as Stage, {} as Totals);
  expect(says(3)).toContain("It would list 1 of the 3 in an errors file.");
  expect(says(2)).toContain("Of all 3 stopped here in this way, it would list 1 in an errors file.");
});

test("a chosen record may have come where none is counted", () => {
  const a = step("a", "source", [], [outcome("ok", 3)]);
  const none = new Set<string>();
  expect(sure([a], false, none, true)).toBe(true);
  expect(sure([a], true, none, false)).toBe(false);
  expect(sure([a, { ...a, seen: false }], false, none, false)).toBe(false);
  expect(sure([a], false, new Set(["c"]), false)).toBe(false);
  // Each of two conditions can fit another record of a group.
  const sums = step("sums", "aggregate", ["a"], [outcome("groups", 2, "groups")]);
  expect([false, true].map((several) => sure([a, sums], false, none, several))).toEqual([true, false]);
});

test("a number of groups is not taken for one of records", () => {
  const facts = { records: 5, through: 3, unmatched: 3, lost: 0, stopped: false, clean: false };
  const priced = step("priced", "combine", ["sums"], [outcome("miss", 3, "unmatched")]);
  expect(whole(facts, [step("sums", "aggregate", [], []), priced])).toBe("3 of 5 records go through, but records found no match at priced");
  // Groups that records are looked up in do not miss themselves.
  const table = { ...priced, inputs: [{ stage: "orders", port: null, lookup: false }, { stage: "sums", port: null, lookup: true }] } as Counted;
  expect(whole(facts, [step("sums", "aggregate", [], []), table])).toBe("3 of 5 records go through without a match");
  // Groups made later say nothing about it.
  expect(whole(facts, [step("priced", "combine", [], [outcome("miss", 3, "unmatched")]), step("sums", "aggregate", ["priced"], [])])).toBe("3 of 5 records go through without a match");
});

test("the line being edited is not under the bar", async ({ page, demo }) => {
  await page.setViewportSize({ width: 1440, height: 500 });
  await page.goto(`${demo}/?pipeline=order_fulfillment.yaml`);
  await number(page, "product_lookup", /4 matched/).click();
  await page.getByRole("button", { name: "YAML", exact: true }).click();
  await page.locator(".cm-content").focus();
  await page.keyboard.press("Control+End");
  for (let i = 0; i < 50; i++) {
    await page.keyboard.press("ArrowUp");
    const [bar, caret] = await page.evaluate(() => [".picked-out", ".cm-cursor-primary"].map((s) => document.querySelector(s)!.getBoundingClientRect().toJSON() as DOMRect));
    expect(caret.top >= bar.bottom - 1 || caret.bottom <= bar.top, `line ${i}`).toBe(true);
  }
});

test("a click on a number replaces what was chosen", async ({ page, demo }) => {
  await page.goto(`${demo}/?pipeline=order_fulfillment.yaml`);
  await expect(page.getByText("All records are shown.")).toBeVisible();
  await number(page, "product_lookup", /1 no match found/).click();
  await expect(choice(page)).toContainText("Showing 1 of 5 records: product_lookup: no match found");
  await expect(bar(page)).toContainText("3 others");
  for (const said of await page.locator(".counts, .journeys li").allTextContents()) expect(said).not.toMatch(/\b0\b/);

  await number(page, "product_lookup", /4 others matched/).click();
  await expect(choice(page)).toContainText("Showing 4 of 5 records: product_lookup: matched");
  await expect(number(page, "product_lookup", /4 matched/)).toHaveAttribute("aria-pressed", "true");
  await expect(row(page, "product_lookup")).toContainText("1 other found no match");
  await expect(row(page, "priority_report")).toContainText("1 would be written, 1 other");

  // The only number of a step can be chosen as well.
  await number(page, "fulfilled_orders", /3 would be written/).click();
  await expect(choice(page)).toContainText("Showing 3 of 5 records: fulfilled_orders: would be written");
  await number(page, "fulfilled_orders", /3 would be written/).click();
  await expect(choice(page)).toHaveCount(0);

  // A condition that is searched for adds to the choice.
  await number(page, "product_lookup", /4 matched/).click();
  await page.getByLabel("Field to search").selectOption("order_id");
  await page.getByLabel("Comparison").selectOption("is");
  await page.getByLabel("Value to find").fill("nothing has this");
  await page.getByRole("button", { name: "Find", exact: true }).click();
  await expect(choice(page)).toContainText("No records fit all of these:");
  await page.getByRole("button", { name: /^Stop showing only order_id/ }).click();
  await expect(choice(page)).toContainText("Showing 4 of 5 records");
  // All that the only source read is no choice.
  await number(page, "orders", /4 read, 1 other/).click();
  await expect(choice(page)).toHaveCount(0);
});

for (const [width, height] of [[1440, 500], [320, 500]])
  test(`the choice stays in view, ${width}`, async ({ page, demo }) => {
    await page.setViewportSize({ width, height });
    await page.goto(`${demo}/?pipeline=order_fulfillment.yaml`);
    const target = number(page, "product_lookup", /matched/);
    await target.scrollIntoViewIfNeeded();
    const before = (await target.boundingBox())!.y;
    await target.click();
    await expect(choice(page)).toContainText("Showing 4 of 5 records");
    // Nothing moves away from under the pointer.
    if (width > 620) expect(Math.abs((await target.boundingBox())!.y - before)).toBeLessThan(3);
    await row(page, "priority_report").scrollIntoViewIfNeeded();
    await expect(page.getByRole("button", { name: "Show all", exact: true })).toBeInViewport({ ratio: 1 });
    await page.getByRole("button", { name: "Show all", exact: true }).click();
    await expect(choice(page)).toHaveCount(0);
  });

test("several conditions hide nothing that has the keyboard", async ({ page, demo }) => {
  await page.setViewportSize({ width: 320, height: 500 });
  await page.goto(`${demo}/?pipeline=order_fulfillment.yaml`);
  await number(page, "product_lookup", /4 matched/).click();
  for (const value of ["-1", "-2", "-3"]) {
    await page.getByLabel("Comparison").selectOption("above");
    await page.getByLabel("Field to search").selectOption("quantity");
    await page.getByLabel("Value to find").fill(value);
    await page.getByRole("button", { name: "Find", exact: true }).click();
    await expect(page.getByRole("button", { name: new RegExp(`^Stop showing only .*${value}$`) })).toBeAttached();
  }
  const covered = () =>
    page.evaluate(() => {
      const [bar, at] = [document.querySelector(".picked-out")!, document.activeElement!];
      return !bar.contains(at) && at !== document.body && at.getBoundingClientRect().top < bar.getBoundingClientRect().bottom && at.getBoundingClientRect().bottom > bar.getBoundingClientRect().top;
    });
  await row(page, "priority_report").locator(".stage-name").focus();
  for (let i = 0; i < 25; i++) {
    await page.keyboard.press("Shift+Tab");
    if (await page.evaluate(() => document.activeElement?.matches(".picked-out *, .journeys *"))) break;
    expect(await covered()).toBe(false);
  }
  expect(await page.locator(".picked-out").evaluate((e) => e.clientHeight)).toBeLessThan(130);
  // With its button gone, the keyboard goes on from the same place.
  await page.getByRole("button", { name: "Show all", exact: true }).press("Enter");
  await expect(page.getByText("All records are shown.")).toBeFocused();
});

test("the choice is named and can be undone while the YAML is incomplete", async ({ page, demo }) => {
  await page.goto(`${demo}/?pipeline=order_fulfillment.yaml`);
  await number(page, "product_lookup", /1 no match found/).click();
  await expect(choice(page)).toContainText("Showing 1 of 5 records");
  await page.getByRole("button", { name: "YAML", exact: true }).click();
  await page.locator(".cm-content").getByText("on_miss: null_fields").click();
  await page.keyboard.press("End");
  await page.keyboard.type(" [");
  await page.getByRole("button", { name: "Steps", exact: true }).click();
  await expect(choice(page)).toContainText("Showing 1 of 5 records");
  await choice(page).getByRole("button", { name: "Show all" }).press("Enter");
  await expect(page.getByText("All records are shown.")).toBeFocused();
  await expect(row(page, "orders")).toContainText("5 read");
});

test("a link from Rejected shows its records however often it is used", async ({ page, demo }) => {
  await page.goto(`${demo}/?pipeline=order_fulfillment.yaml`);
  for (let i = 0; i < 2; i++) {
    await page.getByRole("button", { name: "Rejected", exact: true }).click();
    await page.getByRole("button", { name: "Show 2 records" }).first().click();
    await expect(choice(page)).toContainText("Showing 2 of 5 records");
  }
});

test("the keyboard stays with the choice as conditions are removed", async ({ page, demo }) => {
  await page.goto(`${demo}/?pipeline=order_fulfillment.yaml`);
  await number(page, "product_lookup", /4 matched/).click();
  await page.getByRole("button", { name: /^Follow record/ }).first().click();
  await choice(page).getByRole("button", { name: /^Stop showing only product_lookup: record/ }).press("Enter");
  await expect(choice(page)).toContainText("Showing 4 of 5 records");
  await expect(choice(page).getByRole("button", { name: "Show all" })).toBeFocused();
});

test("the only source opens its step in a run that fails too", async ({ page, demo }) => {
  await page.goto(`${demo}/?pipeline=order_fulfillment.yaml`);
  await expect(page.locator(".headline")).toBeVisible();
  await page.getByRole("button", { name: "Form", exact: true }).click();
  await page.getByRole("radio", { name: /Fail the whole run/ }).check();
  await expect(page.locator(".run")).toContainText("This run would fail.");
  await number(page, "orders", /5 read/).click();
  await expect(choice(page)).toHaveCount(0);
  await expect(page.locator(".picked-out")).toContainText("All records are shown.");
  await expect(page.getByRole("region", { name: "Details" })).toContainText("orders");
  // That step was finished, so the failure is not why nothing fits.
  await page.getByLabel("Field to search").selectOption("order_id");
  await page.getByLabel("Value to find").fill("nope");
  await page.getByRole("button", { name: "Find", exact: true }).click();
  await expect(choice(page)).toContainText("No records fit: order_id is nope");
});

test("a line reaches each step as it opens and closes", async ({ page, demo }) => {
  await page.goto(`${demo}/?pipeline=order_fulfillment.yaml`);
  await expect(page.locator(".strands")).toBeVisible();
  for (const stage of ["orders", "route_priority", "priority_report"]) {
    await row(page, stage).locator(".stage-name").click();
    await expect(async () => {
      const [names, stations] = await Promise.all([".stage-name strong", ".station, .supply-dot"].map((s) => page.locator(s).evaluateAll((all) => all.map((e) => e.getBoundingClientRect()).map((b) => (b.top + b.bottom) / 2).sort((a, b) => a - b))));
      expect(stations).toHaveLength(names.length);
      for (const [i, y] of stations.entries()) expect(Math.abs(y - names[i])).toBeLessThan(6);
    }).toPass();
  }
});

test("one followed record says what each step made of it", async ({ page, demo }) => {
  await page.goto(`${demo}/?pipeline=order_fulfillment.yaml`);
  await page.getByRole("button", { name: "Follow record 3", exact: true }).click();
  await expect(row(page, "orders").locator(".made")).toContainText("PROD-X");
  await expect(row(page, "normalize_fields").locator(".made")).toContainText("line_total199.98");
  await expect(row(page, "normalize_fields").locator(".made")).not.toContainText("PROD-X");
});

test("numbers of an earlier version are never the headline of a draft", async ({ page, demo }) => {
  await page.goto(`${demo}/?pipeline=order_fulfillment.yaml`);
  await expect(page.locator(".headline")).toBeVisible();
  await page.route("**/demo/trial/start", (r) => r.fulfill({ status: 500, json: {} }));
  await page.getByRole("button", { name: "Form", exact: true }).click();
  await page.getByRole("radio", { name: /Leave the record out/ }).check();
  await expect(page.locator(".run")).toContainText("The test did not run.");
  await expect(page.locator(".run")).toContainText("The counts below are from an earlier version.");
  await expect(page.locator(".headline")).toHaveCount(0);
});

test("a draft that cannot be tested says that the counts are older", async ({ page, demo }) => {
  await page.goto(`${demo}/?pipeline=order_fulfillment.yaml`);
  await expect(page.locator(".headline")).toBeVisible();
  await page.route("**/demo/trial/start", (r) => r.fulfill({ status: 422, json: { error: "unsupported", stage: "orders", feature: "x" } }));
  await page.getByRole("button", { name: "Form", exact: true }).click();
  await page.getByRole("radio", { name: /Leave the record out/ }).check();
  await expect(page.locator(".strands.old")).toBeVisible();
  await expect(page.locator(".run")).toContainText("The counts below are from an earlier version.");
});

test("an answer about other records is not shown while the next is awaited", async ({ page, demo }) => {
  await page.goto(`${demo}/?pipeline=order_fulfillment.yaml`);
  await bar(page).getByRole("button", { name: /no match/ }).click();
  await expect(page.locator(".headline")).toHaveText("1 record goes to priority_report without a match at product_lookup");
  let answer = () => {};
  const held = new Promise<void>((done) => (answer = done));
  await page.route("**/demo/trial/ask", async (r) => {
    await held;
    await r.continue();
  });
  await bar(page).getByRole("button", { name: /to fulfilled_orders/ }).click();
  await expect(page.locator(".headline")).toHaveText("5 records go through, 1 of them without a match");
  await expect(row(page, "orders")).not.toContainText("of 5");
  answer();
  await expect(page.locator(".headline")).toHaveText("3 records go to fulfilled_orders without a problem");
});

test("a draft shows what its steps passed on before", async ({ page, demo }) => {
  await page.goto(`${demo}/?pipeline=order_fulfillment.yaml`);
  await expect(page.locator(".headline")).toBeVisible();
  await page.getByRole("button", { name: "Form", exact: true }).click();
  await page.getByRole("radio", { name: /Leave the record out/ }).check();
  await expect(row(page, "product_lookup").locator(".out")).toContainText("was 5");
  await expect(row(page, "fulfilled_orders").locator(".out")).not.toContainText("was");
  await expect(bar(page)).toContainText("left out at product_lookup");
});

test("nothing is said to be missing when a looked-up record is chosen with a condition at the look-up", async ({ page, demo }) => {
  await page.goto(`${demo}/?pipeline=order_fulfillment.yaml`);
  await expect(page.locator(".headline")).toBeVisible();
  await row(page, "products").locator(".stage-name").click();
  await page.getByRole("button", { name: /^Follow record 1/ }).click();
  await row(page, "product_lookup").locator(".stage-name").click();
  await page.getByLabel("Field to search").selectOption("product_name");
  await page.getByLabel("Value to find").fill("Widget");
  await page.getByRole("button", { name: "Find", exact: true }).click();
  const unknown = async () => {
    await expect(choice(page)).toContainText("Showing only some records");
    await expect(page.locator(".headline")).toHaveText("Only the records you chose");
  };
  await unknown();
  // The same goes for a condition at each of the two inputs.
  await page.getByRole("button", { name: "Show all", exact: true }).click();
  for (const [stage, filters] of [["products", 1], ["orders", 2]] as const) {
    await row(page, stage).locator(".stage-name").click();
    await page.getByLabel("Field to search").selectOption("product_code");
    await page.getByLabel("Value to find").fill("PROD-A");
    await page.getByRole("button", { name: "Find", exact: true }).click();
    await expect(choice(page).locator(".chip")).toHaveCount(filters === 1 ? 0 : 2);
  }
  await unknown();
});

for (const fails of [false, true])
  test(`the details of a step agree with the bar${fails ? " in a run that fails" : ""}`, async ({ page, demo }) => {
    await page.goto(`${demo}/?pipeline=order_fulfillment.yaml`);
    await expect(page.locator(".headline")).toBeVisible();
    if (fails) {
      await page.getByRole("button", { name: "Form", exact: true }).click();
      await page.getByRole("radio", { name: /Fail the whole run/ }).check();
      await expect(page.locator(".run")).toContainText("This run would fail.");
    }
    await row(page, "orders").locator(".stage-name").click();
    await page.getByRole("button", { name: "Records", exact: true }).click();
    await page.getByLabel("Field to search").selectOption("order_id");
    await page.getByLabel("Value to find").fill("nope");
    await page.getByRole("button", { name: "Find", exact: true }).click();
    await expect(choice(page)).toContainText("No records fit: order_id is nope");
    await expect(page.getByRole("region", { name: "Details" }).getByRole("heading").first()).toHaveText(`None of these ${fails ? "is counted at" : "reached"} orders`);
  });

test("pointing at a number shows its lines, without choosing it", async ({ page, demo }) => {
  await page.goto(`${demo}/?pipeline=order_fulfillment.yaml`);
  const lines = page.locator(".strands .strand:not(.faint)");
  await expect(page.locator(".strands .strand.hot")).toHaveCount(2);
  const every = await lines.count();
  await number(page, "product_lookup", /1 no match found/).hover();
  await expect(lines).toHaveCount(4);
  await expect(bar(page).locator("li.aside")).toHaveCount(2);
  await expect(row(page, "orders")).toContainText(/^(?!.*other).*5 read/s);
  await page.locator(".headline").hover();
  await expect(lines).toHaveCount(every);
  // The same from the keyboard, and it ends where the focus leaves.
  await number(page, "product_lookup", /4 matched/).focus();
  await page.keyboard.press("Tab");
  await expect(lines).toHaveCount(4);
  await page.keyboard.press("Shift+Tab");
  await expect(lines).not.toHaveCount(4);
});

test("bars of all steps have one scale, and fill with what is chosen", async ({ page, demo }) => {
  await page.goto(`${demo}/?pipeline=order_fulfillment.yaml`);
  const strip = (stage: string) => row(page, stage).locator(".strip");
  const width = async (stage: string) => (await strip(stage).boundingBox())!.width;
  await expect(strip("orders")).toBeVisible();
  const all = await width("orders");
  expect(await width("product_lookup")).toBeCloseTo(all, 0);
  expect(await width("fulfilled_orders")).toBeCloseTo((all * 3) / 5, 0);
  // What is only looked up is no part of the records that go through.
  await expect(strip("products")).toHaveCount(0);
  await number(page, "product_lookup", /1 no match found/).click();
  const filled = (stage: string) => strip(stage).evaluate((el) => [...el.children].map((part) => Math.round((part.firstElementChild!.getBoundingClientRect().width / part.getBoundingClientRect().width) * 100)));
  await expect.poll(() => filled("orders")).toEqual([20]);
  await expect.poll(() => filled("product_lookup")).toEqual([0, 100]);
  expect(await width("orders")).toBeCloseTo(all, 0);
});

test("an edit lights up the steps whose numbers it changed, and a choice lights up none", async ({ page, demo }) => {
  await page.goto(`${demo}/?pipeline=order_fulfillment.yaml`);
  await number(page, "product_lookup", /1 no match found/).click();
  await expect(row(page, "orders")).toContainText("1 read, 4 others");
  const lit = () => page.locator(".stage-head").evaluateAll((all) => all.flatMap((el) => (el.getAnimations().length ? el.querySelector("strong")!.textContent : [])));
  expect(await lit()).toEqual([]);
  await page.getByRole("button", { name: "Show all" }).click();
  await page.getByRole("button", { name: "Form", exact: true }).click();
  await page.getByRole("radio", { name: /Leave the record out/ }).check();
  await expect.poll(lit, { intervals: [50] }).toEqual(["product_lookup", "route_priority", "priority_report"]);
});

const play = (page: Page) => page.getByRole("button", { name: "Show records moving along the lines" });
const stop = (page: Page) => page.getByRole("button", { name: "Stop the moving records" });
/** The rows of the list that a dot is drawn beside. */
const dots = (page: Page) =>
  page.locator("canvas.flow").evaluate((el: HTMLCanvasElement) => {
    const { data } = el.getContext("2d")!.getImageData(0, 0, el.width, el.height);
    const scale = el.height / el.getBoundingClientRect().height;
    const inked = new Set<number>();
    for (let i = 3; i < data.length; i += 4) if (data[i]) inked.add(Math.floor(i / 4 / el.width / scale));
    return [...document.querySelectorAll<HTMLElement>(".steps > li")].flatMap((li) => (inked.has(li.offsetTop + 24) ? li.querySelector("strong")!.textContent! : []));
  });

test("records move along the lines for a moment, or until they are stopped", async ({ page, demo }) => {
  await page.goto(`${demo}/?pipeline=order_fulfillment.yaml`);
  await expect(stop(page)).toBeVisible();
  await expect.poll(() => dots(page), { intervals: [50] }).not.toEqual([]);
  // What starts by itself ends within five seconds.
  await expect(play(page)).toBeVisible({ timeout: 5000 });
  expect(await dots(page)).toEqual([]);
  await number(page, "product_lookup", /1 no match found/).click();
  await stop(page).click();
  await expect(play(page)).toBeVisible();
  expect(await dots(page)).toEqual([]);
  await play(page).click();
  await page.waitForTimeout(5500);
  await stop(page).click();
  await expect(play(page)).toBeVisible();
});

test("nothing moves by itself for someone who asks for less motion", async ({ page, demo }) => {
  await page.emulateMedia({ reducedMotion: "reduce" });
  await page.goto(`${demo}/?pipeline=order_fulfillment.yaml`);
  await number(page, "product_lookup", /1 no match found/).click();
  await expect(row(page, "orders")).toContainText("1 read, 4 others");
  await expect(play(page)).toBeVisible();
  expect(await dots(page)).toEqual([]);
  await row(page, "orders").locator(".stage-name").click();
  await expect(page.locator(".steps.sliding")).toHaveCount(0);
  await play(page).click();
  await expect(stop(page)).toBeVisible();
});

test("one record goes its way on one line and rests at its last step", async ({ page, demo }) => {
  await page.goto(`${demo}/?pipeline=order_fulfillment.yaml`);
  await row(page, "orders").locator(".stage-name").click();
  await page.getByRole("button", { name: "Follow record 1", exact: true }).click();
  await expect(page.locator(".strands .strand:not(.faint)")).toHaveCount(4);
  await expect(stop(page)).toBeVisible();
  await expect(play(page)).toBeVisible();
  expect(await dots(page)).toEqual(["priority_report"]);
  // It stays beside its step when the rows above get another height.
  await row(page, "products").locator(".stage-name").click();
  await expect(page.locator(".steps.sliding")).toHaveCount(0);
  await expect.poll(() => dots(page)).toEqual(["priority_report"]);
});

test("steps slide open, and the lines go with them", async ({ page, demo }) => {
  await page.goto(`${demo}/?pipeline=order_fulfillment.yaml`);
  await expect(play(page)).toBeVisible();
  // How far any mark on the lines is from the nearest name, in each picture.
  const seen = await page.evaluate(async () => {
    const rows = [...document.querySelectorAll<HTMLElement>(".steps > li")];
    const pictures: { sliding: boolean; apart: number; last: number }[] = [];
    rows[0].querySelector<HTMLElement>(".stage-name")!.click();
    do {
      // An observer made now is told last, so this is what gets painted.
      await new Promise(requestAnimationFrame);
      await new Promise<void>((done) => {
        const last = new ResizeObserver(() => {
          last.disconnect();
          done();
        });
        last.observe(document.body);
      });
      const names = rows.map((li) => li.getBoundingClientRect().top + 24);
      const marks = [...document.querySelectorAll(".station")].map((s) => s.getBoundingClientRect()).map((r) => r.top + r.height / 2);
      pictures.push({ sliding: !!document.querySelector(".sliding"), apart: Math.max(...marks.map((y) => Math.min(...names.map((n) => Math.abs(n - y))))), last: names[1] });
    } while (pictures.at(-1)!.sliding || pictures.length < 5);
    return pictures;
  });
  expect(seen.filter((p) => p.sliding).length).toBeGreaterThan(3);
  expect(Math.max(...seen.map((p) => p.apart))).toBeLessThan(2);
  // The next step starts where it was, and ends below what was opened.
  expect(seen[0].last).toBeLessThan(seen.at(-1)!.last - 100);
  expect(await page.locator(".steps > li").evaluateAll((all) => all.map((li) => (li as HTMLElement).style.transform).join(""))).toBe("");
});

test("records reach a branch or a group only after they have come to it", () => {
  const segment = (journey: number, from: number, to: number, x: number, end: number) => ({ journey, from, to, x, end, hot: false });
  const y = [0, 100, 200, 300];
  // Two branches of a copied record, and a group made of another.
  const { begin, took, end } = schedule([segment(0, 1, 2, 8, 8), segment(0, 0, 1, 0, 8), segment(0, 1, 3, 8, 20), segment(1, 2, 3, 40, 40)], y);
  expect(begin[1]).toBe(0);
  expect(begin[0]).toBe(took[1]);
  expect(begin[2]).toBe(took[1]);
  expect(begin[3]).toBe(begin[0] + took[0]);
  expect(end).toBe(Math.max(...begin.map((t, i) => t + took[i])));
  expect(schedule([segment(0, 0, 1, 0, 0)], y, 100).end).toBe(100);
});

test("the choice and the search share a row where there is room", async ({ page, demo }) => {
  await page.setViewportSize({ width: 1440, height: 900 });
  await page.goto(`${demo}/?pipeline=layout_benchmark_order_lifecycle.yaml`);
  await bar(page).getByRole("button", { name: /no match at product_enriched/ }).click();
  const middle = (at: string) => page.locator(at).evaluate((e) => (e.getBoundingClientRect().top + e.getBoundingClientRect().bottom) / 2);
  await expect(page.locator(".picked-out")).toContainText("Showing 1 of 5 records");
  expect(Math.abs((await middle(".picked-out")) - (await middle(".find")))).toBeLessThan(4);
  await page.locator(".page").evaluate((e) => e.scrollTo(0, 600));
  await expect(page.getByRole("button", { name: "Show all", exact: true })).toBeInViewport({ ratio: 1 });
  await page.setViewportSize({ width: 1100, height: 900 });
  await page.locator(".page").evaluate((e) => e.scrollTo(0, 0));
  expect((await middle(".find")) - (await middle(".picked-out"))).toBeGreaterThan(20);
});

test("a short number says first what sets it apart, and all of it on request", async ({ page, demo }) => {
  await page.setViewportSize({ width: 1440, height: 900 });
  await page.goto(`${demo}/?pipeline=layout_benchmark_order_lifecycle.yaml`);
  const urgent = bar(page).locator(".where", { hasText: "through urgent" });
  await expect(urgent).toHaveText(/^from orders through urgent, /);
  await expect(urgent).toHaveAttribute("title", (await urgent.textContent())!);
});

test("views with a heading of their own keep what the test found for screen readers", async ({ page, demo }) => {
  await page.goto(`${demo}/?pipeline=order_fulfillment.yaml`);
  const found = page.getByRole("heading", { name: "5 records go through, 1 of them without a match" });
  await expect(found).toBeInViewport();
  for (const view of ["Rejected", "Changes", "YAML"]) {
    await page.getByRole("button", { name: view, exact: true }).click();
    await expect(found).toHaveCount(1);
    expect((await found.boundingBox())!.height).toBe(1);
  }
});

test("a test under way is seen at the steps, and Changes leads back to them", async ({ page, demo }) => {
  await page.goto(`${demo}/?pipeline=order_fulfillment.yaml`);
  await expect(page.locator(".headline")).toBeVisible();
  await expect(page.locator(".band .on-its-way")).toHaveCount(0);
  await page.getByRole("button", { name: "Changes", exact: true }).click();
  await page.getByRole("button", { name: "Go to the YAML" }).click();
  await expect(page.locator(".cm-content")).toBeVisible();
  await page.getByRole("button", { name: "Changes", exact: true }).click();
  await page.getByRole("button", { name: "Go to the steps" }).click();
  let answer = () => {};
  const held = new Promise<void>((done) => (answer = done));
  await page.route("**/demo/trial/start", async (r) => {
    await held;
    await r.continue();
  });
  await page.getByRole("button", { name: "Form", exact: true }).click();
  await page.getByRole("radio", { name: /Leave the record out/ }).check();
  await expect(page.locator(".band .on-its-way")).toHaveCount(1);
  answer();
  await expect(page.locator(".run")).toContainText("Nothing was written");
  await expect(page.locator(".band .on-its-way")).toHaveCount(0);
});
