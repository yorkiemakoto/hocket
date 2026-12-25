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
- [Comparison](#comparison)
- [Testing](#testing)
- [CI](#ci)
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
curl -s -X POST localhost:8787/v1/tasks -H 'content-type: application/json' -d '{
  "repo": "/path/to/repo",
  "base_ref": "HEAD",
  "commands": ["echo hello"],
  "llm_provider": "mock",
  "llm_wait_ms": 500,
  "keep_worktree": false
}'
curl -s localhost:8787/openapi.json
```

`POST /v1/tasks` returns `202 Accepted` with a `Location` header and
`{"id", "state"}`; send an `Idempotency-Key` header to make retries safe. The
machine-readable contract lives in [`openapi.json`](openapi.json), served by the
daemon at `/openapi.json`.

A task with `llm_wait_ms: 0` skips the LLM step entirely: no suspension, no
stream quota. Outputs land in `<outputs-root>/<task-id>/`:

```
stdout.log   one section per command, with exit code and duration
stderr.log   the same sections for standard error
llm.txt      the model response, when the task took an LLM step
```

## How it works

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

### Task lifecycle

1. `POST /v1/tasks` validates the spec synchronously (empty repo, empty or
   option-like `base_ref`, unknown provider), stores the task as `Admitted` and
   queues it.
2. The admission loop pops FIFO, waits for a free CPU + I/O pair, then spawns
   the task future.
3. `Provisioning`: create the worktree and the output directory.
4. `Running`: run each command through `CommandPolicy`, singleflight and the
   executor. A non-zero exit or a timeout fails the task.
5. LLM step (`llm_wait_ms > 0`): move to `SuspendedLlm`, drop the CPU and I/O
   leases, acquire an LLM stream lease (FIFO), call the client, release the
   stream, re-acquire CPU and I/O, move back to `Running`.
6. `Completed`: remove the worktree unless `keep_worktree`, release leases, bump
   metrics. `Failed`: release every lease and record the error; the worktree is
   kept for post-mortem. `Cancelled`: reachable from any non-terminal state via
   `POST /v1/tasks/{id}/cancel`; pending tasks are unqueued, in-flight tasks are
   aborted and awaited, and the worktree is cleaned unless `keep_worktree`.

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

## Reference

### HTTP API

The v1 API is described by [`openapi.json`](openapi.json) (OpenAPI 3.1) and
served at `GET /openapi.json`.

| Method | Path | Result |
| --- | --- | --- |
| `POST` | `/v1/tasks` | `202` with `Location` header and `{"id", "state"}`; `400` for an invalid spec; `409` on an idempotency-key conflict |
| `GET` | `/v1/tasks` | `200` with `{"items": [TaskResource], "next_cursor": ...}`; `state`, `limit` (1-200, default 50) and `cursor` query parameters |
| `GET` | `/v1/tasks/{id}` | `200` with the task resource; `404` when unknown |
| `POST` | `/v1/tasks/{id}/cancel` | `200` with the cancelled task resource; `409` when terminal; `404` when unknown |
| `POST` | `/v1/tasks/{id}/resume` | reserved: `501` for `SuspendedTool`, `409` for other states, `404` when unknown |
| `GET` | `/v1/tasks/{id}/events` | `200` `text/event-stream` of `event: task` snapshots ending at the terminal state |
| `GET` | `/v1/tasks/{id}/logs/{stream}` | `200` `text/plain` for `stdout`, `stderr` or `llm`; `404` when not available |
| `GET` | `/v1/healthz` | `200` with `{"status": "ok"}` |
| `GET` | `/metrics` | `200` with the metrics snapshot |
| `GET` | `/openapi.json` | `200` with this OpenAPI document |
| `POST` | `/mcp` | stateless MCP JSON-RPC endpoint when `--enable-mcp` is set |

`POST /v1/tasks` accepts an optional `Idempotency-Key` header (up to 255
bytes): replaying the same key with the same body returns the original task id
and state; reusing it with a different body returns `409`.

Errors are RFC 9457 problem details with
`content-type: application/problem+json`:

```json
{
  "type": "https://hocket.dev/problems/unknown_provider",
  "title": "Bad Request",
  "status": 400,
  "detail": "no llm stream quota configured for provider nope",
  "instance": "/v1/tasks",
  "code": "unknown_provider"
}
```

`UnknownTask` maps to `404`, `Conflict` and `NotCancellable` to `409`,
`UnknownProvider`, `InvalidSpec` and `Policy` to `400`, `Unsupported` to `501`,
and worktree/internal errors to `500`. Malformed JSON, invalid query strings,
unknown routes and wrong methods also return problem details.

A task resource separates immutable `spec` from mutable `status`; host-local
paths are not exposed. Logs are read through the logs endpoint.

```json
{
  "id": "0f0c...",
  "spec": { "repo": "/path/to/repo", "base_ref": "HEAD", "commands": ["echo hello"],
            "llm_provider": "mock", "llm_wait_ms": 500, "keep_worktree": false },
  "status": {
    "state": "suspended_llm",
    "leases": { "cpu": false, "io": false, "llm_streams": ["mock"] },
    "created_at": "2026-12-25T13:24:53.844Z",
    "updated_at": "2026-12-25T13:24:54.001Z",
    "error": null
  }
}
```

### MCP

`--enable-mcp` mounts a stateless Model Context Protocol endpoint at `POST /mcp`
(Streamable HTTP, JSON-RPC 2.0 responses, no server-initiated SSE stream). It is
disabled by default; without the flag `/mcp` is a normal `404` problem.

Supported methods: `initialize`, `ping`, `tools/list`, `tools/call` and
notifications (`notifications/initialized` returns `202 Accepted`). Tools:
`hocket_submit_task`, `hocket_get_task`, `hocket_list_tasks`,
`hocket_cancel_task`, `hocket_get_task_logs` and `hocket_get_metrics`. Tool
execution errors are returned as MCP tool content with `isError: true` and a
problem-details JSON payload; malformed JSON-RPC requests use standard JSON-RPC
error codes.

### Metrics

`GET /metrics` returns `active_tasks` (everything not completed, failed or
cancelled, so it includes suspended and queued tasks), `suspended_tasks`,
`queued_tasks`, `cpu_slots_used` / `cpu_slots_total`, `io_slots_used` /
`io_slots_total`, `llm_streams_used` / `llm_streams_total`,
`llm_queue_waiters`, `llm_providers` (per provider `used`, `max`, `waiters`),
`singleflight_hits`, `singleflight_misses`, `commands_executed`,
`llm_queue_waits`, `tasks_completed`, `tasks_failed` and `tasks_cancelled`.

### CLI

`hocket [--server URL] <command>`, default server `http://127.0.0.1:8787`.

| Command | Purpose |
| --- | --- |
| `submit` | `--repo` (required, canonicalized locally), `--base` (default `HEAD`), `--command` (repeatable, in order), `--llm-provider` (default `mock`), `--llm-wait-ms` (default `0`), `--keep-worktree`, `--idempotency-key`, `--wait` |
| `status <id>` | Print the task resource |
| `list` | `--state`, `--limit` (default 50), `--cursor` |
| `cancel <id>` | Cancel a queued or running task |
| `metrics` | Print the metrics snapshot |
| `resume <id>` | Reserved for `SuspendedTool` (currently returns `501`) |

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
| `--enable-mcp` | off | Mount the stateless MCP endpoint at `/mcp` |

`--cpu-slots`, `--io-slots`, `--command-timeout-ms` must be at least 1 and
`--llm-provider` names must be non-empty, unique and have a positive count.
Logging follows `RUST_LOG` through `tracing_subscriber`. `Ctrl-C` and `SIGTERM`
stop admission, abort in-flight tasks and release every lease.

### Crates

| Path | Contents |
| --- | --- |
| `crates/hocket-core` | domain model, state machine, ledger, scheduler, worktree, exec, llm, singleflight, metrics, error |
| `crates/hocketd` | axum daemon (library plus binary) |
| `crates/hocket-cli` | the `hocket` binary |
| `crates/hocket-bench` | the benchmark suite behind [Benchmarks](#benchmarks) |
| `crates/hocket-tests` | harness package that owns the integration test targets |
| `tests/` | integration tests, wired into `hocket-tests` |
| `scripts/` | `bench-tools.sh` and the three measurement drivers behind [Comparison](#comparison) |

## Benchmarks

`crates/hocket-bench` takes the objects Pydantic Monty documents on its
get-started page (new sandbox, an agent run of ten commands, suspend and resume,
strict resource limits, thousands of workers) and re-measures them on Hocket's
own dimensions: latency distributions instead of means, throughput, an A/B
against holding a slot while waiting, invariants under load, FIFO admission,
footprint per suspended task, and de-duplication.

```bash
cargo run -p hocket-bench --release              # full run, about 41 s
cargo run -p hocket-bench --release -- --quick   # about 28 s
cargo run -p hocket-bench --release -- --only suspend
```

Scenarios: `start`, `run`, `suspend`, `limits`, `dedup`, `footprint`,
`compare`. The `compare` scenario also measures a local container runtime when
one is available (`HOCKET_BENCH_IMAGE` chooses the image), and OSS Monty,
CPython on WASI/wasmtime and Pyodide once `scripts/bench-tools.sh` has installed
them. That script puts a standalone CPython, `pydantic-monty`, `wasmtime`, a
CPython WASI build and the Pyodide npm package into `target/bench-tools/`
(gitignored) and touches nothing outside the repository. `HOCKET_BENCH_TOOLS`,
`HOCKET_BENCH_SCRIPTS` and `HOCKET_BENCH_NODE` override where the suite looks
for them.

Measured on macOS 27.0 aarch64, 12 logical cores, git 2.54.0, release build, one
run. Numbers are machine specific; re-run the suite on yours.

| Scenario | Result |
| --- | --- |
| New task, gix worktree | 26.9 ms p50 end to end (create 1.4 ms, remove 0.7 ms) |
| New task, git CLI worktree | 58.0 ms p50 end to end (create 23.6 ms, remove 9.8 ms) |
| New task, plain directory | 14.0 ms p50 end to end (create 0.05 ms) |
| One command (`sh -c true`) | 3.2 ms p50, 3.9 ms p95 |
| Singleflight key, git worktree | 18.9 ms p50, 20.9 ms p95 |
| Singleflight key, no git | 8.0 ms p50 (two failed spawns, then the fallback key) |
| Suspend + resume cycle | 0.2 µs p50, 97.7 µs max |
| 32 tasks, 200 ms model wait, 2 CPU slots | 207 ms suspending vs 4001 ms holding the slot: **19.35x** |
| 8 tasks, same workload | 207 ms vs 962 ms: 4.65x |
| 96 tasks, 4 CPU and 2 I/O slots | 66.0 tasks/s, p50 674 ms, p95 1381 ms, peak 3/4 CPU and 2/2 I/O, no leaked lease, FIFO admission |
| 8 identical commands, shared workspace | 1 execution, 7 joins (88% hit ratio) |
| 8 identical commands, separate worktrees | 8 executions, 0 joins |
| 256 tasks suspended at once | 0 CPU and 0 I/O slots held, 3.6 KiB resident memory per task, 128 tasks per CPU slot |

Three things the numbers say:

- **Suspending is the whole point.** With 2 CPU slots and a 200 ms model wait,
  32 tasks finish in 207 ms because the slots are only held while a task works.
  Pinning a slot for the task's lifetime costs 4001 ms. The gap grows with the
  number of waiting tasks, not with the work.
- **The de-duplication key costs more than a cheap command.** Computing it
  spawns `git rev-parse` and `git status` per command: 18.9 ms against 3.2 ms
  for `sh -c true`, a 5.9x overhead. Session reuse wins 1.03x on plain worktrees
  and 1.53x on gix worktrees for ten trivial commands, and the gix figure moves
  with worktree creation cost from run to run. Caching the state hash per
  worktree is the first optimisation the benchmark points at.
- **Bookkeeping, not git, dominates task start.** A gix worktree is created in
  1.4 ms, yet a full task takes 26.9 ms; the rest is the per-command key, the
  process spawn and output persistence.

## Comparison

`hocket-bench --only compare` puts Hocket next to the other ways of running
agent code. Hocket is a task kernel, not a code sandbox: it runs commands with
the privileges of the daemon user on the host filesystem, so these rows compare
start latency, agent-run latency, suspend cost and density, not containment.

### Measured on this host

| Option | New workspace | Ten commands | Suspend + resume | Per waiting worker |
| --- | --- | --- | --- | --- |
| OSS Monty 1.7.0, pool open, back to back | 0.07 ms | 1.5 ms | 0.12 ms | 1 worker, 6.2 MiB RSS |
| OSS Monty 1.7.0, pool idle 1 s | 0.71 ms | 1.5 ms | 0.12 ms | 1 worker, 6.2 MiB RSS |
| OSS Monty 1.7.0, new pool | 4.1 ms | 1.5 ms | 0.12 ms | 1 worker, 6.2 MiB RSS |
| WASI, wasmtime 48.0.0, CPython 3.15.3 on WASI | 14.9 ms | 156 ms | n/a | none: 1 instance per command |
| `python3` subprocess, no isolation | 15.4 ms | 154 ms (10 x p50) | n/a | 1 process |
| Hocket, plain workspace | 16.0 ms | 139 ms | 0.1 µs | 1 worktree dir, RSS in noise |
| Hocket, gix worktree | 31.0 ms | 233 ms | 0.1 µs | 1 worktree dir, RSS in noise |
| podman 6.2.1 (`nginx:alpine`) | 153 ms | 976 ms | not measured | 1 container per sandbox |
| Pyodide 0.28.2 on Node v26.13.1 | 585 ms | 3.6 ms | n/a | 1 Node process, 220 MiB RSS |

A Hocket workspace is one task with a single trivial command, and ten commands is
one task that keeps its workspace. The container row is `podman run --rm <image>
/bin/true` plus ten `podman exec` calls against a running container, on an
applehv VM: the same shape as Monty's Docker row, and it lands in the same range
(153 ms here against their 195 ms).

Rows are ordered by new-workspace latency, cheapest first. The competitor rows
follow Monty's definitions, so they can be read against the published table
below: new workspace is one fresh sandbox plus one trivial command, and ten
commands is ten commands against a sandbox that already exists. Hocket's own ten
commands includes creating its workspace, so it is not the same shape. Their
resident figures are whole-process RSS, shared pages included, which is not
comparable with Hocket's process delta.

How the competitor rows were measured:

- **OSS Monty** (all three rows): `pool.checkout()` plus `feed_run('1 + 1')`; the
  idle row sleeps one second before each checkout and the new pool row creates
  `Monty()` first; ten commands is ten `feed_run` calls on one session; suspend
  plus resume is `session.dump()` plus `load_session()` on a fresh session
  (0.05 ms dump + 0.07 ms restore, 1024 B state).
- **WASI / wasmtime**: `python.wasm` precompiled to `.cwasm`, then one instance
  per command: deserialize 1.1 ms, instantiate 0.1 ms, run 15.1 ms, teardown
  37.7 ms (not counted).
- **Pyodide**: one child process per new sandbox, timed from spawn to exit, which
  loads Pyodide and evaluates `1 + 1`; ten commands is ten evaluations with a
  fresh dict per evaluation. Monty's published row drives Pyodide under Deno
  through `mcp-run-python`, which is a heavier harness.

`scripts/bench-tools.sh` installs everything those three rows need; without it
the suite reports what it could not measure instead of guessing.

### Published by others

Monty's own comparison page, measured 2026-09-03 on an Apple M3 Max unless a row
says otherwise:

| Option | New sandbox | Agent run | Combined |
| --- | --- | --- | --- |
| OSS Monty, pool already open | 0.8 ms | 0.4 ms | 1.2 ms |
| OSS Monty, new pool | 5 ms | 0.4 ms | 5 ms |
| Agent Sandboxes (Logfire), pre-warmed pool | 24 ms | 125 ms | 150 ms |
| WASI / wasmtime, precompiled CPython | 16 ms | 180 ms | 200 ms |
| Docker, running container, `docker exec` | 195 ms | 700 ms | 900 ms |
| Sandboxing service, existing Daytona sandbox | 1500 ms | 400 ms | 1900 ms |
| Pyodide, running Deno sandbox | 2700 ms | 35 ms | 2700 ms |

OSS Monty, WASI / wasmtime and Pyodide are measured on this host as well. The
numbers differ because the versions, the harness and the hardware differ.

Hosted sandbox cold starts, median from the create call to the first command
result over 1,200 starts per provider, measured by Lizard, a competing vendor:
E2B 264 ms, Daytona v0 819 ms, Modal 929 ms, Lizard 228 ms.

### What each option isolates and what it costs

| Option | Isolation boundary | Filesystem and network | Pause and resume | Cost of a waiting worker |
| --- | --- | --- | --- | --- |
| OSS Monty | interpreter sandbox in a worker subprocess | none unless passed in | interpreter dump, kilobytes | about 2 MB per worker |
| Agent Sandboxes (Logfire) | the same sandbox, hosted | hosted volumes | interpreter dump, kilobytes | 20 MiB memory cap per session |
| Docker | kernel namespaces and cgroups, escapes exist | bind mounts, volumes, network policies | CRIU, experimental | one container per sandbox |
| WASI / wasmtime | WebAssembly plus WASI capabilities | preopened directories only | none | one module instance per command |
| Pyodide | browser WASM, not built for server isolation | virtual filesystem | none | one JavaScript runtime process |
| Sandboxing service (Daytona, E2B, Modal) | container or microVM run by the provider | upload and download over the API | microVM memory image, hundreds of MB and ms | provider fleet, billed per execution or compute |
| YOLO Python | none | full host access | none | one process |
| Hocket | none by default, cgroup skeleton only | full host filesystem and network | none: leases are dropped, the worktree stays on disk | one worktree directory and a few KiB of process state |

Read this as a trade, not a ranking. Hocket and YOLO Python are the only rows
that do not contain the code they run, and they are the only rows that start in
about one process spawn. Everything that isolates pays for it in start latency,
in memory per waiting worker, or in both.

### Sources

- Pydantic Monty, [Comparison to Alternatives](https://github.com/pydantic/monty/blob/main/docs/alternatives.md): the vendor's own numbers and methodology.
- Lizard, [Sandbox Cold Start Benchmark: E2B, Daytona, Modal](https://lizard.build/blog/e2b-vs-daytona-vs-modal): measured by a competing vendor, raw CSV published.
- Agentic AI Wiki, [E2B vs Daytona vs Modal vs Northflank](https://menuagentic.com/blogs/e2b-vs-daytona-vs-modal-vs-northflank-sandboxes): burst creation of 0.67 s to 5.06 s, and what the meter does while nothing executes.

All accessed 2026-12-25. Only the first table was measured by this project; the
rest is quoted, on other hardware, with each source's own definitions.

## Testing

```bash
cargo fmt --check
cargo clippy --all-targets -- -D warnings
cargo clippy --all-targets --all-features -- -D warnings
cargo test --all
```

CI runs the same four gates on every push and pull request, on Linux; see
[CI](#ci).

63 tests: 47 unit tests in `hocket-core`, three in `hocketd` and thirteen
integration tests. Integration tests in `tests/`:

| Test | Asserts |
| --- | --- |
| `suspend_releases_cpu_slot` | `cpu_used == 0` and one LLM stream while `SuspendedLlm`; `cpu_used > 0` after resume |
| `llm_quota_queue` | `max_streams = 2` with three tasks: the third queues, then enters after one release |
| `worktree_isolation` | files created in two worktrees are mutually invisible (gix and git CLI) |
| `command_output_persisted` | output is readable through `/v1/tasks/{id}/logs/{stdout,stderr}` and missing logs return a 404 problem |
| `singleflight_dedup` | two tasks with the same (command, cwd) execute once, hits increase |
| `metrics_exposes_suspended_count` | `/metrics` reports `suspended_tasks > 0` |
| `http_api` | v1 submit/query/list, problem details, idempotency replay/conflict, openapi and metrics |
| `api_v1` | list pagination/filtering, SSE events, cancel of a suspended task releases leases |
| `mcp_api` | MCP disabled by default; enabled endpoint handles initialize, tools/list, tools/call and errors |
| `smoke` | the core state machine is reachable and rejects illegal transitions |

The two worktree isolation tests need `git`; without a git binary they print
`SKIPPED` and pass trivially. Every other test runs against test doubles or a
local process, so `cargo test --all` needs no git, no network access and no
privileges.

## CI

Four workflows live in `.github/workflows/`:

| Workflow | Trigger | What it runs |
| --- | --- | --- |
| `ci.yml` | push to `main`, pull requests | `cargo fmt --all --check`, `cargo clippy --all-targets` with and without `--all-features` under `-D warnings`, and `cargo test --all` on Linux |
| `benchmark.yml` | weekly, manual | `hocket-bench` with the competitor toolchains when they install; the report becomes a step summary and an artifact |
| `audit.yml` | push to `main`, pull requests, weekly | `cargo audit` against the RustSec advisory database |
| `checks.yml` | push to `main`, pull requests | `shellcheck` on `scripts/bench-tools.sh`, Python and Node syntax checks, and `scripts/check_readme_links.py` on the README |

Benchmarks never gate a change: a slow machine, or a toolchain that fails to
download, changes the numbers rather than the exit code.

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

1. Cache the worktree state hash per task instead of per command, and add a TTL
   to singleflight.
2. Real isolation behind `IsolationBackend`: cgroup v2 limits, then namespaces.
3. A `prompt` field on `TaskSpec` and a real `LlmClient` behind `http-llm`.
4. `SuspendedTool` with a working `resume`, for tool approvals and human input.
5. Durable task state, so a daemon restart does not lose the queue.
6. A `CommandPolicy` backed by a real shell parser.

## Contributing

Issues and pull requests are welcome. Run the four gates in [Testing](#testing) before opening a pull request;
[CI](#ci) runs them again, plus `cargo audit` and the script and README checks. Keep OS side effects
behind the existing traits so tests stay hermetic, and prefer a small focused
change over a refactor. New behaviour comes with a test: a unit test in
`hocket-core` for kernel logic, an integration test in `tests/` for anything
that crosses the scheduler or the HTTP surface.

## License

Apache-2.0. See [LICENSE](LICENSE).
