import { execFile } from "node:child_process";
import { copyFile, mkdir, mkdtemp, realpath, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";

// Do not inherit Git configuration, credentials or an enclosing GIT_INDEX_FILE.
function git(cwd, args, signal, input = "", extra = {}) {
  return new Promise((resolve, reject) => {
    const child = execFile("git", ["--no-optional-locks", "-c", "core.hooksPath=/dev/null",
      "-c", "core.fsmonitor=false", ...args], {
      cwd, signal, maxBuffer: 32 << 20, encoding: "buffer",
      env: { PATH: process.env.PATH, GIT_CONFIG_NOSYSTEM: "1", GIT_CONFIG_GLOBAL: "/dev/null",
        GIT_NO_LAZY_FETCH: "1", GIT_TERMINAL_PROMPT: "0", ...extra },
    }, (error, stdout, stderr) => {
      if (error) return reject(signal?.reason ?? new Error(stderr.toString().trim() || error.message));
      try {
        resolve(new TextDecoder("utf-8", { fatal: true }).decode(stdout).replace(/\n$/, ""));
      } catch {
        reject(new Error("Hocket requires UTF-8 paths."));
      }
    });
    child.stdin.on("error", error => { if (error.code !== "EPIPE") reject(error); });
    child.stdin.end(input);
  });
}

// Build a throwaway Git database from the paths in the real index and the
// bytes on disk. No checkout, temporary stash, commit or index write in repo.
async function withSnapshot(repo, signal, use) {
  const source = (...args) => git(repo, args, signal);
  if (await realpath(await source("rev-parse", "--show-toplevel")) !== repo) {
    throw new Error("Open the repository root in DSH first.");
  }
  const head = await source("rev-parse", "--verify", "HEAD");
  const names = (await source("ls-files", "-t", "--stage", "-z")).split("\0");
  names.pop();
  const paths = names.map(entry => {
    const match = /^H 100(?:644|755) [0-9a-f]+ 0\t/.exec(entry);
    if (!match) throw new Error("Resolve conflicts and remove sparse entries, symlinks or submodules first.");
    return entry.slice(match[0].length) + "\0";
  }).join("");
  const dir = await mkdtemp(join(tmpdir(), "hocket-dsh-"));
  try {
    const format = await source("rev-parse", "--show-object-format");
    await git(dir, ["init", "-q", "--template=", "--object-format=" + format], signal);
    const admin = join(dir, ".git");
    // Hocket saves raw file bytes, independent of the user's clean filters.
    await mkdir(join(admin, "info"), { recursive: true });
    await writeFile(join(admin, "info/attributes"), "* -text -ident -filter -working-tree-encoding\n");
    const temp = (args, input, env) => git(repo,
      ["--git-dir=" + admin, "--work-tree=" + repo, ...args], signal, input, env);
    await temp(["update-index", "--add", "--remove", "-z", "--stdin"], paths);
    const tree = await temp(["write-tree"]);
    if (await source("rev-parse", "--verify", "HEAD") !== head) throw new Error("HEAD changed during capture.");
    return await use({ head, tree, dir, temp, admin });
  } finally {
    await rm(dir, { recursive: true, force: true });
  }
}

export async function importSnapshot(repo, client, signal) {
  return withSnapshot(repo, signal, async ({ dir, head, tree, temp }) => {
    // Stable identity lets identical snapshots share a Hocket base.
    const base = await temp(["-c", "user.name=Hocket", "-c", "user.email=hocket@localhost",
      "commit-tree", tree, "-m", "DSH snapshot of " + head], "", {
      GIT_AUTHOR_DATE: "@1000000000 +0000", GIT_COMMITTER_DATE: "@1000000000 +0000",
    });
    const workspace = await client.create(dir, base, signal);
    return { head, tree, workspace };
  });
}

export async function applyDiff(session, trial, patch, signal, writable) {
  if (!patch || trial.tree === session.tree) throw new Error("No changes to apply.");
  return withSnapshot(session.repo, signal, async ({ tree, head, temp, admin }) => {
    if (tree !== session.tree || head !== session.head) {
      throw new Error("Local HEAD or tracked files changed. Preserve your edits and review again.");
    }
    // Check the entire diff against the daemon's saved tree before writing
    // files. A binary notice, partial patch or skipped path must never pass.
    const check = { GIT_INDEX_FILE: join(admin, "check-index") };
    await copyFile(join(admin, "index"), check.GIT_INDEX_FILE);
    const args = ["apply", "--whitespace=nowarn"];
    await temp([...args, "--cached"], patch, check);
    if (await temp(["write-tree"], "", check) !== trial.tree) {
      throw new Error("Patch did not reproduce the saved tree. No files applied.");
    }
    // --index checks preimages including modes. This index is private.
    await temp([...args, "--index", "--check"], patch);
    writable();
    // Finish the local write even if the UI disconnects during git apply.
    await git(session.repo, ["--git-dir=" + admin, "--work-tree=" + session.repo,
      ...args, "--index"], undefined, patch);
  });
}
