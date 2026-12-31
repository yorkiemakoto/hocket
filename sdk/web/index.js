export class HocketError extends Error {
  constructor(status, body) {
    let problem = null;
    try {
      const value = JSON.parse(body);
      if (typeof value?.type === "string" &&
          typeof value.title === "string" &&
          Number.isInteger(value.status) &&
          typeof value.detail === "string" &&
          (value.instance === undefined || typeof value.instance === "string") &&
          (value.code === undefined || typeof value.code === "string")) {
        problem = value;
      }
    } catch {
      // A proxy may return plain text instead of a problem document.
    }
    super("HTTP " + status + (body ? ": " + (problem?.detail ?? body) : ""));
    this.name = "HocketError";
    this.status = status;
    this.problem = problem;
    this.body = body;
  }
}

function segment(value) {
  // Fetch normalizes dot segments even if the dots are percent-encoded.
  if (!value || value === "." || value === "..") throw new TypeError("Invalid path segment");
  return encodeURIComponent(value);
}

export class HocketClient {
  #tasks;

  #authorization;

  constructor(baseUrl = "", { bearerToken } = {}) {
    if (bearerToken !== undefined) {
      if (typeof bearerToken !== "string" || bearerToken.length > 4096 ||
          !/^[A-Za-z0-9._~+/-]+=*$/.test(bearerToken)) {
        throw new TypeError("Expected one bearer token");
      }
      this.#authorization = "Bearer " + bearerToken;
    }
    this.#tasks = baseUrl.replace(/\/+$/, "") + "/v1/tasks";
  }

  async #request(path, options) {
    const response = await fetch(this.#tasks + path, {
      redirect: "error",
      ...options,
      ...(this.#authorization && { headers: { ...options.headers, Authorization: this.#authorization } }),
    });
    if (!response.ok) throw new HocketError(response.status, await response.text());
    return response;
  }

  async submitTask(spec, { idempotencyKey, signal } = {}) {
    const headers = { "Content-Type": "application/json" };
    if (idempotencyKey !== undefined) headers["Idempotency-Key"] = idempotencyKey;
    const response = await this.#request("", {
      method: "POST",
      headers,
      body: JSON.stringify(spec),
      signal,
    });
    return response.json();
  }

  async listTasks({ state, limit, cursor, signal } = {}) {
    const query = new URLSearchParams();
    if (state !== undefined) query.set("state", state);
    if (limit !== undefined) query.set("limit", String(limit));
    if (cursor !== undefined) query.set("cursor", cursor);
    const params = query.toString();
    const response = await this.#request(params ? "?" + params : "", { signal });
    return response.json();
  }

  async getTask(id, { signal } = {}) {
    const response = await this.#request("/" + segment(id), { signal });
    return response.json();
  }

  async cancelTask(id, { signal } = {}) {
    const response = await this.#request("/" + segment(id) + "/cancel", { method: "POST", signal });
    return response.json();
  }

  async getTaskLog(id, stream, { signal } = {}) {
    const response = await this.#request("/" + segment(id) + "/logs/" + segment(stream), { signal });
    return response.text();
  }

  async *streamTaskEvents(id, { signal } = {}) {
    const response = await this.#request("/" + segment(id) + "/events", {
      headers: { Accept: "text/event-stream" },
      signal,
    });
    const type = response.headers.get("Content-Type")?.split(";")[0].trim().toLowerCase();
    if (type !== "text/event-stream" || !response.body) {
      await response.body?.cancel();
      throw new Error("Expected a text/event-stream response");
    }

    let event = "";
    let data = [];
    let terminal;
    for await (const line of lines(response.body)) {
      signal?.throwIfAborted();
      if (line === "") {
        if (event === "task" && data.length) {
          const task = JSON.parse(data.join("\n"));
          if (["completed", "failed", "cancelled"].includes(task.status.state)) {
            // Close the reader before handing the last snapshot to the caller.
            terminal = task;
            break;
          }
          yield task;
        }
        event = "";
        data = [];
      } else {
        const colon = line.indexOf(":");
        const field = colon < 0 ? line : line.slice(0, colon);
        const value = colon < 0 ? "" : line.slice(colon + 1).replace(/^ /, "");
        if (field === "event") event = value;
        if (field === "data") data.push(value);
      }
    }
    signal?.throwIfAborted();
    if (!terminal) throw new Error("Task event stream ended before a terminal state");
    yield terminal;
  }
}

// SSE accepts CR, LF and CRLF. A CR finishes the line immediately, even
// when the next chunk (possibly starting with LF) has yet to arrive.
async function* lines(body) {
  const reader = body.getReader();
  const decoder = new TextDecoder();
  let partial = "";
  let afterCR = false;
  try {
    while (true) {
      const { done, value } = await reader.read();
      if (done) return; // A partial event at EOF is never dispatched.
      let chunk = decoder.decode(value, { stream: true });
      if (!chunk) continue;
      if (afterCR && chunk.startsWith("\n")) chunk = chunk.slice(1);
      afterCR = chunk.endsWith("\r");
      const parts = chunk.split(/\r\n|[\r\n]/);
      parts[0] = partial + parts[0];
      partial = parts.pop();
      yield* parts;
    }
  } finally {
    await reader.cancel().catch(() => {}); // A failed read already reports the error.
    reader.releaseLock();
  }
}
