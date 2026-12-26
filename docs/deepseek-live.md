# DeepSeek API results for Hocket slot reuse

On 27 December 2026 (UTC+8), with **1,024 workflows** already submitted,
a short Git check entered the executor after **289.952 s** with slots
held and **1.833 s** with slots released. These are medians
across 3 pairs on one host. Git occupied the same submission position in
both arms. Peak overlapping client requests reached **2** and
**16**, respectively. The client cannot measure server concurrency.

All **30 Git checks** and **11,712 paired workflows** passed. A separate
single-slot run confirmed that another task finished during an actual
HTTPS request. The test harness used the real scheduler and command
executor with a test-only provider adapter. Product behavior is unchanged.

![Time to start Git and counts of successful Git checks for each batch size](images/deepseek-live-git.svg)

## Why the pending queues differ

Each arm used Hocket's in-memory scheduler, 2 CPU slots, 2 I/O slots and
16 provider streams. A1, Git and A2 each require a CPU and an I/O slot.
These are scheduler limits. The host can run other work.

1. Enqueue all N first stages in order on the single-thread Tokio runtime.
2. When the first two submitted workflows are both between HTTP flush and
   response EOF, append Git as submission **N + 1**. The observer does
   not hold responses open. In the meantime other first stages can run,
   especially while the first connections are being established.
3. After Git submission, submit A2 tasks for the contiguous prefix of
   completed A tasks in original order. A2 can overlap Git once dispatched.
   On return from the model step in Release, A competes for cleanup slots.
   A completed batch includes 2N + 1 scheduler tasks and N HTTP requests.

**Hold** kept one CPU and one I/O slot per task after the real A1
process exited. The test executor then awaited the provider asynchronously.
**Release** used Hocket's normal model step, returning the slots before
stream acquisition and reacquiring them for cleanup. Both arms reserved
the same kind of provider stream, included Hocket's 1 ms pre-call step
and released the stream before writing the result. The comparison includes
the different scheduling, lease, state publication and file I/O paths.
Neither arm used a simulated reply timer.

The Git task ran `git -C fixture diff --quiet HEAD -- README.md` through
the same wrapper to isolate Git configuration in both arms. Each pair ran
sequentially in a new test process, using a fresh one-file Git repository
and a new scheduler for each arm. Both repositories passed the same local
diff before either clock started. Git times start just before submission.
Start marks entry into the inner executor after setup, linking the fixture
and sampling the ledger. Finish includes cleanup and delivery of terminal
success. These times include more than waiting in the FIFO.

## Git after 1,024 first stages

Git was submission 1,025 in every arm below. Rows follow execution order.
All times are seconds. Peak HTTP counts simultaneous requests from flush
of the complete request to response body EOF. Time at peak sums all spans
at that maximum within the arm.

| Pair and arm | Git start | Git finish | Batch | OK/s | p50 | p95 | MiB | Peak HTTP | Time at peak |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| 1 hold | 289.148 | 289.223 | 298.598 | 3.43 | 294.656 | 298.193 | 27.0 | 2 | 144.917 |
| 1 release | 3.880 | 3.898 | 34.995 | 29.26 | 17.775 | 33.365 | 35.5 | 16 | 3.073 |
| 2 release | 1.833 | 1.845 | 34.320 | 29.84 | 17.212 | 32.684 | 30.6 | 16 | 3.272 |
| 2 hold | 289.952 | 289.985 | 294.373 | 3.48 | 292.685 | 294.222 | 34.5 | 2 | 141.201 |
| 3 hold | 312.142 | 312.175 | 315.218 | 3.25 | 313.811 | 315.073 | 26.8 | 2 | 162.970 |
| 3 release | 1.682 | 1.693 | 35.940 | 28.49 | 18.232 | 33.945 | 34.3 | 16 | 1.407 |

### State at Git submission

