# Known limitations and roadmap

Hocket is an MVP: runnable, tested and deliberately small. This page lists what
it does not do yet, and the order the benchmarks and the code point at next.

## Known limitations

- **No isolation by default.** `NoopBackend` is the default; the `cgroup`
  feature is a skeleton (create the cgroup, attach the pid, kill via
  `cgroup.kill`) and namespaces, Landlock and seccomp are not implemented.
- **No auth, no multi-tenancy, no billing, no database.** The task store is
  in-memory, so tasks are lost when the daemon restarts. Commands run as the
  daemon user with its full privileges, so keep the listener on localhost.
- **Not an LLM gateway.** Hocket owns quotas and the suspend window; it never
  proxies model traffic. `http-llm` is a skeleton that sends no request.
- **Prompt synthesis.** `TaskSpec` has no prompt field, so the scheduler builds a
  deterministic prompt from the task id and its commands.
- **No shell parsing.** A command with no shell syntax is exec'd directly as
  argv and everything else runs through `sh -c`; `CommandPolicy` allows
  everything until a parser is plugged in.
- **Singleflight has no TTL** and a shared workspace pays two git spawns per
  command for its key (see [Benchmarks](benchmarks.md)). Only in-flight calls are
  de-duplicated, and cross-task de-duplication requires a shared workspace path.
- **`SuspendedTool` is reserved.** No pipeline step enters it, so `resume`
  returns `501` for a `SuspendedTool` task (`409` for other states) and nothing
  is released.
- **Output capture is capped** at 1 MiB per stream; longer output is truncated
  and flagged in `CommandResult::output_truncated`.
- **A failed task keeps its worktree** for post-mortem; there is no reaper.
- **Worktree removal uses `Force::DiscardChanges`**, so a successful task with
  `keep_worktree = false` deletes whatever its commands wrote.
- **Repository resolution is asynchronous.** `POST /v1/tasks` rejects an empty
  repo, empty/option-like `base_ref` and unknown providers synchronously, but a
  missing repository or unresolvable revision fails when the worktree is
  created and shows up in the task status.
- **Idempotency is in-memory.** The `Idempotency-Key` table lives in the daemon
  process and is lost on restart, like the task store.
- **MCP is a stateless tools subset.** `/mcp` implements initialize, ping,
  tools/list and tools/call over JSON-RPC 2.0; resources, prompts and
  server-initiated SSE streams are not implemented.

## Roadmap

Not committed work, in the order the benchmarks and the code point at:

1. Add a TTL to singleflight, and read the state hash in process (gix) instead
   of spawning git for a shared workspace.
2. Real isolation behind `IsolationBackend`: cgroup v2 limits, then namespaces.
3. A `prompt` field on `TaskSpec` and a real `LlmClient` behind `http-llm`.
4. `SuspendedTool` with a working `resume`, for tool approvals and human input.
5. Durable task state, so a daemon restart does not lose the queue.
6. A `CommandPolicy` backed by a real shell parser.

Back to the [README](../README.md).
