# Benchmarks

[Waiting for a model](#waiting-for-a-model) · [Worktree latency](#worktree-latency) · [Other scenarios](#other-scenarios) · [Reproduce](#reproduce)

These measurements come from one [full release run](https://github.com/yorkiemakoto/hocket/actions/runs/51965956543)
of `hocket-bench` on a GitHub-hosted runner. The suite calls the in-memory
scheduler directly. It excludes HTTP, SQLite and real model traffic.

## Waiting for a model

How long does a batch take if each task waits 200 ms, but only two tasks
at a time can hold CPU and I/O slots?

![Batch wall time for eight tasks was 205 ms releasing slots and 819 ms holding them. For 32 tasks the times were 207 ms and 3274 ms.](images/wait-batches.svg)

*Measured from before the first submission until the scheduler reports
every task complete. Each bar is one batch. Shorter is better.*

[`WaitBatch`](https://github.com/yorkiemakoto/hocket/blob/50f42da93dfe88230637317a42fd439bd118e1c0/crates/hocket-bench/src/main.rs#L997-L1040)
uses plain directories, two CPU slots, two I/O slots and as many mock
streams as tasks. Both paths have the same nominal delay.

- **Release** submits no commands and requests `llm_wait_ms = 200`.
  The scheduler releases both slots, waits with a stream, calls the mock
  client, writes the reply and reacquires the slots for cleanup.
- **Hold** runs `sleep 0.200` as a command and skips the model step.
  The task holds both slots until it finishes. The time includes starting
  a process and capturing output.

| tasks | suspend wall (ms) | hold wall (ms) | speedup | peak suspended | peak cpu, suspend | peak cpu, hold |
| --- | --- | --- | --- | --- | --- | --- |
| 8 | 205 | 819 | 4.00x | 8 / 8 | 2 / 2 | 2 / 2 |
| 32 | 207 | 3274 | 15.78x | 32 / 32 | 2 / 2 | 2 / 2 |

The report divides hold time by suspend time **before** rounding wall
times to milliseconds. Peaks are sampled at 1 ms intervals. A failed task
or timeout aborts the batch. Both batch sizes completed on both paths.

With two slots of each kind, 32 commands need at least 16 rounds of waiting.
Releasing them lets all 32 waits overlap. The two paths also do different
work. The ratio describes this synthetic batch, including that overhead.
Fewer provider streams, longer commands or slower checkouts can reduce
overlap. Use the [quickstart](../README.md#quickstart) to inspect the leases.

## Worktree latency

How long does one task take when only the Git worktree backend changes?

![Over 24 tasks per Git backend, gix measured 5.47 ms p50 and 5.64 ms p95. Git CLI measured 16.63 ms p50 and 22.12 ms p95.](images/worktree-latency.svg)

*Measured submit-to-completion latency. Each Git backend checks out the
same one-file repository, runs `true` and removes the checkout.*

[`start`](https://github.com/yorkiemakoto/hocket/blob/50f42da93dfe88230637317a42fd439bd118e1c0/crates/hocket-bench/src/main.rs#L100-L186)
submits 24 tasks per backend, one at a time. The completion check requests
a 0.2 ms sleep between polls, which can take longer. The chart shows the
two linked worktree backends. The plain test backend below creates an
empty directory and skips Git. Create and remove times come from separate
backend calls and cannot be added to reconstruct task latency.

| worktree backend | create p50 (ms) | create p95 (ms) | remove p50 (ms) | task p50 (ms) | task p95 (ms) | task max (ms) |
| --- | --- | --- | --- | --- | --- | --- |
| plain directory | 0.11 | 0.13 | 0.26 | 2.52 | 2.61 | 2.83 |
| gix | 1.17 | 1.27 | 1.50 | 5.47 | 5.64 | 5.94 |
| git CLI | 7.31 | 15.93 | 1.77 | 16.63 | 22.12 | 26.70 |

The suite sorts samples and takes the element at zero-based index
`round((n - 1) × p)`. With 24 samples, p50 picks the 13th and p95 the 23rd.
A repository with many files or hooks can behave differently.

## Other scenarios

| Scenario | Workload | Result |
| --- | --- | --- |
| `run` | 60 samples each, p50 / p95 | One `true` command 0.95 / 1.00 ms. Singleflight key in a shared Git checkout 0.84 / 0.92 ms, plain directory 0.04 / 0.04 ms |
| `run` | Ten `true` commands on one CPU and one I/O slot, one batch per layout | One task vs ten fresh tasks took 18 vs 44 ms with gix and 12 vs 16 ms with plain directories |
| `suspend` | 2,000 uncontended ledger cycles | 0.2 µs p50, 0.2 µs p95, 22.7 µs max. Only lease operations are timed |
| `limits` | 96 `true` tasks, four CPU and two I/O slots | 748.7 tasks/s, 62.85 ms p50, 120.54 ms p95. Peak 2/4 CPU and 2/2 I/O. Zero compute leases left. A separate 16-task, single-slot check observed FIFO order |
| `dedup` | Eight overlapping `echo shared` commands with a gated executor | One execution and seven joins in a shared directory. Eight executions and zero joins in separate directories |
| `footprint` | 256 suspended tasks, two CPU and two I/O slots, 256 streams | Zero CPU and I/O slots held, 256 streams held. Process RSS rose from 13.8 to 14.5 MiB, an estimated 2.9 KiB per task |

The footprint test parks tasks in plain directories and divides the change
in process RSS by the number of tasks. Allocator reuse affects that estimate.
The [runtime comparison](comparison.md) samples a separate batch and
explains how the other tools count a workspace.

## Reproduce

| Run details | Value |
| --- | --- |
| Source | [Benchmark 51965956543](https://github.com/yorkiemakoto/hocket/actions/runs/51965956543), 2026-12-26, attempt 1, successful |
| Revision | [`50f42da93dfe88230637317a42fd439bd118e1c0`](https://github.com/yorkiemakoto/hocket/commit/50f42da93dfe88230637317a42fd439bd118e1c0) |
| Host | Ubuntu 26.04.1 LTS, `ubuntu-26.04` image `20261214.36.1`, x86_64, 4 logical cores |
| Build | Rust 1.101.0, Git 2.56.1, `--release --locked`, four Tokio worker threads |
| Report | [`hocket-bench-report`](https://github.com/yorkiemakoto/hocket/actions/runs/51965956543/artifacts/17918234929), `report.md`, sections 1–7 |

The tables above preserve the report values behind both charts. The
artifact contains summaries only. The SHA-256 of the extracted `report.md` is
`fa17f4b744c811bd919eacade4537efc5bec6195f5b82f381d9cb10621b2681e`.

Use the [build prerequisites](../CONTRIBUTING.md#build-and-run) in a
checkout of the revision above. From the repository root, run the two
chart scenarios in full mode.

```sh
cargo build -p hocket-bench --release --locked
./target/release/hocket-bench --only suspend
./target/release/hocket-bench --only start
```

To run all seven scenarios, omit `--only`. The
[workflow](../.github/workflows/benchmark.yml) also prepared
[optional comparison tools](comparison.md#reproduce-the-comparison).
Those tools are unnecessary for the two charts. `--quick` uses smaller
samples, including 8 and 16 tasks for `suspend`. Keep runs separate when
interpreting results. [An earlier run](https://github.com/yorkiemakoto/hocket/actions/runs/51831675354)
used a different revision.

Back to the [README](../README.md).
