# What happens when every developer submits long and short work?

[Inputs and stopping rules](../scripts/bench/repair/scale/PROTOCOL.md) ·
[Per-arm and per-developer tables](repair-scale/rounds.md) ·
[Scale archive](repair-scale/) · [Independent follow-up](repair-extension/rounds.md) ·
[4,096 and 10,000 archive](repair-extension/) · [Key-only comparison](repair-mapping/rounds.md) ·
[Contention retest](repair-contention/rounds.md)

**At 10,000 repairs and four mixed producers**, planned busy Git p95
was **447 ms on asyncio and 496 ms on Hocket**. Both passed the one-second
target. Fixed measured 3,273 ms in its limited observation. **795 of
20,000 Hocket repairs (3.975%)** waited more than eight minutes
for their first command. These are shared-client driver measurements.
See the [installed SDK study](repair-client.md) for the actual HTTPX path.

The gain here belongs to a shared client queue. Grouping an actual bulk
submission and rotating its tail let later calls from the **same developer**
make progress. Bypassing the queue and putting all calls into one fresh
FIFO per developer both left substantial backlogs. These measurements
establish neither a daemon guarantee nor a general speed ranking.

## Four mixed producers at 2,048 repairs

![Two releasing paths around 400 ms. Fixed workers above two seconds.](repair-scale/capacity.svg)

Each path used the same two permits, developer keys and batch rotation.
The primary clock starts at **planned arrival**, before the client queue,
and ends at successful terminal observation including cleanup. Git 0
is separate. All timed checks were busy. To pass, each of two complete
rounds and their raw pool need p95 strictly below one second, at least
100 busy probes per round and full success. Each round has a shared
backlog. Fixed has one observation and no two-round verdict.

| Path | Planned p50 / p95 / p99, ms | Actual p95, ms | <1 s | Burst / paced p95, ms | Digest p95, ms | Repairs/s | Last repair, s |
|---|---:|---:|---:|---:|---:|---:|---:|
| asyncio | 279.686 / 402.473 / 473.739 | 401.983 | 560/560 | 435.828 / 395.898 | 515.030 | 23.121 | 89.169 |
| Hocket | 273.400 / 403.899 / 489.724 | 402.604 | 560/560 | 481.532 / 388.490 | 498.660 | 22.948 | 89.282 |
| Fixed, one run | 1328.749 / 2345.919 / 2811.560 | 2343.848 | 98/280 | 2119.971 / 2383.110 | 2424.912 | 4.169 | 491.206 |

Both releasing paths passed. Hocket's planned p95 was 7.653 ms lower
on seed 1 and 9.307 ms higher on seed 2. Hocket finished sooner for
272 of 560 matching Git IDs. It had higher burst p95 and lower paced
p95 in both runs. The shared queue dominated latency. Its p95 was
352.339 ms for asyncio, 350.439 ms for Hocket and 2294.286 ms for fixed.
Only Hocket crossed a loopback HTTP boundary. Its dispatch-to-ack p95
was 0.370 ms. The Python paths recorded local handoff at dispatch.
Marginal p95s do not add, and these observations cannot attribute the
small total gap to transport.

The oldest first command still waited **88.701 / 88.792 / 490.843 s**
in the same order. Every producer finished at least 349 / 351 / 59
repairs by 64 s. The longest gap through the last completed repair was
0.425 / 0.496 / 0.801 s. No starvation was observed through completion.
Two permits bound concurrent starts, leaving the tail of the submitted
batch in memory. These times do not bound waits under sustained arrivals.

### The original series stopped at 4,096

