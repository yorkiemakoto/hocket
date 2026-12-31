# Architecture

The [`hocketd` daemon](../crates/hocketd/src/main.rs) and the
[`hocket-core` scheduler](../crates/hocket-core/src/scheduler.rs) share
one process. Each task gets a worktree, a record of its state and a
directory for [outputs](reference.md#task-files). Commands run as child
processes on the same host. Keep all callers and code in
[one trust domain](limitations.md#known-limitations).

## Overview

![The CLI and SDKs submit tasks and check status. The FIFO scheduler records state in memory or SQLite, runs commands in a Git worktree and optionally invokes the mock client. Fetch logs over HTTP or through either SDK.](images/architecture.svg)

*The default Git path. The worktree holds the checkout. The output directory
holds command logs and, if the model step runs successfully, `llm.txt`.*

## Task lifecycle

1. **Submit.** `POST /v1/tasks` accepts a [task spec](reference.md#http-api).
   For a new submission the scheduler validates the spec, any active provider
   and the storage roots. Git backends verify the repository and resolve
   `base_ref` on a blocking thread outside the scheduler and retry locks.
   A matching retry returns its original ID. The scheduler serializes new
   submissions, checks [capacity](reference.md#task-limits-and-retention)
   and the shutdown flag, then commits `Admitted` before queueing.
2. **Dispatch.** Queued tasks hold no slots. The first task in line needs
   one CPU and one I/O slot. The scheduler removes it from the queue and
   registers its worker under one lock so cancellation can find it.
3. **Provision.** In `Provisioning` the backend rechecks the repository root,
   resolves the revision again and creates the worktree. Use a commit ID
   to avoid a moving branch. The Git CLI backend uses the same explicit Git
   directory for lookup, checkout and rollback so a disappearing nested
   repository cannot redirect a task to its parent. The scheduler creates
   a separate output directory.
4. **Run.** In `Running` each command goes through `CommandPolicy`,
   [singleflight](#singleflight) and the executor, in order. A nonzero exit
   or command timeout fails the task. A command that blocks on a network
   request still occupies both slots.
5. **Wait if requested.** A positive `llm_wait_ms` adds one [model step](#llm-step)
   after the commands. The worker releases both slots, enters `SuspendedLlm`
   and queues for a provider stream. It keeps the worktree, writes the reply
   after releasing the stream and reacquires both slots to return to `Running`.
   The daemon uses a mock client for every provider name.
6. **Finish.** Success removes the worktree unless `keep_worktree` is set.
   A command or model failure leaves it for inspection. Cancellation can
   come from the API, shutdown or the task deadline. Ordinary workers
   release compute and stream leases before waiting for one of two
   cleanup permits. The worker publishes the terminal state after
   removal so a cleanup failure stays visible to the caller.

![A releases its CPU and I/O slots, B uses them and finishes during A's model wait, then A takes both slots again to resume.](images/slot-reuse.svg)

*Illustration with one CPU slot and one I/O slot. B can finish before A.
The bars show ordering only. [Measure the effect](benchmarks.md#waiting-for-a-model)
or [try it locally](../README.md#quickstart).*

## Sessions and slots

The scheduler sees tasks. Your client owns the session and decides when
the next task is ready. By default four CPU slots and two I/O slots let
two tasks run commands concurrently. Increasing only the CPU limit leaves
the I/O limit in place. The OS still controls CPU time and memory use.

For a model call in the client, save the first task's output, wait for
the reply and submit a new task with the inputs it needs. A fresh checkout
does not inherit edits from the previous task. The
[64-session experiment](repair-sessions.md) carried verified edits across
turns in the client. Its backlog includes client work that has yet to
reach the daemon, so [`queued_tasks`](reference.md#metrics) alone cannot
measure it.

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
admission. Client disconnects cannot interrupt publication.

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
accepted task. Retry with the original key and spec to find it.

Recovery marks interrupted work from `Provisioning` onward as `Failed`
with an unknown outcome. It preserves terminal records. Inspect surviving
processes, checkouts and external effects before starting replacement work.
See [restart behavior](reference.md#durable-tasks).

## Persistent workspaces

A [workspace task](workspaces.md) shares the FIFO queue, leases and event
stream with ordinary submissions. Its input is an immutable revision.
Admission pins that revision and, for a save, reserves the sole writer in
the task transaction. Hocket imports a pinned commit and its tree once per
workspace root. A Git alternate lets each workspace read that base. A
workspace writes only its own objects and revision refs. A task gets a
detached checkout with another private object directory and an index at
the base commit. Commands run in the foreground.

To [fork a reviewed revision](workspaces.md#fork-a-retained-revision),
the daemon reads the selected tree, copies its changes into a new private
object store and checks the resulting Git tree ID. The child gets a new
head and writer. Both workspaces share the immutable base. Neither needs
the other's private history, so either can expire first. A fork needs
no execution slot. The first task in the child still pays for checkout.

On APFS and eligible Linux filesystems a disposable copy of the base
accelerates checkouts through file cloning. Large Linux trees with many
small files can use [direct checkout](workspaces.md#checkout-and-save-costs)
even when reflinks are available. Writers share a verified blob cache and
adjust parallelism between batches as maintenance work starts or finishes.
The base and private Git objects remain authoritative across restarts.

After the foreground group exits successfully, a writer compares the scan
against metadata held outside the task. It rereads changed or uncertain
files, updates affected Git tree paths and syncs the objects and
private ref. Saves and cleanup share two background permits. On Linux
a successful command reserves a permit before handing off its CPU and I/O
slots, keeping that permit through cleanup. This bounds the removal backlog
when [cached checkouts](workspaces.md#checkout-and-save-costs) outpace
disk cleanup. Other hosts can save inline on the worker's slots when both
permits are busy. Readers see only committed revisions. The writer stays
reserved through publication.

The terminal SQLite transaction links the revision to its parent, records
the newly retained blob IDs and bytes, advances the head and releases
the pin and writer. Deleting a workspace drops its private ledger. The
same transaction retires the shared base only when its last user is gone.
A provisional ref alone never makes a revision visible. Recovery discards
unpublished work and never promotes a leftover checkout. It retries
ownership-checked removal for completed tasks. A diff reads retained
objects directly while preventing retirement. Review time holds no leases.

## Worktree cleanup

Each backend locks `.hocket-owners/<task-id>` under the worktree root while
creating or removing a task directory. The lock covers rollback even if Git
deletes the checkout before reporting an error. A failed add only reconciles
the attempted destination. On Unix, both Git backends lock the common Git
directory when registering or removing worktrees. This keeps Hocket tasks
using the same repository from scanning a sibling's partially written links.
On other platforms this coordination is process-local. The gix backend releases
the lock before checking out files. The CLI backend runs a single native
`git worktree add`. While Git is running, Hocket checks for both worktree
links and a readable `commondir` pointing to the source repository. Once
those are in place, Hocket releases the common lock so a `post-checkout`
hook can wait for another task in the same repository. Hocket keeps the
task reservation and takes the common lock again for rollback. Unrelated
repositories and task commands can still run concurrently.

After creation the file retains a random ID and the identity of the directory
Hocket opened. A matching record goes into `.hocket-owner` in the linked
worktree's private Git directory, or inside the plain task directory.
The record uses the device and inode on Unix, the volume and file index on
Windows, and the creation time when available. File numbers can be reused,
and some filesystems can change them across mounts.

Removal keeps a directory handle open while waiting for the repository lock.
It checks the handle, both records and, for Git, the links in both directions.
An ownership mismatch stops fallback. This also protects fresh backends after a
restart. Older records containing only a random ID lack directory identity.
Hocket leaves these and inconsistent checkouts for manual inspection and
cleanup. These checks cannot prevent an external process from changing files
between verification and deletion.

With [task retention](reference.md#task-limits-and-retention) enabled,
output directories get the same ownership checks as plain checkouts.
A single sweep skips workers still finishing a workspace save or removal.
For a missing Git checkout with a remaining reservation it checks the
backlink, both markers and the registration lock before pruning that one
entry. It never runs a repository-wide prune.

The sweep removes artifacts before deleting journal rows and retry keys.
A crash can leave a task record with partial or missing files. Restart
retries collection. A failed identity check leaves the record available
for inspection. Untracked directories and interrupted commands require
manual reconciliation.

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

Watch `status.leases` on the [event stream](reference.md#submit-and-follow-a-task).
Several snapshots can have the same `suspended_llm` state.

| Phase | CPU and I/O | Provider stream |
| --- | --- | --- |
| Waiting in the provider FIFO | Released | Waiting |
| Simulated delay and client call | Released | One |
| Writing `llm.txt` | Released | Released |
| Resume in `running` | One each | Released |
| Ordinary checkout teardown | Released | Released |

The scheduler applies `llm_wait_ms` before `LlmClient::complete`. Only
the call is subject to `--llm-timeout-ms`. On expiry the scheduler drops
the call future, frees the stream and fails the task with `LlmTimeout`.
Use `--task-timeout-ms` to include queueing and the simulated delay.

Each task snapshot pairs the state with its lease summary. [Metrics](reference.md#metrics)
sample the whole scheduler independently. Compare `llm_providers` usage
and waiters with `suspended_tasks` to see whether a stream quota is full.

## Ledger

`ResourceLedger` owns two FIFO semaphores (CPU and I/O) and the per-provider
`LlmQuotaManager`. A lease is a claim on one slot. Dropping the Rust `Lease`
returns that slot to the oldest waiter. If the waiter disappears before
accepting the grant, the next waiter gets it. `try_acquire` fails while
any waiter is queued. Slots control scheduler concurrency. A child process
can still use multiple cores.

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
| `CommandExecutor` | `TokioCommandExecutor` runs simple commands directly and uses `sh -c` for shell syntax. Each process group uses the [task environment](reference.md#command-environment) |
| `IsolationBackend` | `NoopBackend` (default) and experimental `cgroup` process tracking [without resource limits or task cleanup](limitations.md#known-limitations) |
| `LlmClient` | `MockLlmClient` returns a canned response. `with_latency` simulates a slow client. The `http-llm` stub sends no traffic |
| `CommandPolicy` | `AllowAllPolicy` permits every command by default |

## State machine

| From | To |
| --- | --- |
| `Admitted` | `Provisioning`, `Cancelled`, `Failed` |
| `Provisioning` | `Running`, `Cancelled`, `Failed` |
| `Running` | `SuspendedLlm`, `SuspendedTool`, `Completed`, `Cancelled`, `Failed` |
| `SuspendedLlm` | `Running`, `Cancelled`, `Failed` |
| `SuspendedTool` | `Running`, `Cancelled`, `Failed` |

`SuspendedTool` is [reserved](limitations.md#known-limitations). No current
worker enters it. `Completed`, `Failed` and `Cancelled` are terminal.
The state machine rejects any other transition with `InvalidTransition`.

Back to the [README](../README.md).
