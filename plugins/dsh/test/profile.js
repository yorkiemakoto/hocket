import assert from "node:assert/strict";
import { execFile } from "node:child_process";
import { mkdtemp, readFile, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { test } from "node:test";
import { fileURLToPath } from "node:url";
import { promisify } from "node:util";
import { startDaemon } from "../../../sdk/web/example/daemon.mjs";

test("DSH installs the bundle and dispatches a full trial through its native registry", async t => {
  const daemon = await startDaemon({ workspaces: true });
  t.after(daemon.close);
  const home = await mkdtemp(join(tmpdir(), "hocket-profile-"));
  t.after(() => rm(home, { recursive: true, force: true }));
  const env = { PATH: process.env.PATH, HOME: home, DSH_HOME: join(home, "dsh"), DSH_TELEMETRY_DISABLED: "1",
    HOCKET_DSH_PORT: new URL(daemon.url).port, GIT_CONFIG_NOSYSTEM: "1" };
  const run = async (program, ...args) => {
    try {
      return (await promisify(execFile)(program, args, { env, cwd: daemon.repo, timeout: 60_000 })).stdout;
    } catch (error) {
      throw new Error([error.message, error.stdout, error.stderr].join("\n"));
    }
  };
  const file = join(daemon.repo, "answer");
  const notes = join(daemon.repo, "notes");
  await writeFile(file, "staged\n");
  await writeFile(notes, "initial\n");
  await run("git", "add", "answer", "notes");
  await writeFile(file, "unsaved\n");
  const bundle = fileURLToPath(new URL("../", import.meta.url));
  const probe = fileURLToPath(new URL("./probe.js", import.meta.url));
  const patch = join(home, "probe.yml");
  await writeFile(patch, `- insert:\n    - id: test-probe\n      name: ${JSON.stringify(probe)}\n`);
  await run("dsh", "plugin", "--profile", "trial", "add", bundle);
  assert.match(await run("dsh", "--profile", "trial", "--dump-config"), /name: dsh-hocket/);
  assert.match(await run("dsh", "--profile", "trial", "--patch", patch), /Hocket profile passed/);
  assert.equal(await readFile(file, "utf8"), "one\n");
  assert.equal(await readFile(notes, "utf8"), "newer local edit\n");
  assert.equal(await run("git", "show", ":answer"), "staged\n");
  assert.equal(await run("git", "show", ":notes"), "initial\n");
});
