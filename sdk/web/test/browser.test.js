import assert from "node:assert/strict";
import { execFileSync, spawn } from "node:child_process";
import { once } from "node:events";
import { copyFileSync, mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { createInterface } from "node:readline";
import { test } from "node:test";
import { chromium } from "playwright-core";

test("installed package and same-origin browser example", { timeout: 60000 }, async t => {
  const cwd = mkdtempSync(join(tmpdir(), "hocket-web-client-"));
  t.after(() => rmSync(cwd, { recursive: true, force: true }));
  const archive = execFileSync("npm", ["pack", "--silent", "--pack-destination", cwd],
    { encoding: "utf8" }).trim();
  writeFileSync(join(cwd, "package.json"), '{"private":true,"type":"module"}');
  execFileSync("npm", [
    "install", "--offline", "--ignore-scripts", "--no-audit", "--no-fund", "./" + archive,
  ], { cwd });
  execFileSync(process.execPath, ["--input-type=module", "-e",
    'import { HocketClient } from "@hocket/web"; new HocketClient()'], { cwd });
  copyFileSync("test/consumer.mts", join(cwd, "consumer.mts"));
  execFileSync("tsc", [
    "--strict", "--noEmit", "--target", "es2022", "--module", "nodenext", "consumer.mts",
  ], { cwd, stdio: "inherit" });

  const binary = resolve(process.env.HOCKETD_BIN ?? "../../target/debug/hocketd");
  const server = spawn(process.execPath, ["node_modules/@hocket/web/example/serve.mjs"], {
    cwd, env: { ...process.env, HOCKETD_BIN: binary }, stdio: ["ignore", "pipe", "inherit"],
  });
  t.after(async () => {
    if (server.exitCode !== null || server.signalCode !== null) return;
    const closed = once(server, "close");
    server.kill();
    await closed;
  });
  const output = createInterface({ input: server.stdout });
  const [line] = await once(output, "line", { signal: AbortSignal.timeout(15000) });
  const origin = line.match(/http:\/\/127\.0\.0\.1:\d+/)[0];
  const foreign = await fetch(origin + "/v1/tasks", {
    method: "POST", headers: { Origin: "https://example.test" },
  });
  assert.equal(foreign.status, 403);
  assert.equal(foreign.headers.get("Access-Control-Allow-Origin"), null);

  const browser = await chromium.launch(process.env.CHROME_BIN
    ? { executablePath: process.env.CHROME_BIN }
    : { channel: "chrome" });
  t.after(() => browser.close());
  t.diagnostic("Chrome " + browser.version());
  const page = await browser.newPage();
  const requests = [];
  page.on("request", req => requests.push(new URL(req.url())));
  await page.goto(origin);
  const submission = page.waitForRequest(origin + "/v1/tasks");
  await page.getByRole("button", { name: "Run task" }).click();
  await page.waitForFunction(() => document.querySelector("#log").textContent.includes("\nHello from Hocket 🌍"));
  const history = await page.locator("#events").innerText();
  assert.match(history, /completed/);

  // The local proxy must preserve both the key and the daemon's 409 document.
  const first = await submission;
  const replay = await page.evaluate(async ({ spec, idempotencyKey }) => {
    const { HocketClient, HocketError } = await import("/index.js");
    const client = new HocketClient();
    const { id } = await client.submitTask(spec, { idempotencyKey });
    try {
      await client.submitTask({ ...spec, commands: [] }, { idempotencyKey });
    } catch (error) {
      if (!(error instanceof HocketError)) throw error;
      return { id, status: error.status, code: error.problem?.code };
    }
  }, { spec: first.postDataJSON(), idempotencyKey: first.headers()["idempotency-key"] });
  assert.deepEqual(replay, { id: history.split("\n")[0], status: 409, code: "idempotency_conflict" });

  await page.getByRole("button", { name: "Run task" }).click();
  await page.waitForFunction(() => document.querySelector("#events").textContent.includes("suspended_llm"));
  await page.getByRole("button", { name: "Cancel" }).click();
  await page.waitForFunction(() => document.querySelector("#events").textContent.includes("cancelled"));
  assert.ok(requests.every(url => url.origin === origin));
  for (const path of ["/v1/tasks", "/events", "/logs/stdout", "/cancel"]) {
    assert.ok(requests.some(url => url.pathname.endsWith(path)), path);
  }
});
