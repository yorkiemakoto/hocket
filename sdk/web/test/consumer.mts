import {
  HocketClient, HocketError,
  type CreateTaskResponse, type TaskResource, type TaskSpec, type TaskState,
} from "@hocket/web";

async function consume(spec: TaskSpec, signal: AbortSignal) {
  const client = new HocketClient("http://127.0.0.1:8787", { bearerToken: "test-only" });
  const options = { signal, idempotencyKey: crypto.randomUUID() };
  try {
    const created: CreateTaskResponse = await client.submitTask(spec, options);
    const page = await client.listTasks({ state: created.state, limit: 2, signal });
    if (page.next_cursor !== null) await client.listTasks({ cursor: page.next_cursor });
    const task: TaskResource = await client.getTask(created.id, { signal });
    for await (const snapshot of client.streamTaskEvents(task.id, { signal })) {
      const state: TaskState = snapshot.status.state;
      if (state === "suspended_llm") await client.cancelTask(snapshot.id, { signal });
    }
    const log: string = await client.getTaskLog(task.id, "stdout", { signal });
    return log;
  } catch (error) {
    if (error instanceof HocketError && error.status === 409) return error.problem?.code;
    throw error;
  }
}

const client = new HocketClient();
// @ts-expect-error TaskSpec requires all six wire fields.
client.submitTask({ repo: "." });
// @ts-expect-error Cursors are opaque strings.
client.listTasks({ cursor: 0 });
// @ts-expect-error Only stdout, stderr and llm are log streams.
client.getTaskLog("id", "debug");
