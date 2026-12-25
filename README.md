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
> isolation by default. See [Known limitations](docs/limitations.md).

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

## What that buys

Measured on macOS 27.0 aarch64, 12 logical cores, git 2.54.0, release build,
one run. Numbers are machine specific; re-run the suite on yours.
| Measurement | Result |
| --- | --- |
| 32 tasks, 2 CPU slots, 200 ms model wait | 207 ms suspending vs 4001 ms holding the slot: **19.35x** |
| 256 tasks suspended at once | 0 CPU and 0 I/O slots held, 3.6 KiB resident memory per task, 128 tasks per CPU slot |
| New task, gix worktree | 26.9 ms p50 end to end (create 1.4 ms, remove 0.7 ms) |
Suspending is the whole point: the slots are only held while a task works, so
the gap grows with the number of waiting tasks, not with the work. Full numbers
and method in [Benchmarks](docs/benchmarks.md); Hocket next to Monty, WASI,
Pyodide and containers in [Comparison](docs/comparison.md).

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

## Documentation

| Document | What it covers |
| --- | --- |
| [Architecture](docs/architecture.md) | Daemon and scheduler, task lifecycle, ledger, singleflight, pluggable backends, state machine |
| [Reference](docs/reference.md) | v1 HTTP API and OpenAPI contract, MCP endpoint, metrics snapshot, `hocket` CLI, daemon flags |
| [Benchmarks](docs/benchmarks.md) | How to run the suite and the numbers it produced |
| [Comparison](docs/comparison.md) | Hocket next to Monty, WASI, Pyodide and containers |
| [Known limitations and roadmap](docs/limitations.md) | What the MVP does not do, and what comes next |
| [Contributing](CONTRIBUTING.md) | Workspace layout, build, tests, CI, how to send a change |

## License

Apache-2.0. See [LICENSE](LICENSE).
