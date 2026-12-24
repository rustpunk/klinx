import { test as base } from "@playwright/test";
import { spawn } from "node:child_process";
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
export { expect } from "@playwright/test";
