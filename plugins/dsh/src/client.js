import { randomUUID } from "node:crypto";
import { readFileSync, statSync } from "node:fs";
import { isAbsolute } from "node:path";
import { setTimeout as sleep } from "node:timers/promises";
import { z } from "zod";

const workspace = z.object({ id: z.uuid(), base: z.string(), head: z.uuid() });
const terminal = new Set(["completed", "failed", "cancelled"]);

// Only the operator selects the local daemon. No model-supplied URLs, proxy
// paths, or redirects. Import needs a filesystem shared with the DSH host.
export class Hocket {
  #authorization;

  constructor(port = "8787", tokenFile) {
    if (!/^[1-9]\d{0,4}$/.test(port) || Number(port) > 65535) {
      throw new Error("Set HOCKET_DSH_PORT to a valid loopback port (default 8787).");
    }
    if (tokenFile !== undefined) {
      if (!isAbsolute(tokenFile)) throw new Error("HOCKET_DSH_TOKEN_FILE must be an absolute path.");
      const info = statSync(tokenFile);
      if (!info.isFile() || info.size > 4098) throw new Error("Expected one bearer token in HOCKET_DSH_TOKEN_FILE.");
      const token = readFileSync(tokenFile, "utf8").replace(/\r?\n$/, "");
      if (token.length > 4096 || !/^[A-Za-z0-9._~+/-]+=*$/.test(token)) {
        throw new Error("Expected one bearer token in HOCKET_DSH_TOKEN_FILE.");
      }
      this.#authorization = "Bearer " + token;
    }
    this.url = `http://127.0.0.1:${port}/v1`;
  }

  async request(path, { signal, body, key, method = body ? "POST" : "GET", text, missing } = {}) {
    const timeout = AbortSignal.timeout(60_000);
    const response = await fetch(this.url + path, {
      method, redirect: "error", signal: signal ? AbortSignal.any([signal, timeout]) : timeout,
      headers: {
        ...(this.#authorization && { Authorization: this.#authorization }),
        ...(body && { "Content-Type": "application/json" }),
        ...(key && { "Idempotency-Key": key }),
      },
      body: JSON.stringify(body),
    }).catch(error => {
      if (signal?.aborted) throw signal.reason;
      throw new Error(`Cannot reach ${this.url}. Check hocketd and HOCKET_DSH_PORT.`, { cause: error });
    });
    if (response.status === 204) return;
    if (missing && response.status === 404) {
      await response.body?.cancel();
      return;
    }
    if (!response.ok) {
      const detail = (await response.json().catch(() => ({}))).detail;
      const hint = response.status === 501 ? " Enable --database and --workspaces-root." : "";
      throw new Error(`Hocket HTTP ${response.status}: ${detail ?? response.statusText}${hint}`);
    }
    return text ? response.text() : response.json();
  }

  async create(repo, base, signal) {
    signal.throwIfAborted();
    // Let mutations return their ID even on cancellation. The caller can
    // then clean up a partially created group or cancel an admitted task.
    return workspace.parse(await this.request("/workspaces", { body: { repo, base_ref: base } }));
  }

  async fork(trial, signal) {
    signal.throwIfAborted();
    return workspace.parse(await this.request(`/workspaces/${trial.id}/fork`,
      { body: { revision: trial.revision } }));
  }

  async merge(trial, onto, signal) {
    signal.throwIfAborted();
    return z.object({ workspace, tree: z.string() }).parse(await this.request(`/workspaces/${trial.id}/merge`,
      { body: { revision: trial.revision, onto_id: onto.id, onto_revision: onto.head } }));
  }

  remove(id) {
    return this.request(`/workspaces/${id}`, { method: "DELETE", missing: true });
  }

  diff({ id, revision }, signal) {
    return this.request(`/workspaces/${id}/revisions/${revision}/diff`, { signal, text: true });
  }

  async run(trial, { command, save = false, include_new = [] }, signal) {
    signal.throwIfAborted();
    const { id } = z.object({ id: z.uuid() }).parse(await this.request(`/workspaces/${trial.id}/tasks`, {
      key: randomUUID(), body: { revision: trial.revision, commands: [command], save, include_new },
    }));
    const path = "/tasks/" + id;
    const deadline = AbortSignal.any([signal, AbortSignal.timeout(180_000)]);
    try {
      for (let delay = 50; ; delay = Math.min(delay * 2, 750)) {
        const task = await this.request(path, { signal: deadline });
        if (task.id !== id || task.workspace?.id !== trial.id || task.workspace.revision !== trial.revision) {
          throw new Error("Unexpected task binding.");
        }
        if (terminal.has(task.status.state)) return task;
        await sleep(delay, undefined, { signal: deadline });
      }
    } catch (error) {
      try {
        await this.request(path + "/cancel", { method: "POST", signal: AbortSignal.timeout(5000) });
      } catch (cancel) {
        throw new Error(`Cannot confirm cancellation. Check task ${id}. ${cancel.message}`, { cause: error });
      }
      throw deadline.reason ?? error;
    }
  }

  async log(id, stream, signal) {
    const log = await this.request(`/tasks/${id}/logs/${stream}`, { text: true, missing: true, signal });
    if (log === undefined) return "[log unavailable]";
    // One command per task. Strip its header (the command may span lines).
    const output = log.replace(/^=== command: [\s\S]*? \| exit: \S+ \| timed_out: \w+ \| duration_ms: \d+ ===\n/, "");
    return output.length > 16384 ? "[earlier output omitted]\n" + output.slice(-16384) : output;
  }
}
