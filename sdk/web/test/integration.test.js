import assert from "node:assert/strict";
import { spawn } from "node:child_process";
import { once } from "node:events";
import { existsSync, mkdtempSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join } from "node:path";
import { createInterface } from "node:readline";
import { test } from "node:test";
import { HocketClient, HocketError } from "@hocket/web";
import { startDaemon } from "../example/daemon.mjs";

function problem(status, code) {
  return error => error instanceof HocketError &&
    error.status === status && error.problem?.code === code;
}

test("v1 task lifecycle on an isolated hocketd", { timeout: 30000 }, async t => {
  const daemon = await startDaemon();
  t.after(daemon.close);
  const client = new HocketClient(daemon.url);
  const spec = {
    repo: daemon.repo, base_ref: "HEAD",
    commands: ["echo 'Hello 🌍'; echo 'diagnostic' >&2"],
    llm_provider: "mock", llm_wait_ms: 50, keep_worktree: false,
  };
  const options = { idempotencyKey: "web-test" };
  const { id } = await client.submitTask(spec, options);
  const snapshots = await Array.fromAsync(client.streamTaskEvents(id, { signal: t.signal }));
  const last = snapshots.at(-1);
  assert.equal(last.id, id);
  assert.equal(last.status.state, "completed");
  assert.deepEqual(last.spec, spec);
  assert.deepEqual(await client.getTask(id), last);
  assert.match(await client.getTaskLog(id, "stdout"), /\nHello 🌍\n/);
  assert.match(await client.getTaskLog(id, "stderr"), /\ndiagnostic\n/);
  assert.match(await client.getTaskLog(id, "llm"), /provider=mock/);

  assert.equal((await client.submitTask(spec, options)).id, id);
  await assert.rejects(client.submitTask({ ...spec, commands: [] }, options), error => {
    assert.ok(error instanceof HocketError);
    assert.equal(error.status, 409);
    assert.deepEqual(error.problem, {
      type: "https://hocket.dev/problems/idempotency_conflict",
      title: "Conflict", status: 409, code: "idempotency_conflict",
      detail: "Idempotency-Key was reused with a different request body",
      instance: "/v1/tasks",
    });
    return true;
  });

  const { id: slow } = await client.submitTask({ ...spec, commands: [], llm_wait_ms: 60000 });
  const first = await client.listTasks({ limit: 1 });
  assert.deepEqual(first.items, [last]);
  assert.equal(typeof first.next_cursor, "string");
  const next = await client.listTasks({ cursor: first.next_cursor, limit: 1 });
  assert.deepEqual(next.items.map(task => task.id), [slow]);
  assert.equal(next.next_cursor, null);

  // Abort a pending read while the mock provider holds a lease.
  const controller = new AbortController();
  const stream = client.streamTaskEvents(slow, {
    signal: AbortSignal.any([t.signal, controller.signal]),
  });
  while (true) {
    const { value } = await stream.next();
    if (value.status.leases.llm_streams.includes("mock")) break;
  }
  const pending = stream.next();
  controller.abort();
  await assert.rejects(pending, { name: "AbortError" });
  assert.equal((await client.getTask(slow)).status.state, "suspended_llm");

  const events = client.streamTaskEvents(slow, { signal: t.signal });
  assert.equal((await events.next()).value.status.state, "suspended_llm");
  const cancelled = await client.cancelTask(slow);
  assert.equal(cancelled.status.state, "cancelled");
  assert.deepEqual(cancelled.status.leases, { cpu: false, io: false, llm_streams: [] });
  assert.deepEqual((await Array.fromAsync(events)).at(-1), cancelled);
  assert.deepEqual(await client.listTasks({ state: "cancelled" }), {
    items: [cancelled], next_cursor: null,
  });
  await assert.rejects(client.getTaskLog(slow, "llm"), problem(404, "log_not_found"));
  await assert.rejects(client.streamTaskEvents("unknown").next(), problem(404, "unknown_task"));
  await assert.rejects(client.submitTask(spec, { idempotencyKey: "" }),
    problem(400, "invalid_idempotency_key"));

  const failed = await client.submitTask({ ...spec, commands: ["exit 42"], llm_wait_ms: 0 });
  const failure = (await Array.fromAsync(client.streamTaskEvents(failed.id, { signal: t.signal }))).at(-1);
  assert.equal(failure.status.state, "failed");
  assert.match(failure.status.error, /42/);
});

test("Ctrl-C through npm removes only this example's temporary directory", {
  timeout: 20000, skip: process.platform === "win32",
}, async t => {
  const root = mkdtempSync(join(tmpdir(), "hocket-example-"));
  const sibling = mkdtempSync(join(root, "hocket-web-"));
  // Give npm and its children a private process group, as in a terminal.
  const child = spawn("npm", ["run", "example"], {
    detached: true, stdio: ["ignore", "pipe", "inherit"], env: { ...process.env, TMPDIR: root },
  });
  const closed = once(child, "close");
  t.after(async () => {
    if (child.exitCode === null && child.signalCode === null) {
      process.kill(-child.pid, "SIGTERM");
      await closed;
    }
    rmSync(root, { recursive: true, force: true });
  });

  let origin;
  for await (const line of createInterface({ input: child.stdout })) {
    origin = line.match(/^Open (http:\/\/127\.0\.0\.1:\d+)/)?.[1];
    if (origin) break;
  }
  assert.ok(origin);
  const repo = await (await fetch(origin + "/repo")).json();
  assert.equal(dirname(dirname(repo)), root);
  assert.ok(existsSync(repo));
  process.kill(-child.pid, "SIGINT");
  await closed;
  assert.equal(existsSync(dirname(repo)), false);
  assert.ok(existsSync(sibling));
});
