# Command → model → command validation

**DeepSeek remains unverified.** With no dedicated credential available,
the live test failed before sending a request and released all leases.
There are no provider timings, token counts or billing measurements.
The account's available capacity and budget were unknown. No live scale
tier ran.

In the [offline experiment](#offline-results), Git started after a median
of 3.53 seconds when the scheduler released slots during 1,024 simulated
waits and 23.63 seconds when the test executor held them. The 1,024 waits
were spread across the batch. At most 13 overlapped.

This [test adapter](../tests/deepseek_workflow.rs) exercises the in-memory
scheduler and `TokioCommandExecutor` on temporary plain directories. The
[daemon](limitations.md#model-and-command-behavior) still uses a mock.
Hocket runs a model step only after the command list. It reacquires both
slots for cleanup. The adapter submits A2 as a new task after A completes.
There is no durable continuation, restart test, artifact export or change to
[recovery](architecture.md#durable-admission-and-recovery).

## One CPU slot, one I/O slot, one stream

1. A1 prints a fixed five-integer array. The host verifies that exact input.
   The [provider](../tests/deepseek/provider.rs) ignores Hocket's generated
   prompt. Its only inputs are a fixed instruction and the synthetic array.
2. B enters the same scheduler when the HTTP transport first takes the request
   body. B writes five bytes to a file and checks the byte count.
3. The host caps the response at 8 KiB and requires one finished assistant
   answer. It checks a JSON object of at most 64 bytes with exactly one
   integer field and verifies the sum against A1. Only the normalized number
   goes to `llm.txt`. The adapter copies it to a fixed filename in A2's
   directory. A fixed `awk` program doubles it and the test requires 28.

Run from the repository root on macOS or Linux with the
[build prerequisites](../CONTRIBUTING.md#build-and-run) and POSIX utilities.

```sh
cargo test --locked -p hocket-tests --test deepseek_workflow -- --nocapture --test-threads=1
```

The loopback fixture gates its reply on B's terminal event. This checks
ordering by construction. It cannot estimate provider latency. Separate
cases hold the response past a 500 ms scheduler timeout, cancel during the
request, cancel a local FIFO waiter behind a reserved stream, return HTTP 429,
return a wrong sum and exceed the body cap. Only local saturation makes
zero HTTP requests. All six check that A never resumes, A2 never runs, no
answer is saved and the ledger drains.

### Optional single paid request

Build without credentials. For a run authorized by the account owner, inject
`DEEPSEEK_API_KEY` through a local secret manager into the test executable's
environment only. Keep it out of shell history, arguments, files, tracing and
CI. Use the executable path printed by Cargo in place of `TEST_BINARY`.

```sh
cargo test --locked -p hocket-tests --test deepseek_workflow --features deepseek-live --no-run
TEST_BINARY --ignored --exact live_deepseek --nocapture
```

This ignored test makes one [HTTPS chat completion](https://api-docs.deepseek.com/api/create-chat-completion/)
with `deepseek-flash`, [JSON output](https://api-docs.deepseek.com/guides/json_mode/),
thinking disabled, no streaming, 32 output tokens maximum, no proxy, redirects
or retries, a 5 s connect timeout and a 20 s scheduler call timeout. The live
client never waits for B. A missed overlap fails the test after printing
`B_completed_in_window=false`.
The client reports aggregate token counters when available. Check
[account-wide limits](https://api-docs.deepseek.com/zh-cn/quick_start/rate_limit/)
and [pricing](https://api-docs.deepseek.com/zh-cn/quick_start/pricing/) before
any further runs. The scale driver has no network provider.

### Reading a trace

Times share one monotonic origin per sample. The client window starts on the
first request body poll and ends at response EOF, before validation. This
excludes stream queueing, Hocket's required `llm_wait_ms=1`, connection setup
and pool waits. It measures the client boundary. Transport buffering and
runtime wakeups separate these observations from wire or server times by an
unknown amount. Printed milliseconds round to 0.001 ms. The overlap check
uses unrounded times and requires B's terminal event before EOF.

Command timestamps bracket the executor, including output capture. Ledger samples
show global usage. A's state events report that task's published leases at
subscriber receipt, which may lag the transition.

One gated loopback sample on the host below gave the following trace.

```text
Loopback relative_ms CPU/IO/deepseek cap=1/1/1
0.995 A admitted task=[0, 0, 0]
1.196 A provisioning task=[1, 1, 0]
1.741 A provisioning task=[1, 1, 0]
1.802 A1_start ledger=[1, 1, 0] queued=0
1.844 A running task=[1, 1, 0]
5.602 A1_end ledger=[1, 1, 0] queued=0
5.665 A suspended_llm task=[0, 0, 0]
5.668 A suspended_llm task=[0, 0, 1]
8.361 body_poll ledger=[0, 0, 1] queued=0
8.378 B_submit ledger=[0, 0, 1] queued=0
8.918 B_start ledger=[1, 1, 1] queued=0
14.637 B_end ledger=[1, 1, 1] queued=0
15.193 B_completed ledger=[0, 0, 1] queued=0
15.532 response_eof ledger=[0, 0, 1] queued=0
15.653 A suspended_llm task=[0, 0, 0]
15.757 A running task=[1, 1, 0]
16.214 A completed task=[0, 0, 0]
16.853 A2_start ledger=[1, 1, 0] queued=0
22.501 A2_end ledger=[1, 1, 0] queued=0
23.008 drained ledger=[0, 0, 0] queued=0
Loopback B_completed_in_window=true client_window_ms=7.171
```

## Two CPU slots, two I/O slots, 16 simulated streams

The [paired experiment](../tests/deepseek_scale.rs) runs real A1, A2 and Git
commands. Both arms use the same fixed input and checked output, a 1 ms
pre-call timer and a 20 ms local timer per simulated call. The timers may
overshoot. There is no HTTP traffic, 429 or retry in these batches. The
[earlier 200 ms mock benchmark](benchmarks.md#waiting-for-a-model) uses a
different workload and is excluded.

- **Hold** waits inside the test command executor after A1, retaining both
  compute leases. It reserves a stream from the same ledger and drops it
  before writing the checked sum. The compute leases cover that write.
- **Release** uses Hocket's normal LLM step. It drops both compute leases
  before acquiring the stream and reacquires them after writing the sum.
  This comparison includes the scheduler's suspension and resumption costs.

The single-thread Tokio driver queues all N first stages before yielding.
Once the first two submitted tasks are both inside the simulated call, the
driver submits `git -C fixture diff --quiet HEAD -- README.md` at FIFO position
**N + 1**. Each arm uses the same one-file Git fixture layout in a fresh
temporary directory. A2 tasks enter in original order after Git as their A
tasks complete. One successful batch therefore executes 2N + 1 scheduler
tasks. CPU and I/O refer to scheduling slots. The OS can schedule other work.

```sh
python3 scripts/deepseek_scale.py 1024 > paired.jsonl
python3 scripts/deepseek_scale.py > all-sizes.jsonl
```

The [driver](../scripts/deepseek_scale.py) starts a fresh test process per arm, alternating hold-first,
release-first and hold-first. The full run uses six sizes and can take
several minutes. Run on a quiet host with room for temporary outputs.

## Offline results

The [test code](https://github.com/yorkiemakoto/hocket/tree/3aceeafeed9799c934ee5c01d8a82a47f391d2f9/tests)
ran on macOS 27.0 arm64, Apple M6, 12 logical CPUs and 32 GiB of memory,
with Rust 1.100.0 in the test profile and Git 2.54.0. The baseline was
[`0af8796`](https://github.com/yorkiemakoto/hocket/commit/0af8796249644d98fa44ee14edb9e64e83175823).
The host was shared. Load rose during the 1,024-workflow runs, especially
pair 3. Local build and test work overlapped parts of the experiment.
We paused between tiers and ran both arms of the 4,096 tier at lower
priority (`nice -n 18`). The driver now passes only build and path variables
to child processes. The recorded series used the existing environment.
All 36 measured runs are included. Initial smoke checks and a separate
32-workflow verification of the driver's environment settings are outside
this series.

### Git after 1,024 submissions

![Offline median Git wait was 23.63 s holding slots and 3.53 s releasing them. All six Git checks succeeded.](images/deepseek-git.svg)

When Git entered the FIFO, both arms had all 1,024 first stages submitted, two active
waits, two streams occupied, two CPU and two I/O slots in use, no completed
tasks and no stream queue. Hold had 1,022 admitted tasks and no suspended
tasks. Release had 1,020 admitted and two suspended. Git took the same FIFO
position in every run. Each arm completed 3,072 of 3,072 workflows.

Times are seconds except for time at peak. Start and finish measure from
Git submission to entry into the command executor and to observed terminal
success. The final column gives the peak number of simultaneous simulated
calls and the total milliseconds spent at that peak.

| Pair and arm | Git start | Git finish | Batch | OK/s | p50 | p95 | MiB | Peak / ms |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| 1 hold | 17.29 | 17.31 | 22.15 | 46.2 | 19.09 | 21.88 | 12.5 | 2 / 10782.2 |
| 1 release | 3.53 | 3.55 | 7.13 | 143.6 | 5.40 | 6.95 | 12.7 | 11 / 2.1 |
| 2 release | 2.35 | 2.37 | 6.68 | 153.3 | 4.22 | 6.41 | 12.6 | 13 / 8.0 |
| 2 hold | 23.63 | 23.79 | 37.16 | 27.6 | 31.17 | 36.66 | 12.3 | 2 / 10376.8 |
| 3 hold | 25.07 | 25.25 | 54.10 | 18.9 | 37.07 | 52.45 | 12.2 | 2 / 9757.8 |
| 3 release | 16.46 | 16.50 | 43.16 | 23.7 | 29.37 | 42.00 | 11.2 | 6 / 7.2 |

These are the ranges across the three pairs. The [scale table](#scale)
gives the medians.

| Arm | Git start | Git finish | Batch | OK/s | p50 | p95 | MiB |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| hold | 17.29–25.07 | 17.31–25.25 | 22.15–54.10 | 18.9–46.2 | 19.09–37.07 | 21.88–52.45 | 12.2–12.5 |
| release | 2.35–16.46 | 2.37–16.50 | 6.68–43.16 | 23.7–153.3 | 4.22–29.37 | 6.41–42.00 | 11.2–12.7 |

### Scale

![Median offline batch duration in seconds, from 32 through 4,096 workflows, with both axes on log scales.](images/deepseek-scale.svg)

All 36 Git checks and 36,288 workflows succeeded. No leases, queued stream
waiters or task worktrees remained after shutdown. The test also removed
each temporary root, including logs and ownership records.

The busiest sample used 15 of 16 streams. The maximum overlap was 14
simulated calls. A stream also covers the 1 ms pre-call timer. At Git
submission in every tier, Hold had N − 2 admitted tasks and Release had
N − 4. Both arms had two waits in progress and no stream waiters.

Each row gives the median of three runs, except the last column, which
shows the range of simulated wait peaks. Batch time runs from the first
submission to the last observed terminal event, including Git. OK/s counts
successful workflows per batch second. Each workflow runs from its A1
submission to its A2 terminal event. p50 and p95 use nearest rank within
each arm. MiB is the test process's peak resident memory before removing
the temporary root, excluding child processes.

| N | Arm | Git start | Git finish | Batch | OK/s | p50 | p95 | MiB | Peaks |
| ---: | --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| 32 | hold | 0.52 | 0.55 | 0.66 | 48.2 | 0.61 | 0.66 | 8.1 | 2 |
| 32 | release | 0.06 | 0.07 | 0.16 | 195.8 | 0.12 | 0.16 | 8.4 | 10–12 |
| 128 | hold | 2.35 | 2.39 | 2.84 | 45.0 | 2.65 | 2.83 | 8.6 | 2 |
| 128 | release | 0.27 | 0.28 | 0.66 | 194.0 | 0.47 | 0.64 | 8.8 | 12 |
| 256 | hold | 3.94 | 3.95 | 4.87 | 52.6 | 4.38 | 4.82 | 9.3 | 2 |
| 256 | release | 0.57 | 0.58 | 1.34 | 191.1 | 0.97 | 1.30 | 9.5 | 10–12 |
| 512 | hold | 8.35 | 8.38 | 10.33 | 49.6 | 9.23 | 10.22 | 10.2 | 2 |
| 512 | release | 1.45 | 1.47 | 3.31 | 154.6 | 2.39 | 3.21 | 10.5 | 10–11 |
| 1,024 | hold | 23.63 | 23.79 | 37.16 | 27.6 | 31.17 | 36.66 | 12.3 | 2 |
| 1,024 | release | 3.53 | 3.55 | 7.13 | 143.6 | 5.40 | 6.95 | 12.6 | 6–13 |
| 4,096 | hold | 79.65 | 79.67 | 95.23 | 43.0 | 86.10 | 94.63 | 24.0 | 2 |
| 4,096 | release | 8.82 | 8.83 | 20.87 | 196.3 | 14.70 | 20.18 | 24.2 | 13–14 |

[Per-run measurements and snapshots](deepseek-samples.jsonl) use monotonic
microseconds. `first_submit_us`, `git_submit_us` and `samples[].at_us` share
one origin per arm. Git start and finish are offsets from Git submission.
Snapshots cover the initial burst, Git submission, start and finish, each
quarter of workflow completions and shutdown. Submitted, admitted,
suspended and completed counts refer to scheduler tasks. `waiting` counts
only calls inside the timer. `observed_streams` samples occupancy at each
call entry. `peak_waits` uses every half-open timer interval, with ends
before starts at equal timestamps. `at_peak_us` sums all spans at the peak.
Timer overshoot, filesystem activity and host contention affect these
results. No measured value estimates real provider performance.
