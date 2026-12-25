# Benchmarks

`crates/hocket-bench` takes the objects Pydantic Monty documents on its
get-started page (new sandbox, an agent run of ten commands, suspend and resume,
strict resource limits, thousands of workers) and re-measures them on Hocket's
own dimensions: latency distributions instead of means, throughput, an A/B
against holding a slot while waiting, invariants under load, FIFO admission,
footprint per suspended task, and de-duplication.

```bash
cargo run -p hocket-bench --release              # full run, about 35 s
cargo run -p hocket-bench --release -- --quick   # about 28 s
cargo run -p hocket-bench --release -- --only suspend
```

Scenarios: `start`, `run`, `suspend`, `limits`, `dedup`, `footprint`,
`compare`. The `compare` scenario also measures a local container runtime when
one is available (`HOCKET_BENCH_IMAGE` chooses the image) and one of its
candidate images is already local, because the suite inspects images and never
pulls; and OSS Monty, CPython on WASI/wasmtime and Pyodide once
`scripts/bench-tools.sh` has installed them. That script puts a standalone
CPython, `pydantic-monty`, `wasmtime`, a CPython WASI build and the Pyodide npm
package into `target/bench-tools/` (gitignored) and touches nothing outside the
repository. `HOCKET_BENCH_TOOLS`, `HOCKET_BENCH_SCRIPTS` and `HOCKET_BENCH_NODE`
override where the suite looks for them.

Measured on a GitHub Actions hosted runner: `ubuntu-26.04` (Ubuntu 26.04.1 LTS)
x86_64, 4 logical cores, git 2.56.1, release build, one full run
([run 51831675354](https://github.com/yorkiemakoto/hocket/actions/runs/51831675354)).
Numbers are machine specific; re-run the suite on yours.

| Scenario | Result |
| --- | --- |
| New task, gix worktree | 2.6 ms p50 end to end (create 0.9 ms, remove 0.9 ms) |
| New task, git CLI worktree | 7.1 ms p50 end to end (create 4.3 ms, remove 1.3 ms) |
| New task, plain directory | 1.7 ms p50 end to end (create 0.02 ms) |
| One command (trivial) | 0.47 ms p50, 0.50 ms p95 |
| Singleflight key, git worktree | 2.4 ms p50, 3.0 ms p95 (only a shared workspace pays it) |
| Singleflight key, no git | 0.8 ms p50 (one failed spawn, then the fallback key) |
| Suspend + resume cycle | 0.2 µs p50, 1.3 µs max |
| 32 tasks, 200 ms model wait, 2 CPU slots | 210 ms suspending vs 3249 ms holding the slot: **15.51x** |
| 8 tasks, same workload | 203 ms vs 811 ms: 4.00x |
| 96 tasks, 4 CPU and 2 I/O slots | 2445.2 tasks/s, p50 19.64 ms, p95 36.58 ms, peak 2/4 CPU and 2/2 I/O, no leaked lease, FIFO admission |
| 8 identical commands, shared workspace | 1 execution, 7 joins (88% hit ratio) |
| 8 identical commands, separate worktrees | 8 executions, 0 joins |
| 256 tasks suspended at once | 0 CPU and 0 I/O slots held, 2.9 KiB resident memory per task, 128 tasks per CPU slot |

Three things the numbers say:

- **Suspending is the whole point.** With 2 CPU slots and a 200 ms model wait,
  32 tasks finish in 210 ms because the slots are only held while a task works.
  Pinning a slot for the task's lifetime costs 3249 ms. The gap grows with the
  number of waiting tasks, not with the work.
- **The de-duplication key costs more than a cheap command, so a task that owns
  its worktree skips it.** Computing it spawns `git rev-parse` and `git status`
  per command: 2.4 ms against 0.47 ms for a trivial command, a 5.22x overhead
  that only a shared workspace can ever recover. Session reuse wins 1.26x on
  plain worktrees and 4.38x on gix worktrees for ten trivial commands, and the
  gix figure moves with worktree creation cost from run to run.
- **A task now starts in about one process spawn plus its workspace.** A gix
  worktree is created in 0.9 ms and a full task takes 2.6 ms; the rest is the
  process spawn and output persistence. That is the tier of Monty's "new pool"
  row at 1.5 ms, which also pays for one worker process.

Where Hocket sits against the other ways of running agent code:
[Comparison](comparison.md).

Back to the [README](../README.md).
