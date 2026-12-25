# Architecture

One process, no database: `hocketd` (axum) on top of the scheduler in
`hocket-core`. This page follows a task from `POST /v1/tasks` to a terminal
state and describes the pieces that make it schedulable. Wire formats are in
[Reference](reference.md); what each piece costs is in
[Benchmarks](benchmarks.md).

## Overview

```
     POST /v1/tasks       GET /v1/tasks/{id}     GET /metrics
         |                        |                    |
 +-------v------------------------v--------------------v---------+
 |  hocketd  (axum, 127.0.0.1:8787, no auth, no database)        |
 +------------------------------+-------------------------------+
                                |
 +------------------------------v-------------------------------+
 |  TaskScheduler                                               |
 |    admission loop  ->  task future  ->  state machine         |
 +------+---------------+---------------+---------------+-------+
        |               |               |               |
 ResourceLedger    Singleflight   WorktreeBackend  CommandExecutor
 cpu + io + llm    in-flight      gix | git-cli     tokio process,
 FIFO semaphores   dedup          | plain         own process group
        |                              |                   |
 LlmQuotaManager              (linked worktree)     IsolationBackend
 per provider FIFO                                    noop | cgroup
```

## Task lifecycle

1. `POST /v1/tasks` validates the spec synchronously (empty repo, empty or
   option-like `base_ref`, unknown provider), stores the task as `Admitted` and
   queues it.
2. The admission loop pops FIFO, waits for a free CPU + I/O pair, then spawns
   the task future.
3. `Provisioning`: create the worktree and the output directory.
4. `Running`: run each command through `CommandPolicy`, singleflight and the
   executor. A non-zero exit or a timeout fails the task.
5. LLM step (`llm_wait_ms > 0`): move to `SuspendedLlm` and drop the CPU and
   I/O leases in one snapshot, acquire an LLM stream lease (FIFO), wait the
   simulated latency, call the client under `llm_timeout`, release the stream,
   write `llm.txt` while holding no lease at all, then re-acquire CPU and I/O
   and move back to `Running`. A call that outlives `llm_timeout` is cancelled
   and fails the task with `LlmTimeout`, freeing the stream.
6. `Completed`: remove the worktree unless `keep_worktree`, release leases, bump
   metrics. `Failed`: release every lease and record the error; the worktree is
   kept for post-mortem. `Cancelled`: reachable from any non-terminal state via
   `POST /v1/tasks/{id}/cancel`; pending tasks are unqueued, in-flight tasks are
   aborted and awaited, and the worktree is cleaned unless `keep_worktree`.

Teardown runs while the task still holds its compute leases, so a slow worktree
removal is visible as a `Running` task that occupies its slots.

## LLM step

The scheduler owns the simulated model latency: `llm_wait_ms` is applied while
the task holds its stream lease, before `LlmClient::complete` is called, so no
client implements the wait itself. The call is bounded by
`SchedulerConfig::llm_timeout` (daemon flag `--llm-timeout-ms`); when it
elapses the call future is dropped, the task fails with `LlmTimeout` and the
stream goes back to the ledger, so a hung client cannot hold a stream forever.

The stream lease is released before `llm.txt` is written, so no lease at all is
held during file I/O. Every state change is published together with the lease
summary in a single `TaskStore` snapshot, so a reader of the API or
`/metrics` never sees a state that disagrees with the leases: a suspended task
holds no compute slot, a terminal task holds nothing, and a stream lease only
exists inside the LLM step.

## Ledger

`ResourceLedger` owns two FIFO semaphores (CPU, I/O) and the per-provider
`LlmQuotaManager`. Every acquire returns an RAII `Lease`; dropping it releases
the slot. A released slot is handed directly to the oldest waiter, so queueing
is FIFO and cancellation safe: a waiter that disappears before it turns its
grant into a lease passes the grant on instead of leaking it. `try_acquire`
fails while waiters exist, which keeps the queue honest.

## Singleflight

The key is `hash(argv + cwd + worktree_state_hash)`, where the state hash is the
output of `git rev-parse HEAD` plus `git status --porcelain`; if either git call
fails the key degrades to `hash(argv + cwd)`. Only in-flight calls are
de-duplicated. A joiner shares the leader's result and persists it into its own
output directory, so per-task output stays complete.

Because the key contains the cwd, two tasks de-duplicate only when they share a
workspace path. Per-task worktrees differ by construction, so cross-task
de-duplication needs a shared workspace; the integration test drives exactly
that.

A join also needs the state hash to tell two calls apart when their workspace
differs, and that hash costs a git spawn or two per command — more than a
trivial command itself. A worktree whose directory is named after the task id
cannot be handed to a second task (ids are UUIDs), so nothing can join it and
the scheduler skips the hash: its key is `hash(argv + cwd)`. Only a workspace
that is not named after the task pays for the state hash on every command.
See [Benchmarks](benchmarks.md) for what the key costs.

## Pluggable backends

| Trait | Implementations |
| --- | --- |
| `WorktreeBackend` | `GixBackend` (gix 0.91, feature `worktree-mutation`, preferred), `GitCliBackend` (fallback), `PlainWorktreeBackend` (test double), `FallbackWorktreeBackend` (gix, then git CLI) |
| `CommandExecutor` | `TokioCommandExecutor`: a command with no shell syntax is exec'd directly as argv, anything else runs through `sh -c`; own process group, group kill on timeout, output appended to `stdout.log` / `stderr.log` |
| `IsolationBackend` | `NoopBackend` (default) and a `cgroup` feature skeleton |
| `LlmClient` | `MockLlmClient` returns a canned completion (`with_latency` models a slow client); the simulated `llm_wait_ms` is applied by the scheduler; a real HTTP client exists only as the `http-llm` feature skeleton and sends nothing |
| `CommandPolicy` | `AllowAllPolicy` by default; the seam for a `brush-parser` based policy |

## State machine

```
  Admitted --> Provisioning --> Running --> Completed
     |             |            |   ^
     |             |            |   | resume: re-acquire cpu + io
     |             |            v   |
     |             |        SuspendedLlm
     |             |            |
     +-------------+------------+--> Failed

  Running --> SuspendedTool --> Running        (reserved, see limitations)

  Any non-terminal state --> Cancelled
```

| From | To |
| --- | --- |
| `Admitted` | `Provisioning`, `Cancelled`, `Failed` |
| `Provisioning` | `Running`, `Cancelled`, `Failed` |
| `Running` | `SuspendedLlm`, `SuspendedTool`, `Completed`, `Cancelled`, `Failed` |
| `SuspendedLlm` | `Running`, `Cancelled`, `Failed` |
| `SuspendedTool` | `Running`, `Cancelled`, `Failed` |

`Completed`, `Failed` and `Cancelled` are terminal. Anything else is rejected
with `InvalidTransition`.

Back to the [README](../README.md).