The scheduler sampled the following counts immediately before appending
Git. Pending counts first stages awaiting dispatch. Suspended tasks include
those in the stream queue. Provider calls include connection setup and
validation. HTTP counts only calls between flush and EOF. These columns
overlap, so adding them would double-count tasks.

| Pair and arm | Pending | CPU / I/O | Suspended | Stream queue | Streams | Provider calls | HTTP | Completed |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| 1 hold | 1022 | 2 / 2 | 0 | 0 | 2 | 2 | 2 | 0 |
| 1 release | 971 | 2 / 2 | 51 | 35 | 16 | 16 | 10 | 0 |
| 2 release | 944 | 2 / 2 | 78 | 62 | 16 | 16 | 12 | 0 |
| 2 hold | 1022 | 2 / 2 | 0 | 0 | 2 | 2 | 2 | 0 |
| 3 hold | 1022 | 2 / 2 | 0 | 0 | 2 | 2 | 2 | 0 |
| 3 release | 900 | 2 / 2 | 122 | 106 | 16 | 16 | 16 | 0 |

In Hold, a running task kept its CPU and I/O slots through its model
call. Git waited behind 1,022 first stages in all three runs. In Release,
a first stage could give up its slots even when all streams were occupied.
At Git submission, 900 to 971 first stages still awaited dispatch. Another
35 to 106 tasks were already waiting for a stream. This helps explain
why Git could start long before the batch finished. A short Git delay
says little about how long an individual workflow waited to finish A2.

## Results by size

The first pass ran from the smallest size to the largest with Hold first.
We repeated the largest size twice, then revisited the smaller sizes in
descending order. Within each size, the order was Hold first, Release
first, then Hold first. The two arms share a process and run sequentially.
There were no extra warm-up pairs or discarded attempts.

### Git latency and success

Times in seconds show the median and observed range. Each arm submitted
all N first stages before Git. Pending gives the range of queue lengths
at that point. Git start includes setup even when no first stage is left
in the queue. Git finish includes cleanup.

| N | Arm | Pending | Git start | Git finish | Git passed | Workflows passed |
| --- | --- | ---: | ---: | ---: | ---: | ---: |
| 32 | hold | 30 | 9.002 (8.709–9.440) | 9.035 (8.744–9.470) | 3/3 | 96/96 |
| 32 | release | 0 | 0.000588 (0.000586–0.000605) | 0.0147 (0.0143–0.0178) | 3/3 | 96/96 |
| 128 | hold | 126 | 37.301 (36.158–38.287) | 37.335 (36.180–38.311) | 3/3 | 384/384 |
| 128 | release | 4–40 | 0.0296 (0.009445–0.0767) | 0.0407 (0.0196–0.0873) | 3/3 | 384/384 |
| 256 | hold | 254 | 73.535 (70.918–76.143) | 73.570 (70.954–76.176) | 3/3 | 768/768 |
| 256 | release | 147–175 | 0.3181 (0.2769–0.3600) | 0.3293 (0.2894–0.3723) | 3/3 | 768/768 |
| 512 | hold | 510 | 148.981 (148.122–149.362) | 149.017 (148.155–149.388) | 3/3 | 1,536/1,536 |
| 512 | release | 410–441 | 0.8741 (0.7931–0.8808) | 0.8861 (0.8040–0.8933) | 3/3 | 1,536/1,536 |
| 1,024 | hold | 1,022 | 289.952 (289.148–312.142) | 289.985 (289.223–312.175) | 3/3 | 3,072/3,072 |
| 1,024 | release | 900–971 | 1.833 (1.682–3.880) | 1.845 (1.693–3.898) | 3/3 | 3,072/3,072 |

### Batch duration and throughput

![Median batch duration in seconds by number of workflows, with logarithmic axes](images/deepseek-live-scale.svg)

