# Hocket

**A single-host execution kernel for cloud agents.** One agent task is one
schedulable unit that owns an isolated git worktree, shell execution with
persisted output, singleflight de-duplication of commands, a per-provider LLM
stream quota, and suspend/resume state.

Agents spend most of their wall clock waiting on a model, not on the CPU.
Hocket keeps CPU and I/O quota for the moments a task actually works: when a
task calls a model it moves to `SuspendedLlm`, drops its CPU and I/O leases,
and keeps only its worktree and its LLM stream lease. Another task can use the
freed slots immediately.

> **Status: MVP.** Runnable, tested and deliberately small. It is not a
> production kernel: no authentication, no database, and no container or VM
> isolation by default. See [Known limitations](#known-limitations).

## Contents

- [Why](#why)
- [Quickstart](#quickstart)
- [How it works](#how-it-works)
- [State machine](#state-machine)
- [Reference](#reference)
- [Benchmarks](#benchmarks)
- [Testing](#testing)
- [Known limitations](#known-limitations)
- [Roadmap](#roadmap)
- [Contributing](#contributing)
- [License](#license)

## Why

A container-per-task design reserves CPU, memory and disk for a task's whole
lifetime, including the long, idle wait on a model. On one machine that caps
concurrency at the number of slots, however little work those tasks do.

Hocket inverts the reservation:

- **While a task works** it holds one CPU slot and one I/O slot from a FIFO
  ledger, plus its own linked git worktree.
- **While a task waits on a model** it releases both compute slots, keeps its
  worktree and takes one LLM stream lease from a per-provider quota.
- **While a task waits in the admission queue** it holds nothing at all.

One process, no database, no container runtime: `hocketd` plus the scheduler
in `hocket-core`. Isolation comes from git worktrees, quotas come from a
ledger with RAII leases, and every OS side effect sits behind a trait so the
whole kernel is testable without touching the host.

## Quickstart

Requirements: Rust stable (edition 2021; developed against 1.100) and `git` on
`PATH`.

```bash
cargo build --workspace

# terminal 1: the daemon
cargo run -p hocketd -- \
  --addr 127.0.0.1:8787 \
  --worktrees-root .hocket/worktrees \
  --outputs-root .hocket/outputs \
  --cpu-slots 4 --io-slots 2 --llm-provider mock=2

# terminal 2: submit a task, then inspect it
cargo run -p hocket-cli -- submit \
  --repo /path/to/repo --base HEAD \
  --command "echo hello" \
  --llm-provider mock --llm-wait-ms 500
cargo run -p hocket-cli -- status <id>
cargo run -p hocket-cli -- metrics
```

The same task over HTTP:

```bash
curl -s -X POST localhost:8787/tasks -H 'content-type: application/json' -d '{
  "repo": "/path/to/repo",
  "base_ref": "HEAD",
  "commands": ["echo hello"],
  "llm_provider": "mock",
  "llm_wait_ms": 500,
  "keep_worktree": false
}'
```

A task with `llm_wait_ms: 0` skips the LLM step entirely: no suspension, no
stream quota. Outputs land in `<outputs-root>/<task-id>/`:

```
stdout.log   one section per command, with exit code and duration
stderr.log   the same sections for standard error
llm.txt      the model response, when the task took an LLM step
```

## How it works

```
     POST /tasks          GET /tasks/{id}        GET /metrics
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

### Task lifecycle

1. `POST /tasks` validates the spec, stores the task as `Admitted` and queues it.
2. The admission loop pops FIFO, rejects a task whose provider has no configured
   quota, waits for a free CPU + I/O pair, then spawns the task future.
3. `Provisioning`: create the worktree and the output directory.
4. `Running`: run each command through `CommandPolicy`, singleflight and the
   executor. A non-zero exit or a timeout fails the task.
5. LLM step (`llm_wait_ms > 0`): move to `SuspendedLlm`, drop the CPU and I/O
   leases, acquire an LLM stream lease (FIFO), call the client, release the
   stream, re-acquire CPU and I/O, move back to `Running`.
6. `Completed`: remove the worktree unless `keep_worktree`, release leases, bump
   metrics. `Failed`: release every lease and record the error; the worktree is
   kept for post-mortem.

Teardown runs while the task still holds its compute leases, so a slow worktree
removal is visible as a `Running` task that occupies its slots.

### Ledger

`ResourceLedger` owns two FIFO semaphores (CPU, I/O) and the per-provider
`LlmQuotaManager`. Every acquire returns an RAII `Lease`; dropping it releases
the slot. A released slot is handed directly to the oldest waiter, so queueing
is FIFO and cancellation safe: a waiter that disappears before it turns its
grant into a lease passes the grant on instead of leaking it. `try_acquire`
fails while waiters exist, which keeps the queue honest.

### Singleflight

The key is `hash(argv + cwd + worktree_state_hash)`, where the state hash is the
output of `git rev-parse HEAD` plus `git status --porcelain`; if either git call
fails the key degrades to `hash(argv + cwd)`. Only in-flight calls are
de-duplicated. A joiner shares the leader's result and persists it into its own
output directory, so per-task output stays complete.

Because the key contains the cwd, two tasks de-duplicate only when they share a
workspace path. Per-task worktrees differ by construction, so cross-task
de-duplication needs a shared workspace; the integration test drives exactly
that. See [Benchmarks](#benchmarks) for what the key costs.

### Pluggable backends

| Trait | Implementations |
| --- | --- |
| `WorktreeBackend` | `GixBackend` (gix 0.91, feature `worktree-mutation`, preferred), `GitCliBackend` (fallback), `PlainWorktreeBackend` (test double), `FallbackWorktreeBackend` (gix, then git CLI) |
| `CommandExecutor` | `TokioCommandExecutor`: `sh -c`, own process group, group kill on timeout, output appended to `stdout.log` / `stderr.log` |
| `IsolationBackend` | `NoopBackend` (default) and a `cgroup` feature skeleton |
| `LlmClient` | `MockLlmClient` sleeps `llm_wait_ms` and returns a canned completion; a real HTTP client exists only as the `http-llm` feature skeleton and sends nothing |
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
```

| From | To |
| --- | --- |
| `Admitted` | `Provisioning`, `Failed` |
| `Provisioning` | `Running`, `Failed` |
| `Running` | `SuspendedLlm`, `SuspendedTool`, `Completed`, `Failed` |
| `SuspendedLlm` | `Running`, `Failed` |
| `SuspendedTool` | `Running`, `Failed` |

`Completed` and `Failed` are terminal. Anything else is rejected with
`InvalidTransition`.

## Reference

### HTTP API

| Method | Path | Result |
| --- | --- | --- |
| `POST` | `/tasks` | `201` with `{"id": "..."}`; `400` for an invalid spec |
| `GET` | `/tasks/{id}` | `200` with the task record; `404` when unknown |
| `GET` | `/metrics` | `200` with the metrics snapshot |
| `POST` | `/tasks/{id}/resume` | `202` with `{"id", "state"}` for a `SuspendedTool` task; `409` otherwise; `404` when unknown |

Errors are `{"error": "..."}`. `UnknownTask` maps to `404`, `Conflict` to `409`,
`UnknownProvider`, `Policy`, `InvalidTransition` and `Worktree` to `400`,
everything else to `500`.

A task record:

```json
{
  "id": "0f0c...",
  "spec": { "repo": "/path/to/repo", "base_ref": "HEAD", "commands": ["echo hello"],
            "llm_provider": "mock", "llm_wait_ms": 500, "keep_worktree": false },
  "state": "suspended_llm",
  "worktree_path": "/path/.hocket/worktrees/0f0c...",
  "output_dir": "/path/.hocket/outputs/0f0c...",
  "leases": { "cpu": false, "io": false, "llm_streams": ["mock"] },
  "created_at": 1798205093844,
  "updated_at": 1798205094001,
  "error": null
}
```

### Metrics

`GET /metrics` returns `active_tasks` (everything not completed or failed, so it
includes suspended and queued tasks), `suspended_tasks`, `queued_tasks`,
`cpu_slots_used` / `cpu_slots_total`, `io_slots_used` / `io_slots_total`,
`llm_streams_used` / `llm_streams_total`, `llm_queue_waiters`,
`llm_providers` (per provider `used`, `max`, `waiters`), `singleflight_hits`,
`singleflight_misses`, `commands_executed`, `llm_queue_waits`,
`tasks_completed` and `tasks_failed`.

### CLI

`hocket [--server URL] <command>`, default server `http://127.0.0.1:8787`.

| Command | Purpose |
| --- | --- |
| `submit` | `--repo` (required), `--base` (default `HEAD`), `--command` (repeatable, in order), `--llm-provider` (default `mock`), `--llm-wait-ms` (default `0`), `--keep-worktree` |
| `status <id>` | Print the task record |
| `metrics` | Print the metrics snapshot |
| `resume <id>` | Resume a task waiting in `SuspendedTool` |

### Daemon flags

| Flag | Default | Purpose |
| --- | --- | --- |
| `--addr` | `127.0.0.1:8787` | Listen address |
| `--worktrees-root` | `.hocket/worktrees` | One worktree per task |
| `--outputs-root` | `.hocket/outputs` | One output directory per task |
| `--cpu-slots` | `4` | CPU slots shared by all tasks |
| `--io-slots` | `2` | I/O slots shared by all tasks |
| `--llm-provider NAME=MAX` | `mock=2` when none given | Per provider stream quota, repeatable |
| `--command-timeout-ms` | `120000` | Per command timeout |
| `--worktree-backend` | `auto` | `auto`, `gix`, `git-cli` or `plain` |

Logging follows `RUST_LOG` through `tracing_subscriber`. `Ctrl-C` stops
admission, aborts in-flight tasks and releases every lease.

### Crates

| Path | Contents |
| --- | --- |
| `crates/hocket-core` | domain model, state machine, ledger, scheduler, worktree, exec, llm, singleflight, metrics, error |
| `crates/hocketd` | axum daemon (library plus binary) |
| `crates/hocket-cli` | the `hocket` binary |
| `crates/hocket-bench` | the benchmark suite behind [Benchmarks](#benchmarks) |
| `crates/hocket-tests` | harness package that owns the integration test targets |
| `tests/` | integration tests, wired into `hocket-tests` |

## Benchmarks

`crates/hocket-bench` takes the objects Pydantic Monty documents on its
get-started page (new sandbox, an agent run of ten commands, suspend and resume,
strict resource limits, thousands of workers) and re-measures them on Hocket's
own dimensions: latency distributions instead of means, throughput, an A/B
against holding a slot while waiting, invariants under load, FIFO admission,
footprint per suspended task, and de-duplication.

```bash
cargo run -p hocket-bench --release              # full run, about 13 s
cargo run -p hocket-bench --release -- --quick   # about 6 s
cargo run -p hocket-bench --release -- --only suspend
```

Measured on macOS 27.0 aarch64, 12 logical cores, git 2.54.0, release build, one
run. Numbers are machine specific; re-run the suite on yours.

| Scenario | Result |
| --- | --- |
| New task, gix worktree | 26.0 ms p50 end to end (create 1.4 ms, remove 0.7 ms) |
| New task, git CLI worktree | 58.9 ms p50 end to end (create 24.1 ms, remove 10.1 ms) |
| New task, plain directory | 14.0 ms p50 end to end (create 0.05 ms) |
| One command (`sh -c true`) | 3.4 ms p50, 3.7 ms p95 |
| Singleflight key, git worktree | 18.1 ms p50, 19.3 ms p95 |
| Singleflight key, no git | 8.3 ms p50 (two failed spawns, then the fallback key) |
| Suspend + resume cycle | 0.1 µs p50, 0.8 µs max |
| 32 tasks, 200 ms model wait, 2 CPU slots | 212 ms suspending vs 3958 ms holding the slot: **18.7x** |
| 8 tasks, same workload | 203 ms vs 996 ms: 4.9x |
| 96 tasks, 4 CPU and 2 I/O slots | 71 tasks/s, p50 684 ms, p95 1283 ms, peak 3/4 CPU and 2/2 I/O, no leaked lease, FIFO admission |
| 8 identical commands, shared workspace | 1 execution, 7 joins (88% hit ratio) |
| 8 identical commands, separate worktrees | 8 executions, 0 joins |
| 256 tasks suspended at once | 0 CPU and 0 I/O slots held, 3.6 KiB resident memory per task, 128 tasks per CPU slot |

Three things the numbers say:

- **Suspending is the whole point.** With 2 CPU slots and a 200 ms model wait,
  32 tasks finish in 212 ms because the slots are only held while a task works.
  Pinning a slot for the task's lifetime costs 3958 ms. The gap grows with the
  number of waiting tasks, not with the work.
- **The de-duplication key costs more than a cheap command.** Computing it
  spawns `git rev-parse` and `git status` per command: 18.1 ms against 3.4 ms
  for `sh -c true`, a 5.4x overhead. Session reuse therefore only wins 1.08x on
  plain worktrees and 1.13x on gix worktrees for ten trivial commands. Caching
  the state hash per worktree is the first optimisation the benchmark points at.
- **Bookkeeping, not git, dominates task start.** A gix worktree is created in
  1.4 ms, yet a full task takes 26 ms; the rest is the per-command key, the
  process spawn and output persistence.

## Testing

```bash
cargo fmt --check
cargo clippy --all-targets -- -D warnings
cargo clippy --all-targets --all-features -- -D warnings
cargo test --all
```

53 tests: 43 unit tests in `hocket-core`, one in `hocketd` and nine integration
tests. Integration tests in `tests/`:

| Test | Asserts |
| --- | --- |
| `suspend_releases_cpu_slot` | `cpu_used == 0` and one LLM stream while `SuspendedLlm`; `cpu_used > 0` after resume |
| `llm_quota_queue` | `max_streams = 2` with three tasks: the third queues, then enters after one release |
| `worktree_isolation` | files created in two worktrees are mutually invisible (gix and git CLI) |
| `command_output_persisted` | output lands in `<output_dir>/stdout.log` and the API returns the path |
| `singleflight_dedup` | two tasks with the same (command, cwd) execute once, hits increase |
| `metrics_exposes_suspended_count` | `/metrics` reports `suspended_tasks > 0` |
| `http_api` | submit, query, 404, 409 on resume, 400 on an invalid spec |
| `smoke` | the core state machine is reachable and rejects illegal transitions |

The two worktree isolation tests need `git`; without a git binary they print
`SKIPPED` and pass trivially. Every other test runs against test doubles or a
local process, so `cargo test --all` needs no git, no network access and no
privileges.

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
- **No shell parsing.** Commands run through `sh -c`; `CommandPolicy` allows
  everything until a parser is plugged in.
- **Singleflight has no TTL** and its key costs two git spawns per command (see
  [Benchmarks](#benchmarks)). Only in-flight calls are de-duplicated, and
  cross-task de-duplication requires a shared workspace path.
- **`SuspendedTool` is reserved.** No pipeline step enters it, so `resume` only
  validates the state (`409` otherwise) and nothing is released.
- **Output capture is capped** at 1 MiB per stream; longer output is truncated
  and flagged in `CommandResult::output_truncated`.
- **A failed task keeps its worktree** for post-mortem; there is no reaper.
- **Worktree removal uses `Force::DiscardChanges`**, so a successful task with
  `keep_worktree = false` deletes whatever its commands wrote.
- **Admission is asynchronous.** A task whose provider has no quota is accepted
  by `POST /tasks` and then failed by admission; the error shows up in
  `GET /tasks/{id}`.

## Roadmap

Not committed work, in the order the benchmarks and the code point at:

1. Cache the worktree state hash per task instead of per command, and add a TTL
   to singleflight.
2. Real isolation behind `IsolationBackend`: cgroup v2 limits, then namespaces.
3. A `prompt` field on `TaskSpec` and a real `LlmClient` behind `http-llm`.
4. `SuspendedTool` with a working `resume`, for tool approvals and human input.
5. Durable task state, so a daemon restart does not lose the queue.
6. A `CommandPolicy` backed by a real shell parser.

## Contributing

Issues and pull requests are welcome. There is no CI yet, so run the four gates
in [Testing](#testing) before opening a pull request. Keep OS side effects
behind the existing traits so tests stay hermetic, and prefer a small focused
change over a refactor. New behaviour comes with a test: a unit test in
`hocket-core` for kernel logic, an integration test in `tests/` for anything
that crosses the scheduler or the HTTP surface.

## License

Apache-2.0. See [LICENSE](LICENSE).