Hocket completed the first 4,096 repairs in 194.813 s. Its planned p95
was 432.416 ms. During the matching asyncio run the host crossed the
[load stop](../scripts/bench/repair/scale/PROTOCOL.md#serial-matrix-and-limits)
for 30 consecutive samples. The [rejected trial](repair-scale/4096-1-batch-4-async.json.gz)
has 4,014 correct repairs, 73 queued stages and nine interrupted in flight.
Its 534/536 timely Git completions and 539.694 ms p95 cannot qualify it.
All 82 unfinished repairs remain in the denominator. The temporary root
was removed. Final lease state is unknown. **No 4,096 verdict or 10,000
run in this series.** No failed observation was replaced.

### Missing work and last observed events

The verifier prints the following counts from the original stopped
series and the independent fixed windows. All timestamps are seconds
since planned zero. Missing fixes include both never-created rows and
rows with no completion. All planned Git checks including Git 0 and
all digests were received and completed in these three observations.

| Series and path | Repairs done / planned | No read entry | Unfinished | Absent fix rows | Git / digest plans | Last success | Last observed release |
|---|---:|---:|---:|---:|---:|---:|---:|
| Original 4,096 asyncio | 4,014 / 4,096 | 62 | 82 | 70 | 537 / 134 | 241.226386 | 241.246236 |
| Follow-up 4,096 fixed | 494 / 4,096 | 3,602 | 3,602 | 3,602 | 537 / 134 | 143.575004 | 143.575475 |
| Follow-up 10,000 fixed | 1,151 / 10,000 | 8,849 | 8,849 | 8,849 | 1,305 / 326 | 335.180635 | 335.180695 |

At the host stop, 62 reads and 11 fixes had no dispatch. Eight reads
and one fix had dispatch but no successful terminal observation. A
suspended read can already have released its permit. The last health
sample at 241.245411 s preceded the final recorded release. These are
lower bounds on waiting for the undispatched reads. The exact shutdown
instant, final waits and eventual outcomes are unknown. The two fixed
windows intentionally drained already dispatched work.

## Independent capacity follow-up

The [follow-up](../scripts/bench/repair/scale/EXTENSION.md) froze new
permutations, seeds 3 and 4, and a stricter initial quiet check before
the next measurements. It shares the original 2,048 capacity evidence.
It contains no repeated seed from the stopped series. These comparisons
stand separately. All four new 4,096 releasing runs cleared 19 repairs/s
and stayed below 74 MiB sampled RSS. Both the 14 repairs/s floor and
the 450 MiB scaled RSS ceiling allowed the 10,000 step.

| Repairs | Path | Planned p50 / p95 / p99, ms | Actual p95, ms | <1 s | Burst / paced p95, ms | Digest p95, ms | Repairs/s |
|---:|---|---:|---:|---:|---:|---:|---:|
| 4,096 | asyncio | 341.078 / 729.898 / 1000.395 | 729.047 | 1,061/1,072 | 1039.544 / 663.343 | 852.140 | 19.754 |
| 4,096 | Hocket | 302.946 / 467.771 / 565.559 | 467.413 | 1,072/1,072 | 449.260 / 467.977 | 574.767 | 20.019 |
| 4,096 | Fixed window | 1374.691 / 2675.816 / 3221.533 | 2673.755 | 155/536 | 2565.205 / 2675.816 | 2730.700 | — |
| 10,000 | asyncio | 295.672 / 447.207 / 605.314 | 446.330 | 2,602/2,608 | 412.372 / 447.207 | 579.985 | 21.752 |
| 10,000 | Hocket | 303.523 / 495.558 / 774.312 | 494.681 | 2,598/2,608 | 471.643 / 496.390 | 604.198 | 19.979 |
| 10,000 | Fixed window | 1402.602 / 3273.249 / 4567.788 | 3271.121 | 395/1,304 | 2617.197 / 3284.228 | 3674.435 | — |

![Four producers share a client. At 10,000 asyncio and Hocket passed. Fixed left 8,849 waiting.](repair-extension/capacity.svg)

**At 4,096**, both releasing paths passed even though the asyncio burst
p95 exceeded one second. Hocket's p95 was lower in both orders, by
412.965 and 129.249 ms. It finished sooner on 664 of 1,072 paired IDs.
The median paired difference shrank from 89.851 to 6.678 ms. Total
elapsed changed direction. Hocket finished 7.884 s earlier on seed 3 and
2.390 s later on seed 4. The outer wait p95 was 645.730 vs 407.136 ms
for asyncio and Hocket. Even payload p95 differed, 64.635 vs 40.311 ms,
despite identical commands. This shared host varied in speed.

The oldest first waits were 214.936 s for asyncio and 206.647 s for
Hocket. The last repairs finished by 215.262 and 207.379 s, respectively.
Every producer completed at least 475 and 589 repairs by 128 s. Fixed
stopped taking new work at 143 s and drained by 143.575 s, with 494
successes and 3,602 still queued. Their first waits were already at
least 143.575 s. The table leaves full fixed throughput unreported.

**At 10,000**, both releasing paths passed, with **asyncio ahead** on
p95 and full throughput in both rounds. Hocket took 43.460 and 38.160 s
longer, and its p95 was 31.366 and 54.977 ms higher. Hocket still beat
asyncio on 673/1,304 matching IDs in the first round and 573/1,304 in
the second. Git 0 was received 10,001st and dispatched 10th / 6th on
asyncio, 11th / 11th on Hocket and 12th on fixed. Two timed Git calls
on asyncio and two on fixed were submitted more than 10 ms late. All
planned arrivals remained in the denominator.

- asyncio and Hocket respectively completed all 20,000 planned repairs
  across their two rounds. Maximum first waits were **462.069 and
  505.571 s**, with worst completion at **462.592 and 506.052 s**.
  The longest fix submission-to-entry waits were 1.962 and 2.789 s.
  By 320 s each developer had completed at least 1,652 and 1,567 repairs.
  Maximum gaps between repairs including startup were 0.538 and 0.502 s.
- Hocket had **491/10,000** first waits over 480 seconds on seed 3
  and **304/10,000** on seed 4. Count `read.start - read.due > 480000000`
  in microseconds, from planned zero through payload entry. Starting at
  `read.submit` gives the same counts. This interval includes client
  queueing, admission, setup and interpreter launch. It excludes command
  execution after entry. All these workflows later completed, so the
  observations show long waits without establishing starvation.
- Fixed observed one 335 s window. After drain, 1,151 workflows had
  finished by 335.181 s, with 8,849 still waiting. Every producer had
  made progress. Its eventual completion time and starvation behavior
  beyond cutoff are unknown. No scheduled short command was left
  unfinished in either fixed window.
- Peak sampled driver plus daemon RSS was 73.38 / 121.02 / 46.03 MiB
  for asyncio, Hocket and fixed. One-minute load reached 7.22 / 13.56 /
  16.15. Hocket additionally operated a daemon and retained task state.
  These samples cannot isolate a service cost or establish causal
  differences. See [the per-round data](repair-extension/rounds.md)
  for stage distributions, source waits, residuals and resource peaks.

No tested four-producer size crossed the pooled one-second p95 line on
either releasing path. This was a finite replay with a fixed arrival
rate for short commands. It establishes no maximum sustainable rate.
The larger batch increased the cost of waiting for a first start.
If that age matters, cap outstanding work per client before increasing
the batch size again. Measure backpressure from the original request
time and record rejected work. To compare runtimes more closely, repeat
the matched orders on a quiet dedicated host and test a separate SDK
transport with the same payload.

## Why the source boundary matters

[At 1,024](repair-fair.md), two simulated producers sharing one client
split repairs and checks into separate queues. Submission 1,025 was
dispatched second. No batch work took a new permit ahead of any of
the 1,440 waiting timed checks. In the 48-repair merged-key control,
all 60 timed checks exceeded a second. The 94.688 ms Hocket p95 applies
only to that two-source driver. Neither the SDK example nor the default
daemon was measured at that latency.

At 2,048, one developer sent its own batch and every later check. With
`FairQueue`, receipt 2,049 went out **4,079th** on both releasing paths,
after 2,048 reads and 2,030 returning fixes. Timed Git p95 was 112.377 s
for asyncio and 102.026 s for Hocket. Neither had a single success under
one second out of 280. With `BatchQueue`, receipt 2,049 went out second
on both paths. All 280 were under a second on each, with p95 of 121.011
and 184.150 ms. At four producers, dispatch positions ranged from 7 to
10. One paired seed and changing host load limit the single-source timing
comparison. The dispatch order directly documents the backlog.

![At 128 repairs the call ring helped one and four producers. Sixteen overwhelmed it.](repair-scale/boundary.svg)

*Each control is a single observation. All 56 timed Git arrivals count,
including any idle tail. Source keeps one fresh FIFO per producer.
Direct uses ordinary backend submission without the shared window.
Batch rotates actual submissions. With four producers bypassing the
queue, planned p95 was 2.633 s on asyncio, 2.652 s on Hocket and
30.047 s on fixed. No other process was submitting work to these backends.*

### Keeping the two bulk calls fixed and changing only their keys

In this [separate experiment](../scripts/bench/repair/scale/MAPPING.md)
dev0 and dev1 each sent 64 repairs in a single call, 28 timed Git
checks and seven digests. Git 0 was dev0's additional receipt 129.
Seed 0, the two batch boundaries, per-ID delays and schedule were
identical. The only input change within each policy was the key map.
The first letter is dev0's key and the second is dev1's. There was
one pre-arm pause for host load. No observed arm was repeated.

| Policy | Keys | Git p95, asyncio / Hocket / fixed, ms | Git 0 dispatch, same order |
|---|---|---:|---:|
| Direct | ab | 2575 / 2582 / 30409 | 129 / 129 / 129 |
| Source | ab | 5177 / 4329 / 29994 | 240 / 235 / 129 |
| Source | ba | 4313 / 4383 / 31156 | 229 / 233 / 147 |
| Source | aa | 4357 / 4398 / 30686 | 235 / 235 / 129 |
| Batch | aa | 212 / 235 / 1146 | 3 / 3 / 3 |
| Batch | ba | 240 / 266 / 1283 | 5 / 4 / 4 |
| Batch | ab | 225 / 230 / 1443 | 3 / 3 / 4 |

Both producers were busy. Exchanging their names could not move an
item through its own fresh FIFO. Keeping two identifiable calls inside
one key was enough for call rotation to help. All 56 timed Git commands
finished within one second on each releasing path under every batch
mapping. Digest p95 ranged from 188 to 276 ms across those six arms.
Fixed had a p95 above a second already at two producers here. These
21 observations stand apart from the scale and fan-in series.

[Per-producer permits and waits](repair-mapping/rounds.md#producer-detail)
show the trade. On Hocket with merged keys, dev1's first four permits
were 107, 109, 111 and 113 under source FIFO and 2, 5, 7 and 9 with
call rotation. Its short-command p95 from receipt to entry fell from
4,366 to 196 ms. Its read p95 on the same clock rose from 4,369 to
5,835 ms. In direct mode its short dispatch p95 was just 0.126 ms,
yet entry took 2,562 ms at p95. An early POST can move the backlog
inside the daemon. See the [raw order](repair-mapping/) for all turns.

### Increasing the number of active producers

The original 128-repair controls tested one, four and sixteen producers.
With call rotation, sixteen was the first of those widths at which both
releasing paths exceeded a second. Each later command had to wait for
service by its own developer. At that width even receipt 129 waited
for dispatch positions 46 and 47 on asyncio and Hocket.

The [experimental queue](../scripts/bench/repair/scale/REMEDY.md)
shares observed permit time between first turns of calls and work
already making progress, then between producers. Initial bulk calls
also get first turns. The rule never looks at the payload. These
[separate results](repair-contention/rounds.md) use one trial per cell
and the earlier controls. Each pair of columns shows the original
batch policy followed by the experiment. All 56 timed arrivals count.

| Producers | Path | Git p95, ms | Digest p95, ms | Oldest first wait, s | Repairs by 8 s |
|---:|---|---:|---:|---:|---:|
| 4 | asyncio | 356 → 90 | 473 → 70 | 6.077 → 5.956 | 128 → 128 |
| 4 | Hocket | 470 → 92 | 613 → 66 | 7.097 → 5.827 | 128 → 128 |
| 4 | Fixed | 2661 → 3408 | 2822 → 3362 | 31.879 → 31.978 | 26 → 25 |
| 16 | asyncio | 1676 → 427 | 2155 → 825 | 6.648 → 5.705 | 128 → 128 |
| 16 | Hocket | 1939 → 451 | 2204 → 940 | 7.697 → 5.861 | 126 → 128 |
| 16 | Fixed | 11545 → 10186 | 13078 → 9618 | 31.914 → 31.901 | 28 → 30 |

**Git 0 exceeded one second on both releasing paths at sixteen in the
follow-up.** It moved from 881 to 1,126 ms on
asyncio and from 993 to 1,228 ms on Hocket, dispatched 56th and 60th
in the follow-up. All subsequent timed Git checks on those two paths
were under a second. Fixed still had 0/56 under a second. One fixed
producer had no completed repair by 8 s, though it eventually finished
all eight. The policy can reward splitting calls and alter source shares.
The controls ran earlier under different host conditions. This experiment
stays outside the SDK and the primary results.

At sixteen producers there were only fourteen digest calls. All producers
had bulk and Git work, and two had no digest observation. A dash in
those per-producer cells means no sample.

## Try it

Use the [Python SDK](../sdk/python/README.md#rotate-through-calls-from-the-same-producer)
with a committed repository and a local daemon using the default Git backend.
The example submits two real bulk calls, then a one-off from each producer.
It prints acceptance order and terminal state.

```sh
python sdk/python/examples/batch_submit.py /path/to/repo
```

The optional [BatchQueue](../sdk/python/src/hocket/batches.py) gives each
active submission a turn within its developer's queue. Use
`put_batch_nowait(source, tasks)` for a finite batch of independent work,
`put_nowait(source, task)` for a single call and the same source with
`continuation=True` for follow-ups. The whole batch enters at once and
counts toward `qsize()`. The queue selects one item from a call and moves
the remaining items behind other ready calls. The first item of a new
call can still wait for all calls ahead of it. Splitting a batch into
thousands of individual calls defeats this grouping.

The underlying [FairQueue](../sdk/python/src/hocket/admission.py) shares a
two-start window according to observed permit time by developer. Among
ties it chooses the source with fewer active permits then rotates. It
alternates fresh work and continuations within the selected developer.
A permit returns on observed compute suspension or completion. The
Python fixed pool holds it through its timer and inline fix. The daemon
is unchanged and has no knowledge of these keys. Unrelated clients do not
share this ordering. No command contents, probe IDs, duration estimates
or future arrivals inform the decision.

## Reproduce and verify

The [measurement revision](https://github.com/yorkiemakoto/hocket/commit/3632ec3dab56e7fdb6e1491be5caf1d28980798d)
froze the ladder. The [key comparison](https://github.com/yorkiemakoto/hocket/commit/f6eb80256f5e6df731228584bf4a0a01e7648a89),
[contention follow-up](https://github.com/yorkiemakoto/hocket/commit/756fb65fa1b389db194924a6497b6a9ea741c77c)
and [capacity follow-up](https://github.com/yorkiemakoto/hocket/commit/add4f9c1ba827d21d19bbaa71e93d318871f6548)
were frozen separately before their respective trials. Use this branch's
verifier to read the archives without importing any scheduler or rerunning
commands. Python 3.9+ and its standard library suffice.

```sh
dir=scripts/bench/repair/scale
python3 -B "$dir/verify.py" docs/repair-scale --check
python3 -B "$dir/verify.py" docs/repair-extension --check
python3 -B "$dir/verify.py" docs/repair-mapping --check
python3 -B "$dir/verify.py" docs/repair-contention --check
python3 -B "$dir/test_scale.py"
python3 -B sdk/python/tests/test_batches.py
python3 -B scripts/bench/repair/fair/verify.py docs/repair-fair --check
python3 -B scripts/bench/repair/audit.py docs/repair-replay --check
```

For fresh measurements use the [offline prerequisites](repair-replay.md#quick-start)
and a new output directory each time. Use a private local loopback interface,
at least 1,200 file descriptors and at least 10 GiB free on the temporary
volume. The shell script builds the release daemon from cached dependencies
with Cargo's frozen mode. On this machine `/usr/bin/python3` supplies the
3.9.6 payload. Substitute your real path to a 3.12.16 driver. No keys or
provider service are needed. Do not run the arms or studies concurrently.

```sh
dir=scripts/bench/repair/scale
export PYTHON_DRIVER=/path/to/python3.12
"$dir/bench.sh" /tmp/scale-smoke
"$dir/bench.sh" /tmp/scale-full --through 10000
"$PYTHON_DRIVER" -E -s -B "$dir/extension.py" /tmp/scale-extension --prior /tmp/scale-full
python3 -B "$dir/verify.py" /tmp/scale-extension --prior /tmp/scale-full --write
"$PYTHON_DRIVER" -E -s -B "$dir/mapping.py" /tmp/scale-keys
"$PYTHON_DRIVER" -E -s -B "$dir/remedy.py" /tmp/scale-contention
python3 -B "$dir/verify.py" /tmp/scale-keys --write
python3 -B "$dir/verify.py" /tmp/scale-contention --write
```

Use `--through 2048` or `--through 4096` instead of 10000 for a shorter
ladder. Each includes the preceding controls and stages. The smoke series
runs nine N=16 arms without an acceptance claim. A pre-arm host stop
preserves the existing prefix. After the host recovers, run the same
Python driver directly on `series.py`, `extension.py`, `mapping.py` or `remedy.py` with
the original arguments, paths and `--continue-after-host-stop`. A failed
arm cannot be resumed or overwritten. Do not use partial results as
successful runs. The independent follow-up requires the original
2,048 capacity gate, three quiet initial samples and matching inputs.
A successful new run of the original ladder may already reach 10,000.
Use the follow-up command only to obtain the separate seeds 3 and 4.

### What the benchmark covers

Four simulated developers each own a contiguous quarter of the initial
repairs in the primary series. Each calls the shared submitter once for
its bulk work at planned time zero, then supplies both Git comparisons and
file-digest checks. The producer streams are generated independently and
merged on one client event loop. They represent logical callers rather
than four real users, machines or independently authenticated connections.
Git 0 is received after all N repairs and before the first dispatch.
Git 1–40 arrive every 100 ms, then one every 250 ms through 64, 128 or
320 s respectively. Add a digest 50 ms after each fourth timed Git. Each
arm therefore has 280, 536 or 1,304 timed Git checks plus Git 0 and
70, 134 or 326 digests. Later arrivals remain on schedule while work is
pending. Where timing permits, late submissions can arrive together.

Two CPU and two I/O scheduling slots, 16 simulated streams. The fixture,
payload, output validation and private working copies match the
[1,024-workflow study](repair-fair.md). The driver uses the v2 warm
winner, Python 3.12.16 native asyncio, and fair direct handoff for the
Python permits. Hocket uses the same client policy followed by stock
loopback POSTs, event streams and the plain backend. The benchmark uses
standard-library transports and local directories. The SDK example
uses HTTPX and the Git backend. Their wall times are not interchangeable.

All three paths run the same read, regression and fix commands, with
two deterministic canned answers. The driver resamples the frozen 3,072
arithmetic-request timing intervals as successive seeded permutations
of the entire population. IDs, fixture cases, requested delays and arrival
times match within a round. Larger sizes reuse intervals and share
prefixes with smaller sizes. The workload cannot measure coding quality,
network latency, real provider concurrency or behavior across different
repositories. There were **zero paid requests and zero live model calls**.

### Reading the evidence

- Across these four archives there are 66 serial trials and 212,413
  stage records. There were 63 complete trials, two planned cutoffs
  and one host stop in flight. A separate pause before a key comparison
  is recorded in its [manifest](repair-mapping/series.json). The
  nine smoke trials do not contribute to these counts.
- The [serial manifest](repair-scale/series.json) lists each case as
  arm, N, seed, policy and number of producers. The mapping study appends
  a key map. Process boundaries are Unix nanoseconds. Driver, payload,
  daemon digest, platform, load and free bytes are recorded with the run.
- Each gzip contains a JSON object. Zip `keys` to each stage in `rows`
  and `sample_keys` to each snapshot. See the [v2 data dictionary](repair-fair.md#read-the-archive).
  `source` denotes the original producer. `submitted_no` is one-based
  receipt order. Sort by `permit_no` to recover actual dispatch order.
  Inline fixes and unissued items have no separate permit. In the direct
  control this is the FIFO selection order before local execution or
  the serialized POST. Stage times use monotonic µs. Clock origins and
  all outer admission waits are included. SSE observations can lag real
  transitions. The archive does not isolate pure operating-system time.
- One-minute host load must be at most 8 before each trial on the shared
  12-CPU Apple M6. Stop at sampled RSS of 512 MiB for driver plus daemon,
  free disk at or below 8 GiB or 30 consecutive high-load samples over 18.
  Activity is sampled roughly every 200 ms and health every second.
  Command descendants are excluded from RSS. Peaks can be missed. These
  are scheduling quotas without CPU affinity or physical RAM partitions.
- Source fairness uses completed repairs by the last Git due time T.
  Jain's index is the square of the total divided by the source count
  times the sum of squared source counts. It is undefined when all counts
  are zero. Values near one can coexist with long waits. The tables also
  give actual permit prefixes and last permit number, worst first wait,
  outstanding work, last fix and per-source short-command p95. Comparable
  counts do not prove equal occupied service time or a hard wait bound.
- The verifier checks planned IDs and waits, receipt and dispatch order,
  lane FIFO, microsecond ordering of reinserted batch tails, overlapping
  permits, exports, coverage and resource guards. Microsecond events
  cannot certify the exact nanosecond service charges. Sorting permit
  numbers shows the choices actually made. `--check` verifies archive
  integrity even for documented negative results. On the original stopped
  series, plain verification without flags reports the rejection and
  exits nonzero.

## Smallest possible later live check

This branch runs offline only. A separate, explicitly approved integration
check could use one synthetic workflow per path, serially, at most one
stream and **three requests total**, with no retries, tools or reasoning
mode. Enforce at most 512 billed input tokens including framing and 32
billed output tokens per request. The ceiling is 1,536 input plus 96
output tokens. At verified maximum uncached rates I and O per million
tokens, the token reserve would be `(1536 × I + 96 × O) / 1000000`
plus any minimum charges, fees and taxes. No price, available credit,
model version, provider caps, counting rules, credentials or remaining
cumulative authorization was checked here. Never assume the previous
budget has reset. Require verified remaining authorization and funds for
the entire worst case, enforced token limits and separate permission to
transmit the public fixture. Otherwise send nothing. Three calls would
test the adapter and response validation only.
