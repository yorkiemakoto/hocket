# Known limitations and roadmap

Hocket is an MVP: runnable, tested and deliberately small. This page lists what
it does not do yet, and the order the benchmarks and the code point at next.

## Known limitations

- **No process isolation or resource limits.** The default `NoopBackend` does
  nothing. The optional `cgroup` feature is an experimental process tracking
  backend. It cannot enforce CPU or memory limits. It never enables controllers
  in `cgroup.subtree_control` or sets `cpu.max` or `memory.max`. On a writable
  cgroup v2 mount it prepares the same task directory before each command,
  attaches the child PID after spawn and can signal group members on timeout
  or cancellation. Task completion leaves the directory in place. Operators
  must clean up unused scopes under `/sys/fs/cgroup/hocket/` manually.
  Namespaces, Landlock and seccomp are also unimplemented.
- **No auth, multi-tenancy or billing.** Commands run as the daemon user
  with its full privileges. Keep the listener on localhost in a trusted domain.
- **Not an LLM gateway.** Hocket owns quotas and the suspend window; it never
  proxies model traffic. `http-llm` is a skeleton that sends no request.
- **Prompt synthesis.** `TaskSpec` has no prompt field, so the scheduler builds a
  deterministic prompt from the task id and its commands.
- **No shell parsing.** A command with no shell syntax is exec'd directly as
  argv and everything else runs through `sh -c`; `CommandPolicy` allows
  everything until a parser is plugged in.
- **Singleflight has no TTL.** Only in-flight calls in a shared workspace can
  join. The [state hash](architecture.md#singleflight) tracks HEAD and git
  status, so further edits to an already modified file can leave the key
  unchanged.
- **`SuspendedTool` is reserved.** No pipeline step enters it, so `resume`
  returns `501` for a `SuspendedTool` task (`409` for other states) and nothing
  is released.
- **Output capture is capped** at 1 MiB per stream; longer output is truncated
  and flagged in `CommandResult::output_truncated`.
- **A failed task keeps its worktree** for post-mortem; there is no reaper.
- **Worktree removal uses `Force::DiscardChanges`**, so a successful task with
  `keep_worktree = false` loses changes inside the checkout. Logs remain under
  the [output root](reference.md#daemon-flags).
- **Validation does not pin a revision.** Git backends check the repository
  and resolve `base_ref` at submission. They resolve it again when creating
  the worktree. A branch can move in the meantime, and a repository or ref
  that disappears can still fail the task. Use a commit ID for a fixed revision.
- **Durability is opt-in.** [SQLite storage](reference.md#durable-tasks)
  retains all records on disk and loads the entire history into memory.
  There is no queue bound, disk budget or automatic expiration. Startup cost
  grows with history. Cumulative metric counters reset on restart.
- **External effects can outlive the daemon.** A crash can leave orphaned
  commands or worktrees. Interrupted work needs manual reconciliation.
  Exactly-once external effects, log durability and event replay are outside
  the task transaction.
- **MCP is a stateless tools subset.** `/mcp` implements initialize, ping,
  tools/list and tools/call over JSON-RPC 2.0; resources, prompts and
  server-initiated SSE streams are not implemented.

## Roadmap

Not committed work, in the order the benchmarks and the code point at:

1. Add a TTL to singleflight once workspace changes can invalidate cached results.
2. Real isolation behind `IsolationBackend`: cgroup v2 limits, then namespaces.
3. A `prompt` field on `TaskSpec` and a real `LlmClient` behind `http-llm`.
4. `SuspendedTool` with a working `resume`, for tool approvals and human input.
5. Bound admission and add retention controls for task history, keys and outputs.
6. A `CommandPolicy` backed by a real shell parser.

Back to the [README](../README.md).
