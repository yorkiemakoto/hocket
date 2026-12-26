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
> production kernel. It lacks authentication and container or VM isolation
> by default. See [Known limitations](docs/limitations.md).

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

The scheduler in `hocket-core` runs inside `hocketd`. Git worktrees separate
checkouts and a ledger with RAII leases enforces quotas. Task state lives in
memory by default. Enable [SQLite storage](docs/reference.md#durable-tasks)
to retain tasks and retry keys across restarts on a single host.

## What that buys

Measured on a GitHub Actions hosted runner: `ubuntu-26.04` (Ubuntu 26.04.1 LTS)
x86_64, 4 logical cores, git 2.56.1, release build, one full run
([run 51831675354](https://github.com/yorkiemakoto/hocket/actions/runs/51831675354)).
Numbers are machine specific; re-run the suite on yours.

| Measurement | Result |
| --- | --- |
| 32 tasks, 2 CPU slots, 200 ms model wait | 210 ms suspending vs 3249 ms holding the slot: **15.51x** |
| 256 tasks suspended at once | 0 CPU and 0 I/O slots held, 2.9 KiB resident memory per task, 128 tasks per CPU slot |
| New task, gix worktree | 2.6 ms p50 end to end (create 0.9 ms, remove 0.9 ms) |

Suspending is the whole point: the slots are only held while a task works, so
the gap grows with the number of waiting tasks, not with the work. Full numbers
and method in [Benchmarks](docs/benchmarks.md); Hocket next to Monty, WASI,
Pyodide and containers in [Comparison](docs/comparison.md).

## How it compares

Hocket is a task kernel, not a code sandbox: it runs commands with the
privileges of the daemon user on the host filesystem, so these rows compare
start latency, agent-run latency, suspend cost and density, not containment.
Same host and build as the table above.

| Option | New workspace | Ten commands | Suspend + resume | Per waiting worker |
| --- | --- | --- | --- | --- |
| OSS Monty 1.7.0, pool open, back to back | 0.07 ms | 0.49 ms | 0.06 ms | 1 worker, 19.8 MiB RSS |
| OSS Monty 1.7.0, pool idle 1 s | 0.41 ms | 0.49 ms | 0.06 ms | 1 worker, 19.8 MiB RSS |
| OSS Monty 1.7.0, new pool | 1.5 ms | 0.49 ms | 0.06 ms | 1 worker, 19.8 MiB RSS |
| Hocket, plain workspace | 1.7 ms | 6 ms | 0.2 µs | 1 worktree dir, RSS in noise |
| Hocket, gix worktree | 3.9 ms | 7 ms | 0.2 µs | 1 worktree dir, RSS in noise |
| `python3` subprocess, no isolation | 8.4 ms | 84 ms (10 x p50) | n/a | 1 process |
| WASI, wasmtime 48.0.0, CPython 3.15.3 on WASI | 21.3 ms | 204 ms | n/a | none: 1 instance per command |
| podman 5.7.0 (`alpine:latest`) | 82 ms | 830 ms | not measured | 1 container per sandbox |
| Pyodide 0.28.2 on Node v24.24.0 | 987 ms | 5.1 ms | n/a | 1 Node process, 167 MiB RSS |

Read this as a trade, not a ranking. Hocket and a plain `python3` subprocess
are the only rows that do not contain the code they run, and they are the
only rows that start in about one process spawn. Everything that isolates pays
for it in start latency, in memory per waiting worker, or in both. Hocket's ten
commands include creating its workspace, so that column is not the same shape
as the competitor rows.

Method, the numbers published by others and the sources:
[Comparison](docs/comparison.md). `hocket-bench --only compare` reproduces it;
`scripts/bench-tools.sh` installs the competitor toolchains.

## Quickstart

Building requires stable Rust (edition 2021, developed against 1.100), a C
compiler for bundled SQLite and `git` on `PATH`.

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

For restart-safe submissions, add `--database .hocket/tasks.db` on every
daemon start, from the same directory. Use a private local directory and
one daemon per database. After a crash, only unstarted tasks resume.
Check interrupted tasks for external effects before submitting new work.

A task with `llm_wait_ms: 0` skips the LLM step entirely: no suspension, no
stream quota. Outputs land in `<outputs-root>/<task-id>/`:

```
stdout.log   one section per command, with exit code and duration
stderr.log   the same sections for standard error
llm.txt      the model response, when the task took an LLM step
home/        task-local HOME, created when a command runs
```

Commands start with a fixed `PATH`, a task-local `HOME` and `LANG=C`.
See [Command environment](docs/reference.md#command-environment) for details
on using tools and scripts that rely on user settings.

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
