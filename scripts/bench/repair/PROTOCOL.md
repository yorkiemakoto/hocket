# Offline repair scheduling protocol v1

Freeze this protocol and the seven source files hashed by `run.py` before collecting
the full runs. Use the release daemon from Hocket 0c7ae8a0 on one otherwise
quiet host. No network provider, external repository or shell supplied by a model.

## Work and arrival clocks

- Start each arm in a fresh process with a new local Git fixture and empty plain
  working directories. Exclude setup and daemon startup. Use one monotonic
  microsecond clock from the start of injection through the final terminal event.
- Queue N=1,024 reads in ID order at time zero, immediately followed by Git 0
  (submission N+1, reported separately). Schedule Git 1–40 at 100 ms intervals
  from 0.1 to 4 s, then Git 41–160 every 250 ms from 4.25 through 34 s. Keep
  this open-loop schedule even after the last repair. Every probe uses the
  ordinary queue and command path. No probe priority.
- Each read copies one of two modules by parity, reproduces one failing assertion
  among three cases and exports the source and failure. Recheck the exact request
  before supplying a bounded fixture response. A fresh command maps the answer
  to a local edit, runs the regression tests and exports a diff and report.
  Check all copies before deduplication. Git probes compare a private copy
  with the shared immutable local index and HEAD. Remove each working directory
  before its stage completes and the entire run root after checking exports.
- Use the 3,072 release-arm N=1,024 flush-to-EOF intervals in the historical
  [trace](../../../docs/deepseek-intervals.jsonl), SHA-256
  `f3110d6b09478bfb724840d7ceb555f03f544069e127832396138bd0611df6d3`.
  Round each to milliseconds, ties up. Sort zero-based file-order indices by
  SHA-256 of ASCII `repair-v1/{index}`. Take consecutive, disjoint N-element
  slices for rounds 1–3. Give each arm the same delay per ID. This simulates
  waiting after a tiny arithmetic request. Neither answers nor coding latency
  come from a live coding model.

## Controls and order

Two CPU and two I/O slots, one pair per command, 16 simulated streams. No pinning
or physical memory cap. The fixed FIFO pool has two workers retaining their
pair through the timer and inline fix. The asyncio FIFO uses two workers with
compute and stream semaphores. Release compute even while waiting for a stream,
reacquire for cleanup and enqueue a separate fix. The stock daemon uses its own
scheduler via loopback v1 tasks, plain backend, two Tokio workers and mock wait,
then a separate fix. Include client queueing, serialized POSTs and SSE observation
in the Hocket measurement. Python uses direct local scheduling. See `worker.py`
for the common timed payload.

Warm separately at N=48 with Git 0 and 20 probes at 40 ms intervals.
Use the first N indices from the same permutation procedure with prefix
`warm-{seed}` in place of `repair-v1`. Compare native asyncio subprocess
versus threaded Popen on seed 101, reverse on 102. Choose the smaller sum of
Git completion p95s excluding Git 0, breaking ties by summed batch time then
native. Apply this launcher to both Python arms. Warm fixed and Hocket on
103. Run all arms serially in the following order.

| Round | First | Second | Third |
|---|---|---|---|
| 1 | fixed | asyncio | Hocket |
| 2 | asyncio | Hocket | fixed |
| 3 | Hocket | fixed | asyncio |

Default smoke mode uses N=16 everywhere, the warm probe schedule and just round
1. Do not use it for acceptance or tuning the full run.

## Decision and recording

- Submit is insertion in the common client FIFO. Record due, submit, send,
  acknowledgement, entry into the Python command after interpreter startup
  and terminal observation after cleanup. Also report due-to-submit lag and
  due-to-terminal latency. Busy probes have planned arrival strictly before
  the final fix terminal time of that arm. Keep idle probes separate.
- Primary pass requires at least 100 busy probes per full arm and busy
  submit-to-success **p95 strictly below 1 s** in every round and pooled.
  Nearest rank is sorted element ceil(p × n / 100), one-based. Pool raw
  observations. Report p50/p95/p99 to start and completion, successes strictly
  under one second over all submitted probes including failures, as well as
  busy only. Separate burst, sustained and Git 0. Treat failed or missing
  completions as infinite and reject incomplete runs outright.
- Report long submit-to-fix-finish tails, maximum first-start wait, count
  taking over 60 s and starvation (unfinished by the arm deadline). Batch time
  runs through the last terminal including probes. Throughput is correct
  repairs divided by batch seconds.
- Sample queue, active, CPU, I/O, simulated streams and waiters about every
  200 ms, and driver plus daemon RSS about once a second, excluding command
  descendants. Record stream timer or SSE receipt endpoints separately.
  No model HTTP intervals exist. Sampled peaks can miss short spikes.
- Stop on first error, 10 s command timeout, 600 s arm deadline, sampled RSS
  ≥512 MiB or temporary disk free ≤4 GiB. No retries. Require full coverage,
  correct outputs, zero remaining leases and trees, and successful shutdown.
  Preserve partial evidence separately and do not silently rerun an arm.
