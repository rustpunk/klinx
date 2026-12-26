import { expect, test as base } from "@playwright/test";
import type { Page } from "@playwright/test";
import type Axe from "axe-core";
import { spawn } from "node:child_process";
import { readFileSync } from "node:fs";
import { createInterface } from "node:readline";

/** Start the built server on a free port and return its address. */
export async function serve(args: string[], env: NodeJS.ProcessEnv = {}) {
  const binary = process.env.KLINX_SERVER ?? "../target/debug/klinx-server";
  const child = spawn(binary, args, { env: { ...process.env, ...env }, stdio: ["ignore", "ignore", "pipe"] });
  const lines: string[] = [];
  const url = await new Promise<string>((done, fail) => {
    child.on("error", fail);
    child.on("exit", () => fail(new Error(lines.join("\n"))));
    createInterface({ input: child.stderr }).on("line", (line) => {
      lines.push(line);
      const found = /Open (http:\S+?)\/?$/.exec(line);
      if (found) done(found[1]);
    });
  });
  const stopped = new Promise<void>((done) => child.on("exit", () => done()));
  return { url, lines, stop: () => void child.kill(), stopped };
}

export const test = base.extend<object, { demo: string }>({
  demo: [
    async ({}, use) => {
      const server = await serve(["--demo", "dist"]);
      await use(server.url);
      server.stop();
    },
    { scope: "worker" },
  ],
});
export { expect };

const axe = readFileSync("node_modules/axe-core/axe.min.js", "utf8");

/** Nothing on the page breaks WCAG 2.2 AA, or makes it scroll sideways. */
export async function accessible(page: Page, where?: string) {
  // Colours are judged once they have arrived. Some movements have no end.
  await page.evaluate(() => Promise.allSettled(document.getAnimations().flatMap((a) => (a.effect?.getComputedTiming().endTime === Infinity ? [] : a.finished))));
  await page.evaluate(axe);
  const found = await page.evaluate(async () => {
    const { axe } = window as unknown as { axe: typeof Axe };
    const run = await axe.run({ runOnly: ["wcag2a", "wcag2aa", "wcag21a", "wcag21aa", "wcag22aa"] });
    return run.violations.flatMap((v) => v.nodes.map((n) => `${v.id} ${n.html.slice(0, 120)}`));
  });
  expect(found, where).toEqual([]);
  expect(await page.evaluate(() => document.documentElement.scrollWidth - innerWidth), where).toBeLessThanOrEqual(0);
}
