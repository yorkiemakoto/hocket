# Benchmarks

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

Where Hocket sits against the other ways of running agent code:
[Comparison](comparison.md).

Back to the [README](../README.md).
