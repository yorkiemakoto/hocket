# Benchmarks

[Persistent workspaces](workspaces.md#measured-overhead) · [Waiting for a model](#waiting-for-a-model) · [Worktree latency](#worktree-latency) · [Other scenarios](#other-scenarios) · [Reproduce](#reproduce)

For end-to-end behavior with real Git commands and replayed answers,
see [64 concurrent sessions](repair-sessions.md) and the
[1,024-repair batch](repair-w4.md). The former checks progress every
2.5 seconds. The latter times short Git checks in a shared client queue.

For real model requests on public issues, see the [three-arm DSH repair
comparison](dsh-comparison.md). It scores the patch chosen before a separate
regression check and reports how often another candidate could have passed.

For persistent workspaces, choose the measurement that matches your question.

| Question | Measurement | Reproduce |
| --- | --- | --- |
| How long until a second agent has its own revision? | [Fork latency and private storage](workspaces.md#fork-cost-on-linux) | [Time the loopback API](workspaces.md#measure-fork-latency-and-private-storage) |
| What does a saved and verified fix cost? | [Client vs workspace](workspaces.md#go-source-tree) | [Compare two Linux builds](workspaces.md#compare-two-linux-builds) |
| Where does a slow checkout or save spend time? | [OverlayFS latency chart](comparison.md#where-the-time-went-on-overlayfs) | [Run Benchmark in OverlayFS mode](workspaces.md#run-on-overlayfs) |

These tests use a release daemon with SQLite and HTTP. They run separately
from the quick, full and scheduled suites.

The measurements below come from one [full release run](https://github.com/yorkiemakoto/hocket/actions/runs/51965956543)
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
streams as tasks. Run `--only suspend` to measure both paths with the
same nominal delay.

- **Release** (`suspend` in the report) submits no commands and sets
  `llm_wait_ms = 200`. The scheduler releases both slots, waits with a
  stream, calls the mock client, writes the reply and reacquires the slots
  for cleanup.
- **Hold** runs `sleep 0.200` as a command and skips the model step.
  The task holds both slots until it finishes. The time includes starting
  a process and capturing output.

| Batch | 8 tasks | 32 tasks |
| --- | ---: | ---: |
| Release (ms) | 205 | 207 |
| Hold (ms) | 819 | 3274 |
| Hold / Release | 4.00× | 15.78× |
| Peak waits | 8 / 8 | 32 / 32 |
| Peak CPU slots (Release) | 2 / 2 | 2 / 2 |
| Peak CPU slots (Hold) | 2 / 2 | 2 / 2 |

The report divides Hold time by Release time **before** rounding to
milliseconds. The sampler records tasks in `suspended_llm` (peak waits)
and CPU slots in use, sleeping 1 ms between samples. A failed task or
timeout aborts the batch. Both batch sizes completed on both paths.

With two CPU and two I/O slots, 32 `sleep` commands need at least 16 rounds.
In the mock case each task releases both slots, so all 32 waits can overlap.
The ratio includes the different overheads of these two paths. Fewer streams,
longer commands or slower checkouts can reduce overlap. Use the
[quickstart](../README.md#quickstart) to inspect the leases.

## Worktree latency

How long does one task take when only the Git worktree backend changes?

![Over 24 tasks per Git backend, gix measured 5.47 ms p50 and 5.64 ms p95. Git CLI measured 16.63 ms p50 and 22.12 ms p95.](images/worktree-latency.svg)

*Measured submit-to-completion latency. Each Git backend checks out the
same one-file repository, runs `true` and removes the checkout.*

| Time (ms) | gix | Git CLI |
| --- | ---: | ---: |
| **Task p50** | 5.47 | 16.63 |
| **Task p95** | 5.64 | 22.12 |
| Task max | 5.94 | 26.70 |
| Create p50 | 1.17 | 7.31 |
| Create p95 | 1.27 | 15.93 |
| Remove p50 | 1.50 | 1.77 |

[`start`](https://github.com/yorkiemakoto/hocket/blob/50f42da93dfe88230637317a42fd439bd118e1c0/crates/hocket-bench/src/main.rs#L100-L186)
submits 24 tasks per backend, one at a time. The completion check requests
a 0.2 ms sleep between polls, which can take longer. Create and remove
times come from separate calls and cannot be added to reconstruct task
latency.

The same scenario also measures the `plain` test backend. It skips Git
and creates a directory containing only the `.hocket-owner` marker.

| Plain directory | Time (ms) |
| --- | ---: |
| Task p50 | 2.52 |
| Task p95 | 2.61 |
| Task max | 2.83 |
| Create p50 | 0.11 |
| Create p95 | 0.13 |
| Remove p50 | 0.26 |

The suite sorts samples and takes the element at zero-based index
`round((n - 1) × p)`. With 24 samples, p50 picks the 13th and p95 the 23rd.
A repository with many files or hooks can behave differently.

## Other scenarios

- **Command cost (`run`).** Across 60 samples each, p50 / p95 times were
  0.95 / 1.00 ms for one `true` command, 0.84 / 0.92 ms for a singleflight
  key in a shared Git checkout and 0.04 / 0.04 ms for a key in a plain directory.
- **Worktree reuse within a task (`run`).** Ten `true` commands in one task
  versus ten fresh tasks took 18 vs 44 ms with gix and 12 vs 16 ms with plain directories.
  Each layout ran once on one CPU slot and one I/O slot.
- **Lease operations (`suspend`).** Across 2,000 uncontended ledger cycles,
  the timings were 0.2 µs p50, 0.2 µs p95 and 22.7 µs max.
- **Batch throughput (`limits`).** One batch of 96 `true` tasks on the
  `plain` backend, with no Git checkout or model wait, averaged **748.7 tasks/s**.
  This is the task count divided by the elapsed time for that single batch.
  Task latency was 62.85 ms p50 and 120.54 ms p95. Peak use reached 2/4 CPU
  and 2/2 I/O slots, with zero compute leases left after completion.
  The original 16-task FIFO check polled completions in submission order.
  Several completions between polls could hide an inversion. That historical
  result cannot establish dispatch order.
- **Singleflight (`dedup`).** Eight overlapping `echo shared` commands with
  a gated executor produced one execution and seven joins in a shared
  directory, versus eight executions and zero joins in separate directories.
- **Suspended tasks (`footprint`).** With 256 tasks parked in plain
  directories, the scheduler used 0/2 CPU slots, 0/2 I/O slots and 256/256
  streams. Process RSS rose from 13.8 to 14.5 MiB. Dividing the change by
  256 gives an estimated 2.9 KiB per task. Allocator reuse affects that estimate.

The [runtime comparison](comparison.md#measured-on-this-host) samples a
separate batch and explains how the other tools count a workspace.

## Check dispatch order

Run this check on the current branch independently of the historical
throughput figures. It needs no external runtimes or model credentials.

```sh
cargo run --locked --release -p hocket-bench -- --only limits
```

The [FIFO check](../crates/hocket-bench/src/fifo.rs) subscribes before
submission and holds the only CPU and I/O pair until all 16 tasks are
queued. Each worker must publish its first `provisioning` snapshot while
it owns that pair. The check compares those first events with submission
order and requires every task to complete successfully. Repeat snapshots
and cleanup order do not affect the verdict. Out-of-order dispatch,
a missed event, a failed task or a timeout exits the benchmark with an error.

## Reproduce

| Run details | Value |
| --- | --- |
| Source | [Benchmark 51965956543](https://github.com/yorkiemakoto/hocket/actions/runs/51965956543), 2026-12-26, attempt 1, successful |
| Revision | [`50f42da`](https://github.com/yorkiemakoto/hocket/commit/50f42da93dfe88230637317a42fd439bd118e1c0) |
| Host | Ubuntu 26.04.1 LTS, `ubuntu-26.04` image `20261214.36.1`, x86_64, 4 logical cores |
| Build | Rust 1.101.0, Git 2.56.1, `--release --locked`, four Tokio worker threads |
| Report | [`hocket-bench-report`](https://github.com/yorkiemakoto/hocket/actions/runs/51965956543/artifacts/17918234929), `report.md`, sections 1–7 |

[Downloading the artifact](https://docs.github.com/en/actions/how-tos/manage-workflow-runs/download-workflow-artifacts)
requires signing in to GitHub with read access to the repository. The
artifact is scheduled to expire on **2027-03-26 UTC**. The tables above
preserve the reported values for both charts. The artifact contains
summaries only. The SHA-256 of the extracted `report.md` is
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
