// One whole visit to a repository on a hosting service: sign in, link the
// account, open a file, test it, commit and push. The provider is a stand-in
// on this machine. The server, Git and the browser are the real ones.
import { execFileSync, spawn } from "node:child_process";
import { createHash, generateKeyPairSync, randomUUID, sign } from "node:crypto";
import { once } from "node:events";
import { mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { createServer } from "node:http";
import type { IncomingMessage, ServerResponse } from "node:http";
import type { AddressInfo } from "node:net";
import { tmpdir } from "node:os";
import { join } from "node:path";
import type { Page } from "@playwright/test";
import { accessible, expect, serve, test } from "./server";

const repository = "team/pipelines";
const environment = { PATH: process.env.PATH, GIT_CONFIG_NOSYSTEM: "1", GIT_CONFIG_GLOBAL: "/dev/null" };
const pipeline = `pipeline:
  name: readings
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
    name: high
    input: readings
    config:
      cxl: |
        filter level > 10
  - type: sink
    name: kept
    input: high
    config:
      name: kept
      type: csv
      path: ./kept.csv
`;

async function body(request: IncomingMessage) {
  const parts: Buffer[] = [];
  for await (const part of request) parts.push(part);
  return Buffer.concat(parts);
}

/** Answers for the sign-in service, the hosting service and its Git server. */
async function provider(root: string) {
  const { publicKey, privateKey } = generateKeyPairSync("rsa", { modulusLength: 2048 });
  const encode = (value: object) => Buffer.from(JSON.stringify(value)).toString("base64url");
  const asked = new Map<string, URLSearchParams>();
  const token = `gho_${randomUUID().replaceAll("-", "")}`;
  let origin = "";
  let granted = true;
  let who = "someone";

  const approve = (query: URLSearchParams, response: ServerResponse) => {
    const code = randomUUID();
    asked.set(code, query);
    const to = new URL(query.get("redirect_uri")!);
    to.searchParams.set("code", code);
    to.searchParams.set("state", query.get("state")!);
    response.writeHead(302, { location: to.href }).end();
  };
  const redeem = async (request: IncomingMessage) => {
    const form = new URLSearchParams((await body(request)).toString());
    const query = asked.get(form.get("code")!)!;
    asked.delete(form.get("code")!);
    expect(createHash("sha256").update(form.get("code_verifier")!).digest("base64url")).toBe(query.get("code_challenge"));
    return query;
  };

  const git = async (url: URL, request: IncomingMessage, response: ServerResponse) => {
    expect(request.headers.authorization).toBe(`Basic ${Buffer.from(`x-access-token:${token}`).toString("base64")}`);
    const input = await body(request);
    const child = spawn("git", ["http-backend"], {
      env: {
        ...environment,
        GIT_PROJECT_ROOT: root,
        GIT_HTTP_EXPORT_ALL: "1",
        REQUEST_METHOD: request.method,
        PATH_INFO: url.pathname,
        QUERY_STRING: url.search.slice(1),
        CONTENT_TYPE: request.headers["content-type"] ?? "",
        CONTENT_LENGTH: String(input.length),
        HTTP_CONTENT_ENCODING: String(request.headers["content-encoding"] ?? ""),
        HTTP_GIT_PROTOCOL: String(request.headers["git-protocol"] ?? ""),
        REMOTE_USER: "someone",
        REMOTE_ADDR: "127.0.0.1",
      },
      stdio: ["pipe", "pipe", "ignore"],
    });
    child.stdin.end(input);
    const out: Buffer[] = [];
    for await (const part of child.stdout) out.push(part);
    const reply = Buffer.concat(out);
    const end = reply.indexOf("\r\n\r\n");
    const head = reply.subarray(0, end).toString();
    response.writeHead(Number(/^Status: (\d+)/m.exec(head)?.[1] ?? 200), { "content-type": /^Content-Type: (.+)$/im.exec(head)![1].trim() });
    response.end(reply.subarray(end + 4));
  };

  const respond = async (request: IncomingMessage, response: ServerResponse) => {
    const url = new URL(request.url!, origin);
    const json = (value: object) => response.writeHead(200, { "content-type": "application/json" }).end(JSON.stringify(value));
    const known = { id: 7, full_name: repository, default_branch: "main", private: true, permissions: { pull: true, push: true } };
    if (url.pathname.startsWith(`/${repository}.git/`)) return git(url, request, response);
    switch (url.pathname) {
      case "/.well-known/openid-configuration":
        return json({
          issuer: origin,
          authorization_endpoint: `${origin}/authorize`,
          token_endpoint: `${origin}/token`,
          jwks_uri: `${origin}/keys`,
          scopes_supported: ["openid"],
          response_types_supported: ["code"],
          subject_types_supported: ["public"],
          id_token_signing_alg_values_supported: ["RS256"],
          token_endpoint_auth_methods_supported: ["none"],
          code_challenge_methods_supported: ["S256"],
        });
      case "/keys":
        return json({ keys: [{ ...publicKey.export({ format: "jwk" }), alg: "RS256", kid: "one", use: "sig" }] });
      case "/authorize":
      case "/login/oauth/authorize":
        return approve(url.searchParams, response);
      case "/token": {
        const nonce = (await redeem(request)).get("nonce");
        const now = Math.floor(Date.now() / 1000);
        const claims = `${encode({ alg: "RS256", kid: "one", typ: "JWT" })}.${encode({ iss: origin, sub: who, aud: "klinx", iat: now, exp: now + 300, nonce })}`;
        const id_token = `${claims}.${sign("RSA-SHA256", Buffer.from(claims), privateKey).toString("base64url")}`;
        return json({ token_type: "Bearer", access_token: randomUUID(), expires_in: 300, id_token });
      }
      case "/login/oauth/access_token":
        await redeem(request);
        return json({ access_token: token, token_type: "bearer", scope: "repo", expires_in: 3600 });
      case "/user":
        return json({ id: 5, login: "someone" });
      case "/user/repos":
        return json([known]);
      case `/repos/${repository}`:
        return granted ? json(known) : response.writeHead(404).end();
      default:
        response.writeHead(404).end();
    }
  };
  const failures: unknown[] = [];
  const server = createServer((request, response) => {
    respond(request, response).catch((error) => {
      failures.push(error);
      response.writeHead(500).end();
    });
  });
  server.listen(0, "127.0.0.1");
  await once(server, "listening");
  origin = `http://127.0.0.1:${(server.address() as AddressInfo).port}`;
  return { origin, failures, revoke: () => void (granted = false), signInAs: (name: string) => void (who = name), stop: () => server.close() };
}

test("a pipeline in a linked repository is tested, committed and pushed", async ({ page }) => {
  test.setTimeout(30_000);
  page.setDefaultTimeout(5_000);
  const root = mkdtempSync(join(tmpdir(), "klinx-linked-"));
  const remote = join(root, "remote", `${repository}.git`);
  const git = (...args: string[]) => execFileSync("git", args, { cwd: remote, env: environment, encoding: "utf8" }).trim();
  for (const at of [remote, join(root, "local"), join(root, "data")]) mkdirSync(at, { recursive: true });
  mkdirSync(join(root, "checkouts"), { mode: 0o700 });
  git("init", "-q", "-b", "main");
  git("config", "http.receivepack", "true");
  writeFileSync(join(remote, "daily.yaml"), pipeline);
  // A channel of the repository, which only those with access to it may read.
  mkdirSync(join(remote, "channel/north"), { recursive: true });
  writeFileSync(join(remote, "clinker.toml"), '[catalog.pipelines]\ndaily = "daily.yaml"\n[catalog.channels]\nnorth = "channel/north"\n');
  writeFileSync(join(remote, "channel/north/channel.cfg.yaml"), "channel: { name: north, targets: [daily] }\n");
  writeFileSync(join(remote, "channel/north/daily.channel.yaml"), "channel: { target: daily }\noverrides: [{ op: bypass, target: private-step }]\n");
  git("add", "daily.yaml", "clinker.toml", "channel");
  git("-c", "user.name=Someone", "-c", "user.email=someone@example.invalid", "commit", "-qm", "Add readings");
  writeFileSync(join(root, "local", "daily.yaml"), pipeline);
  // The operator assigned this file to the local pipeline.
  writeFileSync(join(root, "data", "private.csv"), "sensor,level\nsecret,99\n");
  const host = await provider(join(root, "remote"));
  writeFileSync(
    join(root, "config.json"),
    JSON.stringify({
      issuer: host.origin,
      client_id: "klinx",
      port: 0,
      path: "daily.yaml",
      accounts: [
        {
          subject: "someone",
          root: join(root, "local"),
          data_locations: [{ id: "assigned", root: join(root, "data"), roles: ["editor"], paths: ["private.csv"], debug_input: { node: "readings", path: "private.csv", fields: ["sensor", "level"] } }],
        },
      ],
      github: { client_id: "fixture-client", test_origin: host.origin, checkout_root: join(root, "checkouts") },
    }),
    { mode: 0o600 },
  );
  const server = await serve(["--oidc", "dist", join(root, "config.json")]);
  const press = (name: string) => page.getByRole("button", { name, exact: true }).click();
  const run = page.locator(".run");
  try {
    await page.goto(server.url);
    await press("Continue with your account");
    await expect(run).toContainText("1 from readings");

    await press("Open from a repository");
    await press("Connect GitHub");
    const approval = page.context().waitForEvent("page");
    await page.getByRole("link", { name: "Approve on GitHub" }).click();
    const tab = await approval;
    await expect(tab).toHaveURL(`${server.url}/github/complete`);
    await tab.close();
    await page.getByRole("combobox", { name: /^Repository/ }).selectOption({ label: repository });
    await page.getByLabel("Pipeline file").fill("daily.yaml");
    await page.getByRole("dialog").getByRole("button", { name: "Open", exact: true }).click();

    // The same source has data on the server. A linked pipeline cannot use it.
    await expect(run).toContainText("Choose a file to test readings with.");
    const { document, debug_inputs, data_locations } = await page.evaluate(async () => (await fetch("/api/v1/open", { method: "POST", headers: { "x-klinx": "1" } })).json());
    expect(debug_inputs).toBeUndefined();
    expect(data_locations).toBeUndefined();
    const refused = await page.evaluate(
      async (body) => (await fetch("/api/v1/trial/start", { method: "POST", headers: { "x-klinx": "1", "content-type": "application/json" }, body: JSON.stringify(body) })).status,
      { document: document.id, text: pipeline, inputs: { readings: { assigned: "assigned" } } },
    );
    expect(refused).toBe(403);
    const listing = await page.evaluate(
      async (body) => (await fetch("/api/v1/data/list", { method: "POST", headers: { "x-klinx": "1", "content-type": "application/json" }, body: JSON.stringify(body) })).status,
      { document: document.id, location: "assigned" },
    );
    expect(listing).toBe(403);

    await press("Choose a file");
    await page.locator(".form input[type=file]").first().setInputFiles({ name: "mine.csv", mimeType: "text/csv", buffer: Buffer.from("sensor,level\na,5\nb,20\nc,30\n") });
    await expect(run).toContainText("3 from readings");
    await expect(page.locator("body")).not.toContainText("secret");

    await press("YAML");
    await page.locator(".cm-line", { hasText: "filter level" }).click();
    await page.keyboard.press("End");
    await page.keyboard.type("0");
    await expect(run).toContainText("Your unsaved draft.");
    await press("Review 1 line and save");
    await press("Save to the file");
    await expect(page.locator("header")).toContainText("Saved");
    const panel = page.getByRole("region", { name: "Git" });
    await panel.getByLabel("New branch name").fill("fix/level");
    await press("Create branch");
    await panel.getByLabel("Commit message").fill("Raise the level");
    await press("Commit");
    await press("Push 1 commit");
    await expect(panel).toContainText(`Pushed 1 commit to ${repository}.`);
    expect(git("show", "fix/level:daily.yaml")).toBe(pipeline.replace("level > 10", "level > 100").trim());
    expect(git("log", "-1", "--format=%s", "fix/level")).toBe("Raise the level");
    expect(git("show", "main:daily.yaml")).toBe(pipeline.trim());

    // Once the hosting service withdraws access, nothing reads the channel.
    const ask = (path: string, body: object) =>
      page.evaluate(
        async ([path, body]) => {
          const reply = await fetch(`/api/v1/${path}`, { method: "POST", headers: { "x-klinx": "1", "content-type": "application/json" }, body: JSON.stringify(body) });
          return { status: reply.status, text: await reply.text() };
        },
        [path, body] as const,
      );
    const { git_ref, target } = JSON.parse((await ask("open", {})).text);
    const { inputs_revision } = JSON.parse((await ask("channel", { document: document.id, git_ref, id: "north" })).text);
    const requests: [string, object][] = [
      ["compile", { identity: { document: document.id, draft_revision: "1", inputs_revision, target, channel: "north" }, text: pipeline }],
      ["channel-check", { document: document.id, text: pipeline, query: { words: "" } }],
      ["trial/start", { document: document.id, text: pipeline, inputs: {}, channel: "north" }],
    ];
    for (const [path, body] of requests) expect((await ask(path, body)).text, path).toContain("private-step");
    host.revoke();
    for (const [path, body] of requests) {
      const { status, text } = await ask(path, body);
      expect(text, path).not.toContain("private-step");
      expect(status, path).toBe(403);
    }
    expect(host.failures).toEqual([]);
  } finally {
    server.stop();
    host.stop();
    rmSync(root, { recursive: true, force: true });
  }
});

test("a new pipeline is saved in a file set aside for one", async ({ page }) => {
  page.setDefaultTimeout(5_000);
  const root = mkdtempSync(join(tmpdir(), "klinx-new-"));
  const local = join(root, "local");
  mkdirSync(local);
  mkdirSync(join(root, "remote"));
  writeFileSync(join(local, "daily.yaml"), pipeline);
  const host = await provider(join(root, "remote"));
  const account = { subject: "someone", root: local, create_pipelines: ["first.yaml", "second.yaml"] };
  writeFileSync(join(root, "config.json"), JSON.stringify({ issuer: host.origin, client_id: "klinx", port: 0, path: "daily.yaml", accounts: [account] }), { mode: 0o600 });
  const server = await serve(["--oidc", "dist", join(root, "config.json")]);
  const press = (name: string) => page.getByRole("button", { name, exact: true }).click();
  const start = async () => {
    await press("New pipeline");
    await page.getByRole("dialog").locator("input[type=file]").setInputFiles({ name: "levels.csv", mimeType: "text/csv", buffer: Buffer.from("sensor,level\na,5\nb,20\n") });
    await expect(page.locator(".run")).toContainText("Your new pipeline. Tested on every record: 2 from levels.");
    await press("Save this pipeline");
  };
  try {
    await page.goto(server.url);
    await press("Continue with your account");
    await start();
    // Someone else can take the place first. Nothing is overwritten or lost.
    writeFileSync(join(local, "first.yaml"), pipeline);
    await press("Save as first.yaml");
    await expect(page.locator(".notice")).toContainText("first.yaml exists already, so it was left as it is. The new pipeline is still here.");
    expect(readFileSync(join(local, "first.yaml"), "utf8")).toBe(pipeline);
    await expect(page.getByRole("button", { name: "Save as second.yaml", exact: true })).toBeEnabled();
    await page.getByRole("button", { name: "YAML", exact: true }).click();
    await page.locator(".cm-content").press("Control+Home");
    await page.keyboard.type("# kept\n");
    await press("Save this pipeline");
    // What is typed while it is saved would be lost, so nothing can be.
    let go = () => {};
    const held = new Promise<void>((done) => (go = done));
    await page.route("**/api/v1/save-as", async (r) => {
      await held;
      await r.continue();
    });
    // The reply to the next request is lost, but the file is there.
    let lost = false;
    await page.route("**/api/v1/select", async (r) => {
      if (lost) return r.continue();
      lost = true;
      await r.abort();
    });
    await press("Save as second.yaml");
    await expect(page.locator("[inert]")).toHaveCount(1);
    await page.keyboard.type("lost");
    await page.keyboard.press("Control+z");
    await expect(page.locator("header button", { hasText: "Undo" })).toHaveCount(1);
    await expect(page.locator("header button", { hasText: "Redo" })).toHaveCount(0);
    go();
    await expect(page.locator(".notice")).toContainText("second.yaml is saved, but it could not be opened.");
    expect(readFileSync(join(local, "second.yaml"), "utf8")).not.toContain("lost");
    await page.getByLabel("Pipeline", { exact: true }).selectOption("second.yaml");
    // It is now a file like any other, tested with the same data.
    await expect(page.locator("header")).toContainText("Saved");
    await expect(page.getByLabel("Pipeline", { exact: true })).toHaveValue("second.yaml");
    await expect(page.locator(".run")).toContainText("The saved version. Tested on every record: 2 from levels.");
    expect(readFileSync(join(local, "second.yaml"), "utf8")).toContain("path: ./levels.csv");
    expect(readFileSync(join(local, "daily.yaml"), "utf8")).toBe(pipeline);
    // No free place is left, so the next one can only be downloaded.
    await start();
    await expect(page.getByRole("region", { name: "Details" })).toContainText("This server has no file set aside for a new pipeline.");
    expect(host.failures).toEqual([]);
  } finally {
    server.stop();
    host.stop();
    rmSync(root, { recursive: true, force: true });
  }
});

test("a new name in a shared list says what it does where no step uses the name", async ({ page }) => {
  page.setDefaultTimeout(5_000);
  const root = mkdtempSync(join(tmpdir(), "klinx-named-"));
  const local = join(root, "local");
  mkdirSync(local);
  mkdirSync(join(root, "remote"));
  const source = (name: string, schema: string) => `  - type: source\n    name: ${name}\n    config: { name: ${name}, type: csv, path: ./${name}.csv, schema: ${schema} }\n`;
  const sink = (input: string) => `  - type: sink\n    name: out\n    input: ${input}\n    config: { name: out, type: csv, path: ./out.csv }\n`;
  const shared = source("a", "s.schema.yaml");
  const own = source("b", "[{ name: id, type: int }, { name: qty, type: int }]");
  const list = "- { name: id, type: int }\n- { name: qty, type: int }\n";
  writeFileSync(join(local, "s.schema.yaml"), list);
  writeFileSync(join(local, "plain.yaml"), `pipeline:\n  name: plain\nnodes:\n${shared}${sink("a")}`);
  // Neither of these is a mistake to the engine, which finds nothing there.
  const work = (name: string, work: string) => writeFileSync(join(local, `${name}.yaml`), `pipeline:\n  name: ${name}\nnodes:\n${shared}  - type: transform\n    name: work\n    input: a\n    config: { cxl: "${work}" }\n${sink("work")}`);
  work("behind", "filter r.qty > 5");
  work("once", "distinct by qty");
  // Splits by a field that is not there until the new name makes one.
  writeFileSync(join(local, "parts.yaml"), `pipeline:\n  name: parts\nnodes:\n${shared}${sink("a").replace("path: ./out.csv", "path: ./out.csv, split: { max_records: 2, group_key: amount }")}`);
  writeFileSync(join(local, "merged.yaml"), `pipeline:\n  name: merged\nnodes:\n${shared}${own}  - type: merge\n    name: both\n    inputs: [a, b]\n${sink("both")}`);
  const host = await provider(join(root, "remote"));
  const account = { subject: "someone", root: local, pipelines: ["merged.yaml", "behind.yaml", "once.yaml", "parts.yaml", "s.schema.yaml"] };
  writeFileSync(join(root, "config.json"), JSON.stringify({ issuer: host.origin, client_id: "klinx", port: 0, path: "plain.yaml", accounts: [account] }), { mode: 0o600 });
  const server = await serve(["--oidc", "dist", join(root, "config.json")]);
  const press = (name: string) => page.getByRole("button", { name, exact: true }).click();
  const run = page.locator(".run");
  try {
    await page.goto(server.url);
    await press("Continue with your account");
    await page.getByLabel("Pipeline", { exact: true }).selectOption("s.schema.yaml");
    await expect(run).toContainText("5 pipelines use this list.");
    const name = page.getByLabel("Name of qty", { exact: true });
    await name.fill("amount");
    await name.press("Enter");
    await expect(run).toContainText("5 pipelines use this list. 1 would stop working, and 4 may stop or give other results.");
    const effect = (path: string) => page.locator(".effects li").filter({ hasText: path });
    const differ = "Would stop working: The merge both needs the same fields in the same order from each input, and a and b now differ.";
    await expect(effect("merged.yaml")).toContainText(differ);
    await expect(effect("plain.yaml")).toContainText("May stop or give other results, because the list says something else about its columns.");
    await expect(effect("behind.yaml")).toContainText("May stop or give other results: work may use qty, which has another name now.");
    await expect(effect("once.yaml")).toContainText("May stop or give other results: work uses qty, which has another name now.");
    await expect(effect("once.yaml").getByRole("button", { name: "Open work" })).toBeVisible();
    // No step names the field, so there is nothing to rename along.
    await press("Rename it in the 5 pipelines too");
    await expect(effect("merged.yaml")).toContainText(`${differ} With the new name it would not do the same, so change this one yourself.`);
    await expect(effect("plain.yaml")).toContainText("Still works");
    await expect(effect("parts.yaml")).toContainText("May stop or give other results, because the list says something else about its columns. Klinx cannot tell every place where out uses the name, so change this one yourself.");
    await expect(effect("once.yaml")).toContainText("Changes with the list, and works the same.");
    await expect(effect("behind.yaml")).toContainText("May stop or give other results: work may use qty, which has another name now. Klinx cannot tell every place where work uses the name, so change this one yourself.");
    await expect(run).toContainText("5 pipelines use this list. 1 would stop working, and 2 may stop or give other results.");
    await page.getByLabel("Type of id").selectOption("string");
    await expect(effect("plain.yaml")).toContainText("May stop or give other results, because the list says something else about its columns.");
    expect(host.failures).toEqual([]);
  } finally {
    server.stop();
    host.stop();
    rmSync(root, { recursive: true, force: true });
  }
});

test("pipelines share a list of fields, and a change to it is checked on each of them", async ({ page }) => {
  test.setTimeout(45_000);
  page.setDefaultTimeout(5_000);
  const root = mkdtempSync(join(tmpdir(), "klinx-shared-"));
  const local = join(root, "local");
  mkdirSync(local);
  mkdirSync(join(root, "remote"));
  writeFileSync(join(local, "daily.yaml"), pipeline);
  const weekly = pipeline.replace(/schema:\n.*\n.*\n/, "schema: ./readings.schema.yaml\n").replace("name: readings\nnodes", "name: weekly\nnodes");
  writeFileSync(join(local, "weekly.yaml"), weekly);
  const host = await provider(join(root, "remote"));
  const account = { subject: "someone", root: local, pipelines: ["weekly.yaml"], create_pipelines: ["readings.schema.yaml", "other.schema.yaml"] };
  writeFileSync(join(root, "config.json"), JSON.stringify({ issuer: host.origin, client_id: "klinx", port: 0, path: "daily.yaml", accounts: [account] }), { mode: 0o600 });
  const server = await serve(["--oidc", "dist", join(root, "config.json")]);
  const press = (name: string) => page.getByRole("button", { name, exact: true }).click();
  const run = page.locator(".run");
  const file = page.getByLabel("Pipeline", { exact: true });
  const levels = { name: "levels.csv", mimeType: "text/csv", buffer: Buffer.from("sensor,level\na,5\nb,20\n") };
  const give = () => page.locator(".form input[type=file]").first().setInputFiles(levels);
  try {
    await page.goto(server.url);
    await press("Continue with your account");
    // The other pipeline names a file that is not there yet.
    await file.selectOption("weekly.yaml");
    await expect(run).toContainText("readings takes its fields from ./readings.schema.yaml, which could not be opened.");
    await press("Form");
    await expect(page.locator(".form")).toContainText("That file could not be opened.");

    // Move the fields of the first one there.
    await file.selectOption("daily.yaml");
    await press("Choose a file");
    await give();
    await expect(run).toContainText("2 from readings");
    await page.getByText("Share the fields with other pipelines").click();
    await page.getByLabel("File for these fields").selectOption("readings.schema.yaml");
    await press("Move these fields to that file");
    await expect(page.locator(".form")).toContainText("Listed in readings.schema.yaml, which other pipelines can use too.");
    expect(readFileSync(join(local, "readings.schema.yaml"), "utf8")).toBe("- { name: sensor, type: string }\n- { name: level, type: int }\n");
    await expect(run).toContainText("Your unsaved draft. Tested on every record: 2 from readings.");
    await press("Review 3 lines and save");
    await expect(page.getByRole("region", { name: "Details" })).toContainText("Every step passes on the same records with this test data.");
    await press("Save to the file");
    await expect(page.locator("header")).toContainText("Saved");
    expect(readFileSync(join(local, "daily.yaml"), "utf8")).toBe(pipeline.replace(/schema:\n.*\n.*\n/, "schema: readings.schema.yaml\n"));

    // A change to the list says what it does to both.
    await press("Steps");
    await press("Open readings.schema.yaml");
    await expect(run).toContainText("2 pipelines use this list.");
    await accessible(page);
    const name = page.getByLabel("Name of level", { exact: true });
    await name.fill("height");
    await name.press("Enter");
    await expect(run).toContainText("2 pipelines use this list. 2 would stop working.");
    await accessible(page);
    const details = page.getByRole("complementary", { name: "Details" });
    await expect(details).toContainText("uses level, which has another name now.");

    // The pipelines can keep the old name for a column with a new one.
    await press("Only the column in the files was renamed");
    await expect(run).toContainText("2 pipelines use this list. 2 may stop or give other results. See the details before you save.");
    await expect(name).toHaveValue("level");
    await press("Undo");

    // Or get the new name too, and are saved along.
    await press("Rename it in the 2 pipelines too");
    await expect(run).toContainText("2 pipelines change with your draft, and none stops working.");
    await expect(details).toContainText("The data files need a column called height.");
    await press("The files still call it level");
    await expect(details).toContainText("The data files keep calling it level.");
    await page.getByText("Show what changes in daily.yaml").click();
    await expect(details.locator(".came").first()).toContainText("height");
    await accessible(page);
    // Someone else changes one of them meanwhile.
    await expect(page.getByRole("button", { name: "Save the list and 2 pipelines" })).toBeEnabled();
    const before = ["readings.schema.yaml", "daily.yaml", "weekly.yaml"].map((f) => readFileSync(join(local, f), "utf8"));
    writeFileSync(join(local, "weekly.yaml"), `${before[2]}# checked\n`);
    await press("Save the list and 2 pipelines");
    await expect(details).toContainText("One of the pipelines changed after it was checked here. Nothing was saved.");
    expect(readFileSync(join(local, "daily.yaml"), "utf8")).toBe(before[1]);
    expect(readFileSync(join(local, "readings.schema.yaml"), "utf8")).toBe(before[0]);
    writeFileSync(join(local, "weekly.yaml"), before[2]);
    await press("Undo");
    await press("Redo");
    await expect(page.getByRole("button", { name: "Save the list and 2 pipelines" })).toBeEnabled();
    await press("Save the list and 2 pipelines");
    await expect(page.locator("header")).toContainText("Saved");
    await expect(run).toContainText("2 pipelines use this list.");
    await expect(run).not.toContainText("stop working");
    expect(readFileSync(join(local, "readings.schema.yaml"), "utf8")).toBe("- { name: sensor, type: string }\n- { name: height, type: int, source_name: level }\n");
    for (const [i, f] of ["daily.yaml", "weekly.yaml"].entries())
      expect(readFileSync(join(local, f), "utf8")).toBe(before[i + 1].replace(/\blevel\b/g, "height"));

    // A step that needs a decision is one press away.
    await press("Remove height");
    await expect(details).toContainText("uses height, which is no longer in the list.");
    page.once("dialog", (d) => void d.accept());
    await details.getByRole("button", { name: "Open high", exact: true }).first().click();
    await expect(page.locator(".steps > li[data-on] .stage-name")).toContainText("high");
    for (const [i, f] of ["readings.schema.yaml", "daily.yaml", "weekly.yaml"].entries()) writeFileSync(join(local, f), before[i]);
    await file.selectOption("readings.schema.yaml");
    await page.getByLabel("Type of level").selectOption("float");
    await expect(run).toContainText("2 pipelines use this list. 2 may stop or give other results. See the details before you save.");
    // Neither filter says what to do with an empty level.
    await page.getByLabel("level can be empty").check();
    await expect(run).toContainText("2 would stop working.");
    await press("Review and save");
    await expect(page.getByRole("button", { name: /, though 2 pipelines stop working$/ })).not.toHaveClass(/primary/);
    await press("Undo");
    await expect(run).toContainText("2 pipelines use this list. 2 may stop or give other results. See the details before you save.");
    await press("Review and save");
    await press("Save to the file");
    await expect(page.locator("header")).toContainText("Saved");
    expect(readFileSync(join(local, "readings.schema.yaml"), "utf8")).toBe("- { name: sensor, type: string }\n- { name: level, type: float }\n");

    // The other pipeline works now, with the new type.
    await press("weekly.yaml");
    await press("Choose a file");
    await page.locator(".form input[type=file]").first().setInputFiles({ ...levels, buffer: Buffer.from("sensor,level\na,1.5\nb,20.5\n") });
    await expect(run).toContainText("2 from readings");
    await press("List the fields here instead");
    await expect(page.getByLabel("Type of level")).toHaveValue("float");
    await expect(run).toContainText("Your unsaved draft.");
    await press("Undo");

    // A list can also start from a file.
    await press("New pipeline");
    await page.getByLabel("Take the fields from a file").setInputFiles(levels);
    await expect(file).toHaveValue("other.schema.yaml");
    await expect(run).toContainText("No pipeline uses this list yet.");
    expect(host.failures).toEqual([]);
  } finally {
    server.stop();
    host.stop();
    rmSync(root, { recursive: true, force: true });
  }
});

test("saved views follow a person to another browser, and nobody else has them", async ({ browser }) => {
  test.setTimeout(30_000);
  const root = mkdtempSync(join(tmpdir(), "klinx-views-"));
  mkdirSync(join(root, "views"), { mode: 0o700 });
  mkdirSync(join(root, "remote"));
  const host = await provider(join(root, "remote"));
  const accounts = ["ada", "ben"].map((subject) => {
    for (const at of ["", "-data"]) mkdirSync(join(root, subject + at));
    writeFileSync(join(root, subject, "daily.yaml"), pipeline);
    writeFileSync(join(root, `${subject}-data`, "own.csv"), "sensor,level\na,20\nb,30\n");
    return {
      subject,
      root: join(root, subject),
      data_locations: [{ id: "assigned", root: join(root, `${subject}-data`), roles: ["editor"], paths: ["own.csv"], debug_input: { node: "readings", path: "own.csv", fields: ["sensor", "level"] } }],
    };
  });
  writeFileSync(join(root, "config.json"), JSON.stringify({ issuer: host.origin, client_id: "klinx", port: 0, path: "daily.yaml", accounts, views_folder: join(root, "views") }), { mode: 0o600 });
  const server = await serve(["--oidc", "dist", join(root, "config.json")]);
  /** Someone at a browser of their own. */
  const enter = async (name: string, viewport = { width: 1280, height: 900 }) => {
    const page = await (await browser.newContext({ viewport })).newPage();
    page.setDefaultTimeout(5_000);
    host.signInAs(name);
    await page.goto(server.url);
    await page.getByRole("button", { name: "Continue with your account" }).click();
    await expect(page.getByRole("grid")).toBeVisible();
    return page;
  };
  const views = (page: Page) => page.getByRole("button", { name: /^View(s$|: )/ }).click();
  const save = async (page: Page, name: string) => {
    await views(page);
    await page.getByLabel("Save the table as it is now").fill(name);
    await page.getByRole("button", { name: "Save view", exact: true }).click();
  };
  const listed = (page: Page, name: string) => page.locator(".views-pop li", { hasText: name });
  try {
    const computer = await enter("ada");
    const phone = await enter("ada", { width: 390, height: 844 });
    await computer.getByRole("button", { name: "Compact rows" }).click();
    await save(computer, "Tight");
    await expect(computer.getByRole("button", { name: "View: Tight" })).toBeFocused();

    // The page was already open there.
    await views(phone);
    await expect(phone.locator(".views-pop")).toContainText("Kept with your account");
    await accessible(phone, "views of an account");
    await listed(phone, "Tight").getByRole("button").first().click();
    await expect(phone.getByRole("button", { name: "Compact rows" })).toHaveAttribute("aria-pressed", "true");
    await phone.reload();
    await expect(phone.getByRole("button", { name: "View: Tight" })).toBeVisible();
    await expect(phone.getByRole("button", { name: "Compact rows" })).toHaveAttribute("aria-pressed", "true");

    const other = await enter("ben");
    await views(other);
    await expect(other.locator(".views-pop li")).toHaveCount(1);
    await other.keyboard.press("Escape");
    await save(other, "Mine");
    await views(computer);
    await expect(listed(computer, "Tight")).toBeVisible();
    await expect(listed(computer, "Mine")).toHaveCount(0);

    // What the server does not keep is said, and what was typed stays.
    await computer.route("**/api/v1/views/save", (route) => route.fulfill({ status: 503, json: {} }));
    await computer.getByLabel("Save the table as it is now").fill("Another");
    await computer.getByRole("button", { name: "Save view", exact: true }).click();
    await expect(computer.locator(".views-pop").getByRole("alert")).toContainText("could not reach your saved views");
    await expect(computer.getByLabel("Save the table as it is now")).toHaveValue("Another");
    await expect(listed(computer, "Another")).toHaveCount(0);
    await computer.unroute("**/api/v1/views/save");

    await computer.getByRole("button", { name: "Remove Tight" }).click();
    await computer.getByRole("button", { name: "Undo" }).click();
    await expect(listed(computer, "Tight")).toBeVisible();
    await computer.getByRole("button", { name: "Remove Tight" }).click();
    await expect(listed(computer, "Tight")).toHaveCount(0);
    await phone.reload();
    await expect(phone.getByRole("button", { name: "Views", exact: true })).toBeVisible();
    expect(host.failures).toEqual([]);
  } finally {
    for (const context of browser.contexts()) await context.close();
    server.stop();
    host.stop();
    rmSync(root, { recursive: true, force: true });
  }
});