Batch time runs from first submission through terminal event processing
and the last quartile sample. It includes Git and excludes shutdown.
OK/s counts successful workflows per batch second. Each latency starts
at A1 submission and ends at the A2 terminal event. The table reports
medians across runs, with ranges for batch time. Each arm uses nearest
rank for p50 and p95. Times are seconds. MiB is the test process's peak
resident memory excluding children. The second arm's peak can include
earlier work in the process.

| N | Arm | Batch | OK/s | p50 | p95 | MiB |
| --- | --- | ---: | ---: | ---: | ---: | ---: |
| 32 | hold | 9.448 (9.389–9.714) | 3.39 | 9.341 | 9.389 | 19.3 |
| 32 | release | 1.443 (1.249–1.496) | 22.18 | 0.857 | 1.307 | 21.1 |
| 128 | hold | 37.900 (36.786–39.049) | 3.38 | 37.719 | 37.881 | 20.3 |
| 128 | release | 5.030 (4.911–5.387) | 25.45 | 2.680 | 4.691 | 22.6 |
| 256 | hold | 74.445 (72.036–77.260) | 3.44 | 74.093 | 74.412 | 21.3 |
| 256 | release | 9.438 (8.877–9.469) | 27.12 | 4.654 | 8.507 | 24.5 |
| 512 | hold | 150.806 (149.882–151.246) | 3.40 | 150.068 | 150.712 | 23.1 |
| 512 | release | 18.055 (17.870–18.631) | 28.36 | 9.489 | 17.014 | 27.6 |
| 1,024 | hold | 298.598 (294.373–315.218) | 3.43 | 294.656 | 298.193 | 27.0 |
| 1,024 | release | 34.995 (34.320–35.940) | 29.26 | 17.775 | 33.365 | 34.3 |

### Client concurrency

Streams reports peak occupancy out of 16 at provider entry. The provider
peak counts client calls including setup and validation. The HTTP peak
uses only complete flush-to-EOF windows. The last column gives the median
and range of cumulative seconds at the HTTP peak in each run.

| N | Arm | Streams | Provider peak | HTTP peak | Seconds at HTTP peak |
| --- | --- | ---: | ---: | ---: | ---: |
| 32 | hold | 2 | 2 | 2 | 4.906 (4.548–5.051) |
| 32 | release | 16 | 16 | 16 | 0.369 (0.353–0.443) |
| 128 | hold | 2 | 2 | 2 | 18.659 (17.637–19.743) |
| 128 | release | 16 | 16 | 16 | 0.315 (0.267–0.611) |
| 256 | hold | 2 | 2 | 2 | 36.514 (36.384–36.529) |
| 256 | release | 16 | 16 | 16 | 0.484 (0.476–0.731) |
| 512 | hold | 2 | 2 | 2 | 74.432 (71.751–75.469) |
| 512 | release | 16 | 16 | 16 | 0.934 (0.425–1.076) |
| 1,024 | hold | 2 | 2 | 2 | 144.917 (141.201–162.970) |
| 1,024 | release | 16 | 16 | 16 | 3.073 (1.407–3.272) |

### Usage and cleanup

The provider returned `deepseek-flash` for every call. Each row combines
all paired runs of that size. Token counts come from the responses.
The total includes the separate one-slot sample.

| N | Calls | Input | Hits | Misses | Output |
| --- | ---: | ---: | ---: | ---: | ---: |
| Single | 1 | 51 | 0 | 51 | 5 |
| 32 | 192 | 9,792 | 0 | 9,792 | 960 |
| 128 | 768 | 39,168 | 0 | 39,168 | 3,840 |
| 256 | 1,536 | 78,336 | 0 | 78,336 | 7,680 |
| 512 | 3,072 | 156,672 | 0 | 156,672 | 15,360 |
| 1,024 | 6,144 | 313,344 | 0 | 313,344 | 30,722 |
| Total | 11,713 | 597,363 | 0 | 597,363 | 58,567 |

