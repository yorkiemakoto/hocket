# Command → model → command validation

The [DeepSeek API measurements](deepseek-live.md) cover a one-slot
command chain and paired batches using two CPU and two I/O slots.
The report includes the client request intervals, Git timings and token
counts. The local fixtures and historical timer results below are separate.
The [higher stream limit follow-up](deepseek-streams.md) has only local
loopback evidence. Its [audit](deepseek-streams.md#auditing-future-pairs)
separates workflow latency from HTTP overlap.

In [three offline pairs](#git-after-1024-submissions) on a shared host, Git
was submission 1,025. Median time to enter the executor was 23.63 seconds
with slots held during the simulated wait and 3.53 seconds with slots
released. All six Git checks passed. At most 13 of the 1,024 simulated
calls overlapped in any of those runs.

The [test adapter](../tests/deepseek_workflow.rs) uses Hocket's in-memory
scheduler and `TokioCommandExecutor` on temporary plain directories. The
[daemon](limitations.md#model-and-command-behavior) still uses a mock.
Hocket runs a model step after the command list, then reacquires both
slots to resume. Checkout removal runs after both slots are released.
The adapter submits A2 as a new task after A completes.
There is no durable continuation, restart test, artifact export or change
to [recovery](architecture.md#durable-admission-and-recovery).

## One CPU slot, one I/O slot, one stream

1. A1 prints a fixed five-integer array. The host verifies that exact
   input. The [provider](../tests/deepseek/provider.rs) ignores Hocket's
   generated prompt. It sends only a fixed instruction and the array.
2. B enters the same scheduler after the loopback server parses the request.
   The optional HTTPS test instead triggers B on the client's completed
   request flush. B writes five bytes and checks the byte count.
3. The host caps the response at 8 KiB and checks the model, usage and one
   finished assistant answer. Its content must be a JSON object of at most
   64 bytes with exactly one integer field, `sum`, equal to the sum of A1.
   Only the normalized number goes to `llm.txt`. The adapter copies that
   file to a fixed name in A2's directory. A fixed `awk` program doubles
   the number and the test requires 28. Model text never forms a command
   or path.

Run from the repository root on macOS or Linux with Git, POSIX utilities
and the [build prerequisites](../CONTRIBUTING.md#build-and-run).

```sh
cargo test --locked -p hocket-tests --test deepseek_workflow --test deepseek_scale -- --nocapture --test-threads=1
```

The gated fixture waits for B's terminal event before replying. It checks
ordering by construction. An immediate fixture also runs without the gate
and reports whether B finished in time. Every fixture opens its gate on
shutdown and joins the server. The failure cases cover a 500 ms scheduler
timeout, cancellation during the request, cancellation in the local stream
FIFO, simulated HTTP 429, invalid envelopes or usage, an oversized response
and malformed answers including `[14]`, duplicate or extra fields, strings,
floats and a wrong sum. Only local saturation sends zero requests. Each
failure checks for no resume, no saved answer, no A2 and a drained ledger.
Hocket retains failed worktrees for diagnosis and removes cancelled ones.
The harness removes the entire temporary root after each case.

### Reading a trace

One monotonic clock serves each run. The [HTTP transport](../tests/deepseek/transport.rs)
uses a fresh connection per request. `request_write_started` records the
first bytes accepted by the stream, possibly just headers.
`request_flushed` follows successful
writes of the entire fixed-length HTTP/1.1 body and a successful flush on
the TCP or TLS stream. `response_headers` records status receipt and
`response_eof` marks HTTP body completion before validation. The measured
interval excludes the stream queue, Hocket's 1 ms pre-call wait and
connection setup. There is no pool. Buffering and runtime wakeups separate
these observations from wire times and server receipt by an unknown amount.
The earlier first body poll did not establish a send boundary.

B submission is timed just before calling the scheduler. Command times
bracket executor calls including output capture. A2 starts after its file
copy. Ledger samples show global usage. A's events show the task's published
leases at subscriber receipt, which can lag the transition. The check uses
unrounded times and requires B's terminal event before EOF. The trace rounds
to 0.001 ms.

This gated trace and the ungated example below were recorded at
[`3afe163`](https://github.com/yorkiemakoto/hocket/commit/3afe16389c2632a6db1466a3b52a264dedb446ae),
before the additional first-write marker.

```text
Loopback relative_ms CPU/IO/deepseek cap=1/1/1
1.486 A admitted task=[0, 0, 0]
1.697 A provisioning task=[1, 1, 0]
2.238 A provisioning task=[1, 1, 0]
2.280 A1_start ledger=[1, 1, 0] queued=0
2.323 A running task=[1, 1, 0]
7.895 A1_end ledger=[1, 1, 0] queued=0
8.018 A suspended_llm task=[0, 0, 0]
8.020 A suspended_llm task=[0, 0, 1]
10.714 request_flushed ledger=[0, 0, 1] queued=0
10.961 fixture_parsed ledger=[0, 0, 1] queued=0
10.998 B_submit ledger=[0, 0, 1] queued=0
11.647 B_start ledger=[1, 1, 1] queued=0
20.321 B_end ledger=[1, 1, 1] queued=0
20.790 B_completed ledger=[0, 0, 1] queued=0
21.015 response_headers ledger=[0, 0, 1] queued=0
21.039 response_eof ledger=[0, 0, 1] queued=0
21.157 A suspended_llm task=[0, 0, 0]
21.256 A running task=[1, 1, 0]
21.592 A completed task=[0, 0, 0]
22.079 A2_start ledger=[1, 1, 0] queued=0
27.935 A2_end ledger=[1, 1, 0] queued=0
28.578 drained ledger=[0, 0, 0] queued=0
Loopback B_completed_in_window=true client_window_ms=10.325
```

In the separate ungated run the flush was at 10.415 ms, parsing at 10.533,
B submission at 10.580 and EOF at 10.671. B started at 11.015 and completed
at 17.900 ms, **outside** the window. Neither fixture estimates remote
latency.

## Optional paid tests

Build both ignored tests without credentials.

```sh
cargo test --locked -p hocket-tests --features deepseek-live --test deepseek_workflow --test deepseek_scale --no-run
```

Only after authorization, have a local secret manager inject
`DEEPSEEK_API_KEY` into the chosen test executable's environment. Keep
credentials out of Cargo, CI, arguments, logs, files and tracing. Both
tests reject CI. Use the matching binary path printed by Cargo. Select
**one** invocation per approval.

| Purpose | Invocation | Required settings |
| --- | --- | --- |
| Single sample | `WORKFLOW_BINARY --ignored --exact live_deepseek --nocapture` | `HOCKET_DEEPSEEK_OPT_IN=single`, `HOCKET_REQUESTS=1`, one stream |
| One two-arm tier | `SCALE_BINARY --ignored --exact live_pair --nocapture` | `HOCKET_DEEPSEEK_OPT_IN=pair`, `HOCKET_N` of 32, 128, 256, 512 or 1024, `HOCKET_REQUESTS` exactly twice N, `HOCKET_FIRST` of `hold` or `release`, `HOCKET_STREAMS` from 2 to 16 |

The separate [higher-cap opt-in](deepseek-streams.md#optional-higher-limits)
requires explicit approval, a cumulative spending check and additional
host capacity. The ordinary modes never enable it.

The [preflight](../tests/deepseek/limits.rs) also requires the following
positive integer settings for either mode. There are no default spending
limits or rates.

- Set `HOCKET_FREE_STREAMS` to verified spare capacity across the shared
  account. It must exceed the selected stream cap. Check [account limits](https://api-docs.deepseek.com/zh-cn/quick_start/rate_limit/)
  and allow for other users. The test cannot verify account state.
- Supply upper rates from [pricing](https://api-docs.deepseek.com/zh-cn/quick_start/pricing/)
  as nano-CNY per token in `HOCKET_MISS_NCNY`, `HOCKET_HIT_NCNY` and
  `HOCKET_OUTPUT_NCNY`. Set `HOCKET_BUDGET_MICRO_CNY` to at most the remaining
  authorization in **micro**-CNY, rounded down. Track cumulative use across
  invocations separately. Before any call the test requires
  `requests × (512 × max(miss, hit) + 32 × output) ≤ 1000 × budget`.
  This estimate assumes a conservative input ceiling for the fixed prompt.
  Input counts are checked on return. The estimate cannot enforce a
  provider-side billing limit.

Before any paid request, the harness builds and checks a private
[Git fixture](../tests/deepseek/git.rs). A pair checks **both** repositories
before starting either arm clock. Setup starts with an empty environment,
a private home, `PATH=/usr/bin:/bin`, `LANG=C` and system and global Git
configuration disabled. Preflight and timed checks use the same symlink
layout, fixed Git command and `TokioCommandExecutor` with a clean environment
and the same Git configuration restrictions. Setup or diff failure stops
the run before any request. The timed Git task still runs at its usual
submission position.

Both arms use the same fixed [chat completion](https://api-docs.deepseek.com/api/create-chat-completion/)
at `https://api.deepseek.com/chat/completions` with `deepseek-flash`,
[JSON output](https://api-docs.deepseek.com/guides/json_mode/), thinking
disabled, no streaming, at most 32 output tokens, a 5 s connect limit
and a 20 s client timeout. There is no proxy, redirect, retry or reply
gate. An unrecognized returned model, missing or inconsistent cache counts,
input above 512 tokens or output above 32 fails the run. The single sample
also fails on missed B overlap after reporting the result.

### One paid pair

The [scale test](../tests/deepseek_scale.rs) uses the two-slot protocol
below. It shares one request allowance across two sequential arms in one
process, each with a fresh scheduler and repository. Both await the same
provider asynchronously. Both include the same 1 ms pre-call step required
by Hocket. The 20 ms offline timer is disabled. Git enters only when the
first two submitted workflows have both flushed requests still in flight.
If that overlap is missed, the attempt fails. No response is extended.

A failure, including HTTP 429, interrupts the arm and prevents the next
arm. Additional stops include a process peak RSS of 256 MiB sampled before
a call, a 35 s event gap, a lost event or a 30 minute arm deadline. Already
sent calls may incur charges. No tier starts automatically. Check errors,
headroom, host pressure, usage and remaining budget after a single sample
and after each tier before separately authorizing more. For repeated
comparisons, alternate the first arm and retain every attempt.

Each `PAIR` record contains a [redacted call list](../tests/deepseek/calls.rs)
in submission order. Monotonic microseconds share the arm's origin.

- `samples` separates submitted tasks, admitted queue, CPU and I/O leases,
  suspended tasks, stream use and queue, provider calls in progress
  (`waiting`), flushed requests (`http_inflight`) and terminal counts.
  `stream_wait_us`, `stream_acquired_us` and `stream_released_us` mark
  observations of stream changes. Hold records them directly. Release
  observes published task events, including terminal cleanup on failure.
- `entered_us` to `end_us` includes connection and validation. `unsent`
  counts rows with neither a successful write nor response evidence.
  `first_write_us` marks possible exposure to charges. `missing_flush`
  and `missing_eof` count missing boundaries among possibly sent calls.
  `response_without_flush` identifies the subset with a response. Response
  headers arriving before flush stop new requests. The client still tries
  to decode usage and rejects the result even if a later flush succeeds.
- `flushed` and `eof` are independent event counts. Only ordered
  `flushed_us` to `eof_us` intervals (`eof_windows`) determine `eof_peak` and cumulative
  `eof_peak_us`. `http_peak` also counts flushed requests that end in
  failure or cancellation, using their end time when EOF is missing.
  Overlap uses half-open intervals, at microsecond resolution.
- `ok` counts observed successful workflows. `errors` includes all
  unfinished workflows on a stop. Empty percentiles are null. Check
  `stopped`, `lagged`, status, HTTP 429, retry and cleanup counters.
  On a large failure the observer drains events while the harness cancels
  excess tasks before bulk shutdown. Any lost broadcast or missing terminal
  event sets `timeline_complete=false` and disqualifies the arm. An intact
  event timeline can still describe a failed arm.
  Failed worktrees counted before removal are included in `worktrees_left`.
  Peak RSS includes earlier work in the same process.
- Token sums and `known_estimate_ncny` include validated usage even for
  a response with a missing flush. They are null if no usage was accepted.
  Each possibly sent call without usage adds one to `unknown_usage` and
  sets `cost_unknown=true`. Incomplete or out-of-order timing or missing
  usage sets `http.complete=false`, leaves `total_estimate_ncny` null and
  disqualifies the arm. Estimates use supplied rates. Loopback runs have
  no prices. Neither the estimate nor the pair reservation is a bill.

### Offline regression evidence

Run the two default test targets above. These fixture counts are synthetic
and separate from the historical measurements below.

| Check | Before this revision | Current offline result |
| --- | --- | --- |
| [Mixed missing boundaries](../tests/deepseek/calls.rs) | One 200 response with usage but no flush offset an interrupted flushed call. EOF and unknown usage both read 0. | One EOF, one unknown usage, zero complete intervals. The accepted 10 input and 5 output tokens remain visible. |
| [Git isolation](../tests/deepseek_scale.rs) | An external synthetic index was written. Hold reached 8 EOFs before Git failed. | Both arms passed 8/8 in an isolated child with injected Git overrides. The external index, configuration and directory stayed unchanged. A dirty second repository stopped both arms with zero requests. |
| [Shutdown after simulated 429](../tests/deepseek_scale.rs) | At 1,024 submissions, an immediate 429 produced two lost events in one Hold run. Loss varied by schedule. | The regression gates 429 until Git submission, forcing 1,025 tasks per arm. Both arms observed all 1,025 terminal events, zero lost events, zero successful workflows and zero outstanding leases. Both arms failed as required. |

The tests also cover a 250 ms local client timeout, missing flush notification,
out-of-order events, normal responses, all five preflight plans, missing
opt-in, CI rejection, request and budget limits and overlap accounting.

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
driver appends `git -C fixture diff --quiet HEAD -- README.md`. Git is
**submission N + 1** in both arms at every tier. The number still waiting
for first dispatch differs because Release has already freed slots.
Each arm uses the same one-file Git fixture layout in a fresh temporary
directory. A2 tasks enter in original order after Git as their A tasks
complete. A2 can overlap an already dispatched Git. Resuming A competes
directly for compute slots before cleanup, outside the first-dispatch FIFO.
One successful batch therefore executes 2N + 1 scheduler tasks. CPU and I/O
refer to scheduling slots. The OS can schedule other work.

```sh
python3 scripts/deepseek_scale.py 1024 > paired.jsonl
python3 scripts/deepseek_scale.py > all-sizes.jsonl
```

The [driver](../scripts/deepseek_scale.py) starts a fresh test process per
arm, alternating hold-first, release-first and hold-first. The full run uses six sizes and can take
several minutes. Run on a quiet host with room for temporary outputs.

## Offline results

The [original timer code](https://github.com/yorkiemakoto/hocket/tree/3aceeafeed9799c934ee5c01d8a82a47f391d2f9/tests)
ran on macOS 27.0 arm64, Apple M6, 12 logical CPUs and 32 GiB of memory,
with Rust 1.100.0 in the test profile and Git 2.54.0. The baseline was
[`0af8796`](https://github.com/yorkiemakoto/hocket/commit/0af8796249644d98fa44ee14edb9e64e83175823).
The host was shared. Load rose during the 1,024-workflow runs, especially
pair 3. Local build and test work overlapped parts of the experiment.
We paused between tiers and ran both arms of the 4,096 tier at lower
priority (`nice -n 18`). The driver does not automate those pauses or the
priority change. It now passes only build and path variables to child
processes. The recorded series used the existing environment.
All 36 measured runs are included. Initial smoke checks and a separate
32-workflow verification of the driver's environment settings are outside
this series. The [original sample file](https://github.com/yorkiemakoto/hocket/blob/9de42ae575f34a009a1a4259160af069d0592720/docs/deepseek-samples.jsonl)
is unchanged. The figures and tables use only those timer records, which
predate the revised HTTP transport and Git preflight. The current Git
command adds an environment wrapper to disable external configuration.

### Git after 1,024 submissions

![Offline median Git wait was 23.63 s holding slots and 3.53 s releasing them. All six Git checks succeeded.](images/deepseek-git.svg)

At Git submission, each arm had submitted 1,024 first stages. Both had
two active waits, two streams occupied, two CPU and two I/O slots in use,
no completed tasks and no stream queue. Hold had 1,022 admitted tasks and
no suspended tasks. Release had 1,020 admitted and two suspended because
it had already dispatched two more tasks. Git was submission 1,025
in both arms and ranked 1,023 and 1,021
respectively among tasks awaiting dispatch. Both arms passed 3/3 Git checks
and completed 3,072/3,072 workflows.

Times are seconds except for time at peak. Start and finish measure from
just before Git submission to the call to the inner executor and to
receipt of terminal success, respectively. Start includes queueing, worktree
setup, creating the fixture link and sampling `git_start`. The timestamp
followed that snapshot by 142–274 µs in these six runs and 14–542 µs across
all 36 runs at all six sizes. It preceded process launch. Finish
includes cleanup and event delivery. The last column shows simultaneous
simulated calls at peak and total milliseconds at that peak.

| Pair and arm | Git start | Git finish | Batch | OK/s | p50 | p95 | MiB | Peak / ms |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| 1 hold | 17.29 | 17.31 | 22.15 | 46.2 | 19.09 | 21.88 | 12.5 | 2 / 10782.2 |
| 1 release | 3.53 | 3.55 | 7.13 | 143.6 | 5.40 | 6.95 | 12.7 | 11 / 2.1 |
| 2 release | 2.35 | 2.37 | 6.68 | 153.3 | 4.22 | 6.41 | 12.6 | 13 / 8.0 |
| 2 hold | 23.63 | 23.79 | 37.16 | 27.6 | 31.17 | 36.66 | 12.3 | 2 / 10376.8 |
| 3 hold | 25.07 | 25.25 | 54.10 | 18.9 | 37.07 | 52.45 | 12.2 | 2 / 9757.8 |
| 3 release | 16.46 | 16.50 | 43.16 | 23.7 | 29.37 | 42.00 | 11.2 | 6 / 7.2 |

Across the three pairs, median time to start and finish was 23.63 s and
23.79 s for Hold, 3.53 s and 3.55 s for Release. The ranges below show
variation in elapsed times on the shared host, especially in the third
pair. The records contain no system load readings.

| Arm | Git start | Git finish | Batch | OK/s | p50 | p95 | MiB |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| hold | 17.29–25.07 | 17.31–25.25 | 22.15–54.10 | 18.9–46.2 | 19.09–37.07 | 21.88–52.45 | 12.2–12.5 |
| release | 2.35–16.46 | 2.37–16.50 | 6.68–43.16 | 23.7–153.3 | 4.22–29.37 | 6.41–42.00 | 11.2–12.7 |

### Scale

![Median offline batch duration in seconds, from 32 through 4,096 workflows, with both axes on log scales.](images/deepseek-scale.svg)

All 36 Git checks and 36,288 workflows succeeded. No leases, queued stream
waiters or task worktrees remained after shutdown. The test also removed
each temporary root, including logs and ownership records.

Peak simultaneous simulated waits reached 13 at 1,024 and 14 across all
six tiers. The highest observed stream occupancy was 15 of 16. A stream
also covers the 1 ms pre-call timer. At Git submission in every recorded
tier, Hold had N − 2 tasks pending dispatch and Release had N − 4. Both
arms had two waits in progress, two CPU slots, two I/O slots and two
streams occupied, no stream waiters and no completed tasks. Each row
represents three successful Git checks and 3 × N successful workflows.

Each row gives the median of three runs, except the last column, which
shows the range of simulated wait peaks. Batch time runs from the first
submission through terminal event processing and the final quartile
snapshot, including Git and excluding shutdown. OK/s counts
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
The file contains summaries and snapshots. It omits the individual
durations needed to reconstruct per-run percentiles and peak spans.
Timer overshoot, filesystem activity and host contention affect these
results. No measured value estimates real provider performance.
