import { execFileSync, spawn } from "node:child_process";
import { once } from "node:events";
import { mkdtempSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { createInterface } from "node:readline";
import { fileURLToPath } from "node:url";

// Give the example and each test their own Git source, data and ephemeral port.
export async function startDaemon({ workspaces = false } = {}) {
  const binary = process.env.HOCKETD_BIN
    ? resolve(process.env.HOCKETD_BIN)
    : fileURLToPath(new URL("../../../target/debug/hocketd", import.meta.url));
  const root = mkdtempSync(join(tmpdir(), "hocket-web-"));
  const repo = join(root, "repo");
  const env = { HOME: root, PATH: process.env.PATH, GIT_CONFIG_NOSYSTEM: "1", RUST_LOG: "hocketd=info" };
  let child;

  async function close() {
    if (child?.pid && child.exitCode === null && child.signalCode === null) {
      const closed = once(child, "close");
      child.kill();
      await closed;
    }
    rmSync(root, { recursive: true, force: true });
  }

  try {
    execFileSync("git", ["init", "-q", repo], { env });
    execFileSync("git", [
      "-C", repo, "-c", "user.name=Hocket", "-c", "user.email=hocket@localhost",
      "commit", "-q", "--allow-empty", "-m", "Example",
    ], { env });
    child = spawn(binary, [
      "--addr", "127.0.0.1:0",
      ...(workspaces ? ["--database", join(root, "tasks.db"), "--workspaces-root", join(root, "spaces")] : []),
      "--worktrees-root", join(root, "worktrees"),
      "--outputs-root", join(root, "outputs"),
    ], { cwd: root, env, stdio: ["ignore", "pipe", "inherit"] });
    // Use the address reported after bind, never probe an existing service.
    const output = createInterface({ input: child.stdout });
    const address = await new Promise((resolve, reject) => {
      child.once("error", reject);
      child.once("exit", () => reject(new Error("hocketd stopped during startup")));
      AbortSignal.timeout(10000).addEventListener("abort", () => reject(new Error("hocketd startup timeout")));
      output.on("line", line => {
        const match = line.match(/hocketd listening.*(127\.0\.0\.1:\d+)/);
        if (match) resolve(match[1]);
      });
    });
    return { url: "http://" + address, repo, close };
  } catch (error) {
    await close();
    throw error;
  }
}