All 11,713 HTTP responses had status 200 and complete usage. We saw zero
errors, HTTP 429s, retries or missing intervals. Each paired arm observed
all 2N + 1 terminal events with no losses. The final checks found no
remaining leases, queued stream waiters or task worktrees. The harness
removed every temporary root.

## One command chain and a second task

A1 printed the fixed synthetic array. The host checked all five integers,
sent a non-streaming HTTPS request and accepted one finished JSON answer
only after verifying its structure, type and value. It saved the normalized
sum as data. A separate A2 task used fixed `awk` code and asserted **28**.
No model text became a command or a path. B used the same scheduler to
write and count five bytes.

With one CPU slot, one I/O slot and one stream, B reached terminal success
**365.267 ms before response EOF**. The test reported a **375.860 ms**
flush-to-EOF window. The two displayed timestamps are separately rounded
to three decimals. Connection setup preceded the window. No reply gate
or simulated response delay was used. The single HTTPS 200 response
reported `deepseek-flash`, 51 input tokens (0 hits, 51 misses) and 5 output
tokens.

| Observed event | Relative ms | CPU / I/O / stream | Source |
| --- | ---: | --- | --- |
| A1 started | 1.167 | 1 / 1 / 0 | Ledger |
| A1 finished | 6.415 | 1 / 1 / 0 | Ledger |
| A suspended | 6.489 | 0 / 0 / 0 | Task |
| A received stream | 6.494 | 0 / 0 / 1 | Task |
| First write accepted | 1,292.081 | 0 / 0 / 1 | Ledger |
| Request flushed | 1,292.098 | 0 / 0 / 1 | Ledger |
| B submitted | 1,292.138 | 0 / 0 / 1 | Ledger |
| B started | 1,292.827 | 1 / 1 / 1 | Ledger |
| B executor returned | 1,302.206 | 1 / 1 / 1 | Ledger |
| B terminal success observed | 1,302.692 | 0 / 0 / 1 | Ledger |
| Response headers | 1,473.885 | 0 / 0 / 1 | Ledger |
| Response EOF | 1,667.959 | 0 / 0 / 1 | Ledger |
| A released stream | 1,668.156 | 0 / 0 / 0 | Task |
| A resumed for cleanup | 1,668.409 | 1 / 1 / 0 | Task |
| A completed | 1,668.980 | 0 / 0 / 0 | Task |
| A2 started | 1,669.732 | 1 / 1 / 0 | Ledger |
| A2 finished | 1,676.336 | 1 / 1 / 0 | Ledger |
| Drained | 1,676.780 | 0 / 0 / 0 | Ledger |

All times in this table share one monotonic origin. Ledger rows show
global occupancy. Task rows show A's published leases when received by
the subscriber. Those observations can lag the actual lease changes.
The stream queue was empty at each ledger sample.

## Reproduction and audit

