# Architecture

The axum daemon `hocketd` and the scheduler in `hocket-core` share one
process. This page follows a task from `POST /v1/tasks` to a terminal
state and describes the pieces that make it schedulable. Wire formats are in
[Reference](reference.md); what each piece costs is in
[Benchmarks](benchmarks.md).

## Overview

```
     POST /v1/tasks       GET /v1/tasks/{id}     GET /metrics
         |                        |                    |
 +-------v------------------------v--------------------v---------+
 |  hocketd  (axum, 127.0.0.1:8787, no auth)                     |
 +------------------------------+-------------------------------+
                                |
 +------------------------------v-------------------------------+
 |  TaskScheduler  (memory or local SQLite)                      |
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

1. `POST /v1/tasks` checks the spec and any active LLM provider. Git backends
   verify the repository and resolve `base_ref` to a commit before the task
   enters the queue. This runs on a blocking thread outside the scheduler and
   idempotency locks. The scheduler rechecks the key and the shutdown flag
   before storing the task as `Admitted` and queueing it.
2. The admission loop keeps tasks in FIFO order until a CPU + I/O pair is
   available. It removes the head and registers its worker under one lock,
   so cancellation can always find the task.
3. `Provisioning`: recheck the repository root, resolve the revision again,
   and create the worktree and output directory. The Git CLI backend uses
   the same explicit Git directory for revision lookup, checkout and rollback
   so a disappearing nested repository cannot redirect a task to its parent.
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
   `POST /v1/tasks/{id}/cancel`, shutdown or a task deadline.

## Durable admission and recovery

With [`--database`](reference.md#durable-tasks) the scheduler owns one SQLite
connection in exclusive locking mode, WAL journal mode and FULL synchronous
mode. A task row records acceptance. Its initial snapshot contains the
immutable decoded spec, ID, timestamps and `Admitted` state. The same INSERT
stores the absolute deadline and optional key with a uniqueness constraint on
`(scope, retry_key)`. Retries compare every decoded field including the exact
repository spelling. The scheduler rebuilds the retry index from those rows.

HTTP and MCP run validation and admission on blocking threads. The scheduler
serializes the final key check, commit and publication. It reserves admission
under the lifecycle lock, releases that lock for the transaction and only
then publishes to the registry and FIFO. Shutdown waits for a reserved
admission. Client disconnects cannot interrupt publication. A future queue
limit (#6) belongs at that reservation point after replay lookup, with the
reservation released on rollback.

Each worker commits `Provisioning` before creating a checkout and commits
`Running` before commands. It checkpoints suspension, resumption and terminal
states before publishing them. No connection or queue lock spans execution,
model calls or cleanup. Database writes run outside Tokio runtime threads.
Lease-only updates and SSE events are transient.

The daemon checks the worktree and output roots before binding. On a blocking
thread, `TaskScheduler::start_durable` checks the roots before opening the
database so an invalid layout cannot change accepted work during recovery.
New submissions check the roots outside the queue lock.

Startup reads rows in insertion order and commits reconciliation in one
transaction before starting the loop. Unexpired, pristine `Admitted` rows
rejoin the FIFO with the remaining original budget. Expired ones become
`Cancelled`. Provisioning checks the current provider and source again.
A crash between commit and HTTP response can therefore leave a valid
accepted task. Retry with the original key to find it.

## Worktree cleanup

Each backend locks `.hocket-owners/<task-id>` under the worktree root while
creating or removing a task directory. The lock covers rollback even if Git
deletes the checkout before reporting an error. A failed add only reconciles
the attempted destination. On Unix, gix backends lock the common Git directory
while preparing a registration so another task cannot read a partially written
link. On other platforms this coordination is process-local. The backends
release this lock before checking out files.

The file retains a random ID after creation. Hocket writes the same ID to
`.hocket-owner` in the linked worktree's private Git directory, or inside the
task directory for the plain backend. Removal checks both IDs and, for Git,
the links in both directions. This also works after a daemon restart. If a
worktree was created before these markers existed, or its metadata is missing
or inconsistent, Hocket leaves it for manual inspection and cleanup.

## Command execution

The scheduler passes the task id to the executor as the isolation scope.
One command timeout covers waiting for the process and reading both output
streams. A background process can keep a pipe open after the shell exits.
At the deadline the executor closes both readers, kills the process group
and reaps the direct child. It saves the output captured up to that point
and reports a timeout. A process that starts a new session can escape the
group, but its open pipes cannot delay completion.

## Cancellation and shutdown

A queued cancellation removes the task immediately. For an in-flight task,
the worker stops the command group or drops the LLM wait, releases any stream
and removes the worktree unless `keep_worktree` is true. The output directory
is retained. The worker finishes any blocking worktree creation or removal
already in progress, even if the caller disconnects. Compute leases held
during teardown are released before the terminal event.

The optional `SchedulerConfig::task_timeout` starts at submission and includes
queueing. After a restart, recovered tasks keep their original deadlines,
including no deadline. A new timeout applies only to new submissions. While
waiting for slots, the scheduler wakes at the earliest pending deadline and
rechecks it on each admission. It cancels expired tasks anywhere in the queue
and dispatches the remaining tasks in FIFO order. Expiry sets `status.error`
to `task deadline exceeded`. Cleanup can extend past the deadline.

On Ctrl-C or SIGTERM the daemon closes admission, cancels queued tasks and
signals all workers before draining HTTP connections. This lets open event
streams send their final snapshots and close. Shutdown waits for the workers
to finish, including when the server returns an error.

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

Only in-flight commands with the same key share a result. Each joiner saves
the leader's output in its own output directory.

The key includes the command and working directory. A worktree named after
the task's UUID belongs to that task alone, so the scheduler skips the state
check and uses `hash(argv + cwd)`.

For a shared workspace, the scheduler uses `gix` on a blocking thread to
discover the repository and read its state before each command. The key
includes the HEAD commit and the paths and status of staged, unstaged and
untracked changes. The scheduler sorts the hashes of these entries because
`gix` can report them in any order. A plain directory, an unborn HEAD or a
failed status scan falls back to `hash(argv + cwd)`.
See [Benchmarks](benchmarks.md) for what the key costs.

## Pluggable backends

| Trait | Implementations |
| --- | --- |
| `WorktreeBackend` | `GixBackend` (gix 0.91, feature `worktree-mutation`, preferred), `GitCliBackend` (fallback), `PlainWorktreeBackend` (test double), `FallbackWorktreeBackend` (gix, then git CLI) |
| `CommandExecutor` | `TokioCommandExecutor`: a command with no shell syntax is exec'd directly as argv, anything else runs through `sh -c`; own process group, group kill on timeout or cancellation, output appended to `stdout.log` / `stderr.log` |
| `IsolationBackend` | `NoopBackend` (default) and experimental `cgroup` process tracking [without resource limits or task cleanup](limitations.md#known-limitations) |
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
