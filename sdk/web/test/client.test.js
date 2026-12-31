import assert from "node:assert/strict";
import { test } from "node:test";
import { HocketClient, HocketError } from "@hocket/web";

const client = new HocketClient("https://example.test/hocket/");
const encoder = new TextEncoder();

function events(t, text, { bytewise = false, end = false } = {}) {
  let cancelled = false;
  const body = new ReadableStream({
    start(controller) {
      const bytes = encoder.encode(text);
      if (bytewise) {
        for (const byte of bytes) controller.enqueue(Uint8Array.of(byte));
      } else {
        controller.enqueue(bytes);
      }
      if (end) controller.close();
    },
    cancel() { cancelled = true; },
  });
  t.mock.method(globalThis, "fetch", async () =>
    new Response(body, { headers: { "Content-Type": "text/event-stream; charset=utf-8" } }));
  return () => {
    assert.equal(body.locked, false);
    assert.equal(cancelled, !end);
  };
}

const running = 'event: task\ndata: {"id":"a","status":{"state":"running"}}\n\n';
const completed = 'event: task\ndata: {"id":"a","status":{"state":"completed"}}\n\n';

test("SSE handles split UTF-8, BOM, CRLF, comments, other events and multiline data", async t => {
  const released = events(t,
    "\uFEFF: keep-alive\r\n\r\nevent: other\r\ndata: bad\r\n\r\n" +
    'data: ignored\n\nevent:task\r\nid: 1\r\ndata: {"id":"你好🌍",\r\ndata:"status":{"state":"running"}}\r\n\r\n' +
    'event: task\rdata: {"id":"你好🌍","status":{"state":"failed"}}\r\r',
    { bytewise: true });
  const tasks = await Array.fromAsync(client.streamTaskEvents("a"));
  assert.deepEqual(tasks.map(task => [task.id, task.status.state]), [
    ["你好🌍", "running"], ["你好🌍", "failed"],
  ]);
  released();
});

test("stops and releases a live connection before yielding the terminal event", async t => {
  const released = events(t, running + completed + running);
  const stream = client.streamTaskEvents("a");
  assert.equal((await stream.next()).value.status.state, "running");
  assert.equal((await stream.next()).value.status.state, "completed");
  released();
  assert.equal((await stream.next()).done, true);
});

test("breaking out cancels the underlying reader", async t => {
  const released = events(t, running);
  for await (const task of client.streamTaskEvents("a")) {
    assert.equal(task.status.state, "running");
    break;
  }
  released();
});

test("abort discards snapshots already buffered in the same chunk", async t => {
  const released = events(t, running + completed);
  const controller = new AbortController();
  const stream = client.streamTaskEvents("a", { signal: controller.signal });
  await stream.next();
  controller.abort();
  await assert.rejects(stream.next(), { name: "AbortError" });
  released();
});

test("an incomplete final event cannot hide a truncated stream", async t => {
  const released = events(t, running + completed.trimEnd() + "\n", { end: true });
  await assert.rejects(Array.fromAsync(client.streamTaskEvents("a")), /before a terminal state/);
  released();
});

test("bad task JSON propagates and releases the reader", async t => {
  const released = events(t, "event: task\ndata: {bad}\n\n");
  await assert.rejects(client.streamTaskEvents("a").next(), SyntaxError);
  released();
});

test("a non-SSE response is rejected and cancelled", async t => {
  let cancelled = false;
  const body = new ReadableStream({ cancel() { cancelled = true; } });
  t.mock.method(globalThis, "fetch", async () => new Response(body));
  await assert.rejects(client.streamTaskEvents("a").next(), /text\/event-stream/);
  assert.ok(cancelled);
});

test("encodes path and query values and passes every signal to fetch", async t => {
  const calls = [];
  const { signal } = new AbortController();
  t.mock.method(globalThis, "fetch", async (url, options) => {
    assert.equal(options.signal, signal);
    assert.equal(options.redirect, "error");
    calls.push([url, options.method ?? "GET"]);
    if (url.endsWith("/events")) {
      assert.equal(options.headers.Accept, "text/event-stream");
      return new Response(completed, { headers: { "Content-Type": "text/event-stream" } });
    }
    return Response.json({});
  });
  await client.submitTask({}, { signal });
  await client.listTasks({ state: "running", cursor: "a+&?", limit: 1, signal });
  await client.getTask("a/b", { signal });
  await client.cancelTask("a?b", { signal });
  await client.getTaskLog("a", "stderr", { signal });
  await Array.fromAsync(client.streamTaskEvents("a", { signal }));
  const root = "https://example.test/hocket/v1/tasks";
  assert.deepEqual(calls, [
    [root, "POST"],
    [root + "?state=running&limit=1&cursor=a%2B%26%3F", "GET"],
    [root + "/a%2Fb", "GET"],
    [root + "/a%3Fb/cancel", "POST"],
    [root + "/a/logs/stderr", "GET"],
    [root + "/a/events", "GET"],
  ]);
  await assert.rejects(client.getTask(".."), TypeError);
});

test("preserves non-JSON failures without retrying a submission", async t => {
  const fetch = t.mock.method(globalThis, "fetch", async () =>
    new Response("gateway unavailable", { status: 502 }));
  await assert.rejects(client.submitTask({}), error => {
    assert.ok(error instanceof HocketError);
    assert.equal(error.status, 502);
    assert.equal(error.problem, null);
    assert.equal(error.body, "gateway unavailable");
    return true;
  });
  assert.equal(fetch.mock.callCount(), 1);
});

test("only exposes JSON matching ProblemDetails while keeping the HTTP status and body", () => {
  const valid = { type: "about:blank", title: "Unavailable", status: 503, detail: "upstream unavailable" };
  for (const value of [
    { detail: valid.detail },
    { ...valid, type: null },
    { ...valid, title: 42 },
    { ...valid, status: "503" },
    { ...valid, detail: [] },
    { ...valid, code: false },
    { ...valid, instance: null },
  ]) {
    const body = JSON.stringify(value);
    const error = new HocketError(502, body);
    assert.equal(error.status, 502);
    assert.equal(error.body, body);
    assert.equal(error.problem, null);
  }
  const error = new HocketError(502, JSON.stringify(valid));
  assert.equal(error.status, 502);
  assert.deepEqual(error.problem, valid);
});

test("bearer authentication preserves submit and SSE headers", async t => {
  assert.throws(() => new HocketClient("", { bearerToken: "" }), TypeError);
  const api = new HocketClient("/test", { bearerToken: "test-only" });
  t.mock.method(globalThis, "fetch", async (url, options) => {
    assert.equal(options.headers.Authorization, "Bearer test-only");
    assert.equal(options.redirect, "error");
    if (url.endsWith("/events")) {
      assert.equal(options.headers.Accept, "text/event-stream");
      return new Response(completed, { headers: { "Content-Type": "text/event-stream" } });
    }
    assert.equal(options.headers["Idempotency-Key"], "one");
    return Response.json({ id: "a" });
  });
  const { id } = await api.submitTask({}, { idempotencyKey: "one" });
  assert.equal((await Array.fromAsync(api.streamTaskEvents(id))).length, 1);
});
