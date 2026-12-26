import { HocketClient } from "./index.js";

const client = new HocketClient();
const run = document.querySelector("#run");
const cancel = document.querySelector("#cancel");
const events = document.querySelector("#events");
const log = document.querySelector("#log");

run.onclick = async () => {
  run.disabled = true;
  events.textContent = "Submitting…";
  log.textContent = "No output yet";
  try {
    const { id } = await client.submitTask({
      repo: await (await fetch("/repo")).json(),
      base_ref: "HEAD",
      commands: ["echo Hello from Hocket 🌍"],
      llm_provider: "mock",
      llm_wait_ms: 2000,
      keep_worktree: false,
    }, { idempotencyKey: crypto.randomUUID() });

    events.textContent = id;
    cancel.disabled = false;
    cancel.onclick = async () => {
      cancel.disabled = true;
      try {
        await client.cancelTask(id);
      } catch (error) {
        events.textContent += "\n" + error.message;
      }
    };

    let state;
    for await (const task of client.streamTaskEvents(id)) {
      if (task.status.state !== state) events.textContent += "\n" + task.status.state;
      state = task.status.state;
      if (task.status.error) events.textContent += "\n" + task.status.error;
    }
    cancel.disabled = true;
    if (state === "completed") log.textContent = await client.getTaskLog(id, "stdout");
  } catch (error) {
    events.textContent += "\n" + error.message;
  } finally {
    cancel.disabled = true;
    run.disabled = false;
  }
};