The original records include per-arm p50 and p95 but lack the individual
workflow latencies needed to recompute them. The HTTP intervals below
support a separate overlap check. See the [follow-up audit](deepseek-streams.md#auditing-future-pairs)
for the new workflow records and the [dated rate lookup](deepseek-streams.md#rate-reference)
for an independent token cost estimate. No higher-cap API runs were added.

The measured [test revision](https://github.com/yorkiemakoto/hocket/tree/f388a0e4e0686203ae60a5d3a346a823af242cba/tests)
ran locally on macOS 27.0 arm64, Apple M6, 12 logical CPUs, 32 GiB RAM,
Rust 1.100.0 in the test profile and Git 2.54.0. The worktree backend
used temporary plain directories. This is a test adapter. The daemon still
uses a mock, and A2 has no durable continuation or restart guarantee.

For the [offline checks](deepseek.md#one-cpu-slot-one-io-slot-one-stream)
and a credential-free build, run from the repository root.

```sh
cargo test --locked -p hocket-tests --test deepseek_workflow --test deepseek_scale
cargo test --locked -p hocket-tests --features deepseek-live --test deepseek_workflow --test deepseek_scale --no-run
```

The two [ignored paid entry points](deepseek.md#optional-paid-tests)
require explicit approval, current rates, confirmed shared headroom and
a separate cumulative spending check. A run uses `deepseek-flash` over
official HTTPS, one fixed synthetic input, JSON output, thinking disabled,
no streaming, a 32-token output cap and no retries. No repository text or
task prompt goes to the model. Use the standalone workflow binary for one
sample and the scale binary once per pair. Keep the stream cap fixed at
16 for comparable paired runs. Before each invocation, reserve its full
request count at the conservative input and output limits. Stop on an
error, unknown usage, missed overlap, pressure or insufficient headroom.
The harness itself enforces per-invocation limits only.

The [run records](deepseek-live.jsonl) start with one single-slot trace
in milliseconds, followed by one row per measured arm in execution order.
Single-slot events are arrays of time, label, source, CPU, I/O, stream
and queue length (null for task events). Paired records include aggregate
usage, status counts, Git and batch metrics and ledger snapshots at major
events. The five entries in each `token_patterns` row are input, output,
cache hits, cache misses and frequency. Calls use the first pattern unless
listed in `token_overrides` as a zero-based call index and pattern index.
`stage` identifies the pair in overall run order. The field `pair` counts
pairs within that size and `order` gives the arm's position. Each arm
uses its own monotonic microsecond origin.
`git_start_us` and `git_done_us` are offsets from `git_submit_us`.

The [per-request observations](deepseek-intervals.jsonl) use the same
stage, arm and clock. Each row names its numeric columns. The call arrays
follow first-stage submission order, which can differ from completion
order. Stream observations are direct in Hold and subscriber receipt
times in Release. Compare the [measurement details](deepseek.md#one-paid-pair).
To independently recompute peak concurrency and the total time spent at
that peak from half-open client intervals, run this offline check.

```python
import json
from collections import Counter
from pathlib import Path

def rows(stem):
    return map(json.loads, Path("docs", stem + ".jsonl").read_text().splitlines())

arms = {(r["stage"], r["arm"]): r for r in rows("deepseek-live") if r["stage"]}
for sample in rows("deepseek-intervals"):
    arm = arms.pop((sample["stage"], sample["arm"]))
    assert len(sample["calls"]) == arm["n"] == arm["http"]["eof_windows"]
    delta = Counter()
    for call in sample["calls"]:
        times = dict(zip(sample["fields"], call))
        start, end = times["flushed_us"], times["eof_us"]
        assert 0 <= start < end
        delta[start] += 1
        delta[end] -= 1
    spans = Counter()
    previous = active = 0
    for t in sorted(delta):
        spans[active] += t - previous
        active += delta[t]
        previous = t
    peak = max(spans, default=0)
    assert active == 0
    assert (peak, spans[peak]) == (arm["http"]["eof_peak"], arm["http"]["eof_peak_us"])
assert not arms
```

Peak duration sums all disjoint spans at that concurrency. The client
boundary starts at flush of the full request and ends at response body
EOF before validation. Fresh connections exclude pool waits. Connection
setup, the pre-call step and stream queuing are outside that interval.
Local buffering, network latency and runtime scheduling separate the
observations from server execution by an unknown amount. Microsecond
resolution does not guarantee microsecond accuracy.

Across the 30 paired arms, Git submission followed the pre-submission
snapshot by 20–335 µs. The inner executor timestamp followed the Git
start snapshot by 7–623 µs. On the 11,712 paired calls, 1–85 µs elapsed
between the first accepted write and the complete request flush. These
are measured local gaps. They do not bound network or server latency.

The [earlier timer series](deepseek.md#offline-results) remains separate.
Its measurements play no part in these tables or charts. Network
conditions, provider load, host contention and run order can all affect
the result. These observations describe a repeated small prompt on one
host and do not establish provider capacity, a production throughput
guarantee or a general speedup factor.
