// Test-only Cordis plugin for the disposable profile in profile.js.
// Supply explicit tool calls, fixture streams and scripted approvals.
import assert from "node:assert/strict";
import { randomUUID } from "node:crypto";
import { writeFile } from "node:fs/promises";
import { setTimeout as wait } from "node:timers/promises";

export const name = "hocket-probe";
export const inject = ["commands", "tools", "agents", "approval", "llm"];

async function probe(ctx) {
  const signal = AbortSignal.timeout(30_000);
  while (!ctx.tools.get("hocket_run")) await wait(25, undefined, { signal });
  const { agent } = await ctx.agents.create({
    sessionId: randomUUID(), meta: { cwd: process.cwd() },
    agentOptions: { provider: "offline", model: "fixture" },
  });
  async function command(text) {
    const { result } = await ctx.commands.execute(agent, "/hocket " + text, [], signal);
    assert.equal(result.kind, "success", result.text);
    return result.text;
  }
  async function call(name, args) {
    const calls = [{ type: "tool-call", id: randomUUID(), name, arguments: JSON.stringify(args) }];
    const { results: [{ result }] } = await ctx.tools.execute({ agent, signal, calls });
    assert.equal(result.isError, false, JSON.stringify(result.content));
    return result.value;
  }

  const edit = "echo selected > answer";
  await command("start a b");
  let asked = 0;
  const stopApproval = agent.ctx.on("approval/request", async req => {
    assert.equal(req.agent, agent);
    assert.equal(req.toolName, "hocket_run");
    assert.ok(req.reason.endsWith("\n" + edit));
    return ++asked === 1 ? "allowed-once" : "rejected";
  });
  agent.session.append("turn/start", { turn: 1 });
  const list = await call("hocket_list", {});
  assert.deepEqual(list.map(t => t.trial), ["a", "b"]);
  const output = await call("hocket_run", { trial: "a", command: edit, save: true });
  assert.equal(output.state, "completed", output.error);
  assert.equal(asked, 1);
  assert.match(await call("hocket_diff", { trial: "a" }), /-unsaved\n\+selected/);
  assert.equal(await call("hocket_diff", { trial: "b" }), "");
  agent.session.append("turn/end", { turn: 1, reason: { kind: "completed" } });
  assert.ok((await command("diff a")).includes("/hocket apply a " + output.revision));
  await command("apply a " + output.revision);
  await command("drop all");
  stopApproval();

  await command("start small broad");
  const both = Promise.withResolvers();
  let streams = 0;
  ctx.on("llm/stream", async function* (options) {
    assert.equal(options.provider, "offline");
    assert.equal(options.model, "fixture");
    const next = options.messages[0].content[0].text.includes("first fix") ? "one" : "two";
    if (++streams === 2) both.resolve();
    await both.promise;
    const edits = [{ path: "answer", old: "selected", new: next }];
    yield { type: "text-delta", text: JSON.stringify({ edits }) };
    yield { type: "finish", reason: { kind: "stop" } };
  });
  const approvals = [];
  agent.ctx.on("approval/request", async req => {
    assert.equal(req.agent, agent);
    approvals.push(req.toolName);
    return "allowed-once";
  });
  agent.session.append("turn/start", { turn: 2 });
  const pair = await call("hocket_parallel", {
    task: "Replace selected", files: [{ path: "answer", excerpt: "selected\n" }],
    trials: [{ trial: "small", approach: "first fix" }, { trial: "broad", approach: "second fix" }],
    test: "cat answer",
  });
  agent.session.append("turn/end", { turn: 2, reason: { kind: "completed" } });
  assert.equal(streams, 2);
  assert.deepEqual(approvals, ["hocket_parallel", ...Array(4).fill("hocket_run")]);
  assert.deepEqual(pair.map(r => r.stage), ["passed", "passed"], JSON.stringify(pair));
  assert.deepEqual(pair.map(r => r.test.stdout), ["one\n", "two\n"]);
  assert.match(await command("diff small"), /\+one/);
  assert.match(await command("diff broad"), /\+two/);
  await command("drop all");

  await command("start local alternate");
  agent.session.append("turn/start", { turn: 3 });
  const adaptive = await call("hocket_parallel", {
    task: "Replace selected", strategy: "adaptive", files: [{ path: "answer", excerpt: "selected\n" }],
    trials: [{ trial: "local", approach: "first fix" }, { trial: "alternate", approach: "second fix" }],
    test: "grep -qx one answer",
  });
  agent.session.append("turn/end", { turn: 3, reason: { kind: "completed" } });
  assert.deepEqual(adaptive.map(r => r.stage), ["passed", "skipped"]);
  assert.equal(adaptive[1].skipReason, "first-passed");
  assert.equal(streams, 3);
  assert.deepEqual(approvals.slice(5), ["hocket_parallel", "hocket_run", "hocket_run"]);
  assert.equal(await call("hocket_diff", { trial: "alternate" }), "");
  await writeFile("notes", "newer local edit\n");
  assert.match(await command("merge local checked"), /verify=true/);
  assert.doesNotMatch(await command("diff checked"), /hocket apply/);
  agent.session.append("turn/start", { turn: 4 });
  const tested = await call("hocket_run", { trial: "checked", verify: true,
    command: "grep -qx one answer && grep -qx 'newer local edit' notes" });
  agent.session.append("turn/end", { turn: 4, reason: { kind: "completed" } });
  assert.equal(tested.state, "completed", tested.error);
  assert.ok((await command("diff checked")).endsWith("/hocket apply checked " + tested.revision));
  await command("apply checked " + tested.revision);
  await command("drop all");
}

export function apply(ctx) {
  setImmediate(() => probe(ctx).then(() => {
    console.log("Hocket profile passed");
    process.exit(0);
  }, error => {
    console.error(error);
    process.exit(1);
  }));
}
