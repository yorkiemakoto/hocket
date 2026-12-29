// Test-only Cordis plugin for the disposable profile in profile.js.
// Supply explicit tool calls and one answer in place of a model and UI.
import assert from "node:assert/strict";
import { randomUUID } from "node:crypto";
import { setTimeout as wait } from "node:timers/promises";

export const name = "hocket-probe";
export const inject = ["commands", "tools", "agents", "approval"];

async function probe(ctx) {
  const signal = AbortSignal.timeout(30_000);
  while (!ctx.tools.get("hocket_run")) await wait(25, undefined, { signal });
  const { agent } = await ctx.agents.create({ meta: { cwd: process.cwd() } });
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
  agent.ctx.on("approval/request", async req => {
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
