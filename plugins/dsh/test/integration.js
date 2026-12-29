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
