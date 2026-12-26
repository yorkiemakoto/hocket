# Comparison

To see the effect of releasing slots during a model wait, use the
[Hocket batch comparison](benchmarks.md#waiting-for-a-model). To choose a
runtime, first decide whether you can trust the code. Hocket executes host
commands with the daemon user's privileges. A separate checkout protects
against accidental edits to another checkout, but a command can still
access files and the network as that user.

## Measured on this host

Section 7 of [Benchmark 51965956543](https://github.com/yorkiemakoto/hocket/actions/runs/51965956543)
ran the following tools on the [same Ubuntu runner](benchmarks.md#reproduce) at
[`50f42da`](https://github.com/yorkiemakoto/hocket/blob/50f42da93dfe88230637317a42fd439bd118e1c0/crates/hocket-bench/src/main.rs#L1484-L1634).
Both charts show p50 times in milliseconds. Each tick to the right
represents ten times as long. The groups show what each timer includes.
These timings cannot tell you how strongly a runtime isolates code.

### Setup and one command

![Setup plus one command, p50 in milliseconds. Hocket gix 7.1, plain 3.1, python3 10.0. OSS Monty open pool 0.12, idle 0.47, new 1.7. Podman 116, Pyodide 1379, WASI 26.9.](images/runtime-start.svg)

*The report calls this “new workspace”. Hocket creates and removes a
workspace. Monty can reuse a pool. Podman uses a local image, Pyodide
loads into a new Node process and WASI starts from precompiled code.*

### Ten commands

![Ten-command p50 in milliseconds. Hocket gix 31 and plain 27 include a new task. Monty 0.67, Podman 1122 and Pyodide 7.8 reuse a session or container. WASI took 257 with ten instances. The python3 estimate is unplotted.](images/runtime-commands.svg)

*Each dot summarizes three rounds. Hocket provisions a workspace once
per round. Monty and Pyodide use an existing interpreter. Podman uses an
already running container. WASI starts a fresh instance for each command.*

### Reported values

| option | new workspace | ten commands | suspend + resume | per waiting worker |
| --- | --- | --- | --- | --- |
| OSS Monty 1.7.0, pool open, back to back | 0.12 ms | 0.67 ms | 0.09 ms | 1 worker, 18.6 MiB RSS |
| OSS Monty 1.7.0, pool idle 1 s | 0.47 ms | 0.67 ms | 0.09 ms | 1 worker, 18.6 MiB RSS |
| OSS Monty 1.7.0, new pool | 1.7 ms | 0.67 ms | 0.09 ms | 1 worker, 18.6 MiB RSS |
| Hocket, plain workspace | 3.1 ms | 27 ms | 0.2 µs | 1.4 KiB RSS, 1 worktree dir |
| Hocket, gix worktree | 7.1 ms | 31 ms | 0.2 µs | 1.4 KiB RSS, 1 worktree dir |
| python3 subprocess, no isolation | 10.0 ms | 100 ms (10 × p50) | N/A | 1 process |
| WASI, wasmtime 48.0.0, CPython 3.15.3 on WASI | 26.9 ms | 257 ms | N/A | none: 1 instance per command |
| podman 5.7.0 (alpine:latest) | 116 ms | 1122 ms | not measured | 1 container per sandbox |
| Pyodide 0.28.2 on Node v24.24.0 | 1379 ms | 7.8 ms | N/A | 1 Node process, 166 MiB RSS |

Timings are p50. The `python3` ten-command figure is an estimate.
`N/A` indicates a path without a suspend operation in this harness.
The suite did not time Podman suspension. All optional toolchains produced
rows in this run. If a tool is unavailable locally, treat its missing or
skipped result as unknown.

### What the timers include

The suite sorts each set of samples and takes the value at zero-based
index [`round((n - 1) × 0.5)`](https://github.com/yorkiemakoto/hocket/blob/50f42da93dfe88230637317a42fd439bd118e1c0/crates/hocket-bench/src/main.rs#L1208-L1219)
for p50. The counts below are for new workspaces.

- **Hocket** runs `true` once per task, 16 times per backend. The ten-command
  case runs `true` ten times in one task. Both use one CPU and one I/O slot.
  The clock runs from just before submission through observed completion,
  including setup, output capture and cleanup. The harness requests a
  0.2 ms sleep between completion checks.
  These are fresh measurements, separate from the 24-sample
  [worktree scenario](benchmarks.md#worktree-latency).
- **[Monty](../scripts/bench/monty_latency.py)** checks out a session,
  evaluates `1 + 1` and returns the session. It times 16 back-to-back
  checkouts after a warmup, three after one second idle and five new
  pools. The idle second falls outside the timer. The new-pool timer
  includes construction and ends before pool teardown. The ten commands
  share a session.
  All three rows reuse the same ten-command and suspend results.
- **Python** times `python3 -c 'print(1 + 1)'` from process launch through
  exit and output collection, 16 times after one warmup.
- **[WASI](../scripts/bench/wasi_latency.py)** uses precompiled CPython and
  a fresh instance per command, with ten samples. The timer includes
  deserialization, instantiation and execution. Teardown is excluded.
- **Podman** times ten `run --rm` invocations of `/bin/true` after one
  warmup. Each ten-command round sums ten `exec` calls. Both cases time
  the Podman CLI through exit and output collection.
- **[Pyodide](../scripts/bench/pyodide_latency.mjs)** times six Node child
  processes from spawn through loading, evaluation and exit. The ten
  evaluations use fresh globals in an already loaded runtime.

## What each option isolates and what it costs

Hocket worktrees separate files by task. They share the host's access
rights. A plain directory in the suite is a test backend without a Git
checkout. Read the [operating limits](limitations.md) before using either.

Hocket times 2,000 lease cycles without serializing a process or
interpreter. Its two rows share the same cycle measurement and the same
RSS estimate, taken from 256 parked tasks in plain directories. The
1.4 KiB figure divides the change in process RSS by 256. The independent
[footprint sample](benchmarks.md#other-scenarios) gave 2.9 KiB.

Monty times a session dump and restore across three rounds (1,024 bytes of
interpreter state). Monty and Pyodide report whole-process RSS, including
shared pages. The Hocket delta cannot be used to rank memory use against
those numbers. None of these timings measures the strength of an isolation
boundary.

## Reproduce the comparison

From the repository root, run the release build with the `compare` scenario.

```sh
cargo run -p hocket-bench --release --locked -- --only compare
```

For Monty, WASI and Pyodide, run [`scripts/bench-tools.sh`](../scripts/bench-tools.sh)
first. It installs the optional toolchains under `target/bench-tools/`.
Provide Node on `PATH` for Pyodide. `HOCKET_BENCH_TOOLS`,
`HOCKET_BENCH_SCRIPTS` and `HOCKET_BENCH_NODE` override the tool, driver
and Node paths. The harness looks for a local Podman or Docker image and
never pulls one. Set `HOCKET_BENCH_IMAGE` to select a local image.
The [workflow](../.github/workflows/benchmark.yml) prepared
`docker.io/library/alpine:latest` separately.

## Published by others

The report also quotes published sandbox measurements. Those use other
machines, runtime versions and definitions of startup. For example, a
hosted cold start can include a remote create request and the return of
the first command result. A local lease transition has neither cost.
The measured table above excludes these external numbers.

## Sources

- Pydantic Monty, [Comparison to Alternatives](https://github.com/pydantic/monty/blob/main/docs/alternatives.md), for interpreter, container and hosted sandbox methods.
- Lizard, [Sandbox Cold Start Benchmark](https://lizard.build/blog/e2b-vs-daytona-vs-modal), for a competing vendor's hosted measurements and raw CSV.
- Agentic AI Wiki, [E2B vs Daytona vs Modal vs Northflank](https://menuagentic.com/blogs/e2b-vs-daytona-vs-modal-vs-northflank-sandboxes), for burst creation and billing context.

Back to [Benchmarks](benchmarks.md) or the [README](../README.md).
