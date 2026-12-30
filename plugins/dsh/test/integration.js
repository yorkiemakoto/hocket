import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { existsSync, readFileSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { test } from "node:test";
import { startDaemon } from "../../../sdk/web/example/daemon.mjs";
import { mount } from "./host.js";

async function setup(t) {
  const { repo, url, close } = await startDaemon({ workspaces: true });
  t.after(close);
  process.env.HOCKET_DSH_PORT = new URL(url).port;
  const git = (...args) => execFileSync("git", ["-C", repo, "-c", "core.hooksPath=/dev/null",
    "-c", "user.name=Hocket", "-c", "user.email=test@localhost", ...args],
    { env: { PATH: process.env.PATH, GIT_CONFIG_GLOBAL: "/dev/null", GIT_CONFIG_NOSYSTEM: "1" } });
  const write = (name, value) => writeFileSync(join(repo, name), value + "\n");
  const read = name => readFileSync(join(repo, name), "utf8");
  write("answer", "original");
  git("add", "answer");
  git("commit", "--no-gpg-sign", "-qm", "Initial answer");
  write("answer", "staged");
  write("new file", "tracked addition");
  git("add", "answer", "new file");
  write("answer", "unstaged");
  write("private", "untracked");
  const records = new Map();
  const host = await mount(repo, records);
  host.decision = "allowed-once";
  t.after(host.dispose);
  return { host, repo, records, read, write, git, url };
}

test("two trials share tracked WIP, diverge, resume and apply only the reviewed change", async t => {
  const { host, repo, records, read, git, url } = await setup(t);
  const index = git("ls-files", "--stage");
  const head = git("rev-parse", "HEAD");
  assert.equal((await host.command("start fast slow")).kind, "success");
  const [a, b] = await Promise.all(["fast", "slow"].map(trial => host.run({
    trial, save: true,
    command: `test ! -e private && cat answer 'new file' && echo ${trial} > answer && echo result > added && echo skip > temp`,
    include_new: ["added"],
  })));
  for (const result of [a, b]) {
    assert.equal(result.state, "completed", result.error);
    assert.equal(result.stdout, "unstaged\ntracked addition\n");
    assert.equal(result.omitted, 1);
  }
  assert.equal(read("answer"), "unstaged\n");
  assert.ok(!existsSync(join(repo, "added")));
  assert.equal((await host.command("fork fast third")).kind, "success");
  const saved = await host.diff("fast");
  assert.equal(await host.diff("third"), saved);
  assert.match(saved, /-unstaged\n\+fast/);
  assert.match(await host.diff("slow"), /\+slow/);
  const failed = await host.run({ trial: "fast", command: "echo bad > answer; echo oops >&2; exit 7", save: true });
  assert.equal(failed.state, "failed");
  assert.match(failed.stderr, /oops/);
  const check = await host.run({ trial: "fast", command: "grep -qx fast answer && echo temp > answer" });
  assert.equal(check.state, "completed");
  assert.equal(check.revision, a.revision);
  assert.equal(await host.diff("fast"), saved);
  assert.match((await host.command("apply fast " + a.revision)).text, /Review/);
  const previous = await host.command("diff fast");
  assert.match(previous.text, /new files omitted/);
  const changed = await host.run({ trial: "fast", command: "echo final > answer", save: true });
  assert.match((await host.command("apply fast " + changed.revision)).text, /Review/);
  assert.equal((await host.command("apply fast " + a.revision)).kind, "error");
  assert.equal(read("answer"), "unstaged\n");
  assert.equal(await host.diff("third"), saved);
  await host.dispose();
  const resumed = await mount(repo, records);
  t.after(resumed.dispose);
  assert.match((await resumed.command("diff fast")).text, /\+final/);
  const applied = await resumed.command("apply fast " + changed.revision);
  assert.equal(applied.kind, "success", applied.text);
  assert.equal(read("answer"), "final\n");
  assert.equal(read("private"), "untracked\n");
  assert.equal(read("added"), "result\n");
  assert.ok(!existsSync(join(repo, "temp")));
  assert.deepEqual(git("ls-files", "--stage"), index);
  assert.deepEqual(git("rev-parse", "HEAD"), head);
  const workspaces = records.get("first").trials;
  assert.equal((await resumed.command("drop all")).kind, "success");
  assert.equal(records.size, 0);
  for (const { id } of workspaces) {
    assert.equal((await fetch(url + "/v1/workspaces/" + id)).status, 404);
  }
});

test("approval, working directory, session and mode gate execution", async t => {
  const { host, repo, url } = await setup(t);
  assert.equal((await host.command("start fix")).kind, "success");
  const input = { trial: "fix", command: "echo sample", save: true };
  for (const decision of ["unavailable", "rejected", "cancelled", "yes"]) {
    host.decision = decision;
    await assert.rejects(host.run(input), /not approved/);
  }
  assert.match(host.questions[0].reason, /outside the DSH sandbox.*\necho sample/);
  host.session = "other";
  await assert.rejects(host.run(input), /Ask the user/);
  host.session = "first";
  host.repo = join(repo, "..");
  await assert.rejects(host.run(input), /original repository/);
  host.repo = repo;
  host.mode = "read-only";
  await assert.rejects(host.run(input), /read-only/);
  assert.equal(host.questions.length, 4);
  assert.deepEqual((await (await fetch(url + "/v1/tasks")).json()).items, []);
});

test("local drift, incomplete patches and untracked collisions leave files untouched", async t => {
  const { host, records, write, read } = await setup(t);
  assert.equal((await host.command("start fix")).kind, "success");
  const { revision } = await host.run({ trial: "fix", save: true, include_new: ["other"],
    command: "echo fixed > answer && echo from-trial > other" });
  const apply = () => host.command("apply fix " + revision);
  await host.command("diff fix");
  write("answer", "new local edit");
  assert.match((await apply()).text, /tracked files changed/);
  assert.equal(read("answer"), "new local edit\n");
  write("answer", "unstaged");
  const trial = records.get("first").trials[0];
  const tree = trial.tree;
  trial.tree = "0".repeat(40);
  assert.match((await apply()).text, /saved tree/);
  trial.tree = tree;
  write("other", "local only");
  assert.equal((await apply()).kind, "error");
  assert.equal(read("other"), "local only\n");
  assert.equal(read("answer"), "unstaged\n");
});

const pair = {
  task: "Fix answer", files: [{ path: "answer", excerpt: "unstaged\n" }],
  trials: [{ trial: "left", approach: "small" }, { trial: "right", approach: "complete" }],
  test: "cat answer; echo transient > answer; test ! -e private",
};

async function* proposal(edits) {
  yield { type: "text-delta", text: JSON.stringify({ edits }) };
  yield { type: "usage", usage: { totalTokens: 15 } };
  yield { type: "finish", reason: { kind: "stop" } };
}

test("parallel trials enforce consent and common input before dispatching model calls", async t => {
  const { host, url } = await setup(t);
  await host.command("start left right");
  let calls = 0;
  host.stream = () => { calls++; return proposal([]); };
  for (const input of [
    { trials: pair.trials.slice(1) }, { trials: [pair.trials[0], pair.trials[0]] },
    { trials: [pair.trials[0], { trial: "unknown", approach: "other" }] },
    { files: [{ path: "../secret", excerpt: "x" }] }, { files: [...pair.files, ...pair.files] },
    { concurrency: 3 }, { strategy: "other" }, { test: " " }, { model: "another" },
  ]) await assert.rejects(host.parallel({ ...pair, ...input }));
  host.mode = "read-only";
  await assert.rejects(host.parallel(pair), /read-only/);
  host.mode = "workspace-write";
  assert.equal(host.questions.length, 0);
  host.decision = "rejected";
  await assert.rejects(host.parallel(pair), /not approved/);
  assert.match(host.questions[0].reason, /fixture\/local.*\n[\s\S]*unstaged/);
  assert.deepEqual((await (await fetch(url + "/v1/tasks")).json()).items, []);
  host.decision = "allowed-once";
  await host.run({ trial: "left", command: "echo divergence > answer", save: true });
  await assert.rejects(host.parallel(pair), /same starting files/);
  assert.equal(calls, 0);
});

test("parallel trials keep shell metacharacters literal, preserve failures and require review", async t => {
  const { host, read } = await setup(t);
  await host.command("start left right");
  const value = "'$(echo executed)' `echo oops` \n$HOME & 中文";
  host.stream = ({ messages }) => proposal([{
    path: "answer", old: "unstaged", new: messages[0].content[0].text.includes("small") ? value : "other",
  }]);
  const [left, right] = await host.parallel({ ...pair, test: "cat answer && ! grep -qx other answer" });
  assert.equal(left.stage, "passed", JSON.stringify(left));
  assert.equal(left.test.stdout, value + "\n");
  assert.equal(left.tokens, 15);
  assert.equal(right.stage, "test");
  assert.equal(right.test.state, "failed");
  assert.equal(right.test.revision, right.edit.revision);
  assert.match(await host.diff("right"), /\+other/);
  assert.match((await host.command("apply left " + left.edit.revision)).text, /Review/);
  assert.equal(read("answer"), "unstaged\n");
  assert.equal((await host.command("diff left")).kind, "success");
  assert.equal((await host.command("apply left " + left.edit.revision)).kind, "success");
  assert.equal(read("answer"), value + "\n");
});

test("a provider error stays local to one trial and never echoes connection details", async t => {
  const { host } = await setup(t);
  await host.command("start left right");
  host.stream = ({ messages }) => {
    if (messages[0].content[0].text.includes("small")) throw new Error("private connection string");
    return proposal([{ path: "answer", old: "unstaged", new: "updated" }]);
  };
  const [left, right] = await host.parallel(pair);
  assert.equal(left.stage, "generate");
  assert.match(left.error, /Model request failed/);
  assert.doesNotMatch(left.error, /private connection/);
  assert.equal(left.edit, undefined);
  assert.equal(right.stage, "passed");
  assert.equal(host.questions.length, 3);
  assert.equal(await host.diff("left"), "");
  assert.match(await host.diff("right"), /\+updated/);
  assert.doesNotMatch(await host.diff("right"), /transient/);
});

test("one refused command or invalid proposal never retries or blocks the sibling", async t => {
  const { host } = await setup(t);
  await host.command("start left right");
  const good = [{ path: "answer", old: "unstaged", new: "updated" }];
  host.stream = () => proposal(good);
  host.decision = q => q.reason.startsWith("Run ") && q.reason.includes("trial left ") ? "rejected" : "allowed-once";
  const [left, right] = await host.parallel({ ...pair, concurrency: 1 });
  assert.match(left.error, /not approved/);
  assert.equal(right.stage, "passed");
  assert.equal(host.questions.length, 4);
  assert.equal(await host.diff("left"), "");
  assert.match(await host.diff("right"), /\+updated/);
  await host.command("drop all");
  await host.command("start left right");
  host.decision = "allowed-once";
  host.stream = ({ messages }) => messages[0].content[0].text.includes("small")
    ? proposal([{ ...good[0], path: "private" }]) : proposal([...good, ...good]);
  const [wrong, overlap] = await host.parallel(pair);
  assert.match(wrong.error, /does not match/);
  assert.equal(overlap.edit.state, "failed");
  assert.match(overlap.edit.stderr, /Overlapping/);
  assert.equal(overlap.test, undefined);
  assert.equal(await host.diff("right"), "");
});

test("both generation streams receive cancellation and hold the trials until settled", async t => {
  const { host } = await setup(t);
  await host.command("start left right");
  const both = Promise.withResolvers();
  const controller = new AbortController();
  let active = 0;
  host.stream = async function* ({ signal }) {
    if (++active === 2) both.resolve();
    await new Promise(resolve => signal.addEventListener("abort", resolve, { once: true }));
    active--;
    signal.throwIfAborted();
  };
  const pending = host.parallel(pair, { signal: controller.signal });
  await both.promise;
  assert.match((await host.command("drop all")).text, /busy/);
  await assert.rejects(host.run({ trial: "left", command: "echo x" }), /busy/);
  controller.abort();
  await assert.rejects(pending, { name: "AbortError" });
  assert.equal(active, 0);
  assert.equal(host.questions.length, 1);
  assert.equal((await host.command("drop all")).kind, "success");
});

const adaptive = { ...pair, strategy: "adaptive" };
const multiple = { ...adaptive, files: [...pair.files, { path: "new file", excerpt: "tracked addition\n" }] };
const change = { path: "answer", old: "unstaged", new: "fixed" };

test("adaptive stops after a pass, filters validated no-ops and respects the concurrency cap", async t => {
  const { host, read } = await setup(t);
  for (const args of [adaptive, { ...multiple, concurrency: 1 }]) {
    await host.command("start left right");
    host.questions.length = 0;
    let calls = 0;
    host.stream = () => {
      calls++;
      return proposal([{ ...change, new: change.old }, change]);
    };
    const [a, b] = await host.parallel(args);
    assert.equal(calls, 1);
    assert.equal(a.stage, "passed");
    assert.equal(a.schedule, "first");
    assert.equal(a.test.stdout, "fixed\n");
    assert.equal(b.stage, "skipped");
    assert.equal(b.skipReason, "first-passed");
    assert.equal(b.tokens, undefined);
    assert.equal(host.questions.length, 3);
    assert.match(host.questions[0].reason, /up to two.*failure category/);
    assert.equal(await host.diff("right"), "");
    assert.equal(read("answer"), "unstaged\n");
    await host.command("drop all");
  }
});

test("fallback uses the original files and the failed proposal without transmitting test logs", async t => {
  const { host, read } = await setup(t);
  await host.command("start left right");
  const sent = [];
  host.stream = ({ messages }) => {
    sent.push(messages[0].content[0].text);
    return proposal([{ ...change, new: sent.length === 1 ? "first guess" : "fixed" }]);
  };
  const [a, b] = await host.parallel({ ...adaptive, test: "echo private-value >&2; grep -qx fixed answer" });
  assert.equal(a.test.state, "failed");
  assert.match(a.test.stderr, /private-value/);
  assert.equal(b.schedule, "fallback");
  assert.equal(b.stage, "passed");
  assert.equal(sent.length, 2);
  assert.match(sent[0], /minimal repair/);
  assert.match(sent[1], /distinct mechanism/);
  assert.match(sent[1], /failed the test.*first guess/);
  assert.doesNotMatch(sent[1], /private-value|grep -qx/);
  assert.equal(host.questions.length, 5);
  assert.match(await host.diff("left"), /\+first guess/);
  assert.match(await host.diff("right"), /\+fixed/);
  assert.equal(read("answer"), "unstaged\n");
});

test("adaptive tries one alternate for a bad proposal or ambiguous edit, never on refusal or provider error", async t => {
  const { host, write } = await setup(t);
  write("answer", "unstaged\nsecond");
  for (const bad of [[], [{ ...change, new: "unstaged" }], [{ ...change, old: "s" }],
    [{ ...change, path: "private", new: "unstaged" }, change]]) {
    await host.command("start left right");
    let calls = 0;
    host.stream = () => proposal(++calls === 1 ? bad : [change]);
    const [a, b] = await host.parallel(adaptive);
    assert.equal(a.stage, bad[0]?.old === "s" ? "edit" : "generate");
    assert.equal(b.stage, "passed");
    assert.equal(calls, 2);
    assert.equal(await host.diff("left"), "");
    await host.command("drop all");
  }
  await host.command("start left right");
  for (const failure of ["provider", "edit", "test"]) {
    let calls = 0;
    host.stream = () => {
      calls++;
      if (failure === "provider") throw Error("private");
      return proposal([change]);
    };
    host.decision = q => q.toolName === "hocket_run" &&
      (failure === "edit" || q.reason.endsWith(pair.test)) ? "rejected" : "allowed-once";
    const [a, b] = await host.parallel(adaptive);
    assert.match(a.error, /Model request failed|not approved/);
    assert.equal(b.skipReason, "first-stopped");
    assert.equal(calls, 1);
  }
});

test("multi-file adaptive requests overlap and identical saved trees with different anchors run one test", async t => {
  const { host } = await setup(t);
  await host.command("start left right");
  const both = Promise.withResolvers();
  let active = 0;
  host.stream = async function* ({ messages }) {
    if (++active === 2) both.resolve();
    await both.promise;
    const first = messages[0].content[0].text.includes("minimal repair");
    yield* proposal([first ? change : { ...change, old: "unstaged\n", new: "fixed\n" }]);
  };
  const results = await host.parallel(multiple);
  assert.deepEqual(results.map(r => r.trial), ["left", "right"]);
  assert.ok(results.every(r => r.schedule === "parallel" && r.edit.state === "completed"));
  const duplicate = results.find(r => r.stage === "duplicate");
  assert.equal(duplicate.duplicateOf, results.find(r => r.stage === "passed").trial);
  assert.equal(duplicate.test, undefined);
  assert.equal(host.questions.length, 4);
  assert.equal(await host.diff("left"), await host.diff("right"));
});

test("a repeated failed repair keeps both revisions without a second check or a third request", async t => {
  const { host } = await setup(t);
  await host.command("start left right");
  let calls = 0;
  host.stream = () => { calls++; return proposal([change]); };
  const [a, b] = await host.parallel({ ...adaptive, test: "exit 1" });
  assert.equal(a.test.state, "failed");
  assert.equal(b.stage, "duplicate");
  assert.equal(b.schedule, "fallback");
  assert.equal(b.duplicateOf, "left");
  assert.equal(b.tokens, 15);
  assert.equal(b.test, undefined);
  assert.equal(calls, 2);
  assert.equal(host.questions.length, 4);
  assert.equal(await host.diff("left"), await host.diff("right"));
});

test("cancellation before a potential fallback stops the group and releases both trials", async t => {
  const { host } = await setup(t);
  await host.command("start left right");
  const controller = new AbortController();
  let calls = 0;
  host.stream = async function* () {
    calls++;
    controller.abort();
    yield* proposal([]);
  };
  await assert.rejects(host.parallel(adaptive, { signal: controller.signal }), { name: "AbortError" });
  assert.equal(calls, 1);
  assert.equal(host.questions.length, 1);
  assert.equal((await host.command("drop all")).kind, "success");
});
