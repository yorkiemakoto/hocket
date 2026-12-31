import assert from "node:assert/strict";
import { test } from "node:test";
import { mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { Hocket } from "../src/client.js";
import { mount } from "./host.js";

test("operator configuration accepts only loopback port numbers", () => {
  for (const port of ["", "0", "65536", "-1", "1234/path", "8787@example.org"]) {
    assert.throws(() => new Hocket(port), /port/);
  }
  assert.equal(new Hocket().url, "http://127.0.0.1:8787/v1");
});

test("only a user can start a group, with distinct valid names", async () => {
  const host = await mount(process.cwd());
  assert.match((await host.command("")).text, /start quick careful/);
  for (const input of ["start", "start x x", "start ../a", "start all", "start a b c d e f g h i"]) {
    assert.equal((await host.command(input)).kind, "error");
  }
  await assert.rejects(host.list(), /Ask the user/);
  await assert.rejects(host.run({ command: "ls", trial: "one", repo: "/" }), /Unrecognized key/);
  await assert.rejects(host.diff("one"), /Ask the user/);
  host.mode = "read-only";
  assert.match((await host.command("start a")).text, /read-only/);
  host.session = null;
  assert.match((await host.command("list")).text, /requires a DSH session/);
  assert.equal(host.questions.length, 0);
});

test("a cancelled admitted task is cancelled at hocketd with a fresh signal", async () => {
  const controller = new AbortController();
  const client = new Hocket();
  const id = crypto.randomUUID();
  const calls = [];
  client.request = async (path, options) => {
    calls.push(path);
    if (calls.length === 1) {
      assert.equal(options.body.save, false);
      controller.abort();
      return { id };
    }
    options.signal.throwIfAborted();
  };
  await assert.rejects(client.run({ id: "test", revision: "r" }, { command: "ls" }, controller.signal),
    { name: "AbortError" });
  assert.deepEqual(calls, ["/workspaces/test/tasks", "/tasks/" + id, "/tasks/" + id + "/cancel"]);
});

test("the operator can use a private token file for the loopback daemon", async t => {
  const dir = mkdtempSync(join(tmpdir(), "hocket-token-"));
  t.after(() => rmSync(dir, { recursive: true, force: true }));
  const file = join(dir, "token");
  assert.throws(() => new Hocket("8787", dir), /bearer token/);
  assert.throws(() => new Hocket("8787", "relative"), /absolute/);
  writeFileSync(file, "first\nsecond\n");
  assert.throws(() => new Hocket("8787", file), /one bearer/);
  writeFileSync(file, "test-only\r\n");
  const client = new Hocket("8787", file);
  t.mock.method(globalThis, "fetch", async (url, options) => {
    assert.equal(url, "http://127.0.0.1:8787/v1/tasks");
    assert.equal(options.headers.Authorization, "Bearer test-only");
    assert.equal(options.redirect, "error");
    return Response.json({});
  });
  await client.request("/tasks");
  assert.ok(!JSON.stringify(client).includes("test-only"));
});
