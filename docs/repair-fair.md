# Sharing two execution slots between a batch and a periodic producer

**All three paths passed the one-second busy Git p95 gate** with the same
opt-in client queue. The original FIFO paths all missed. Every one of the
480 timed checks per arm finished within a second of planned arrival, as
did all nine separate position-1,025 checks. All 9,216 repairs finished
correctly. The gain depends on a second producer sharing the queue. The
daemon alone still exhibited the original backlog.

[Round tables](repair-fair/rounds.md) · [Raw records](repair-fair/) ·
[Run order and versions](repair-fair/series.json) ·
[Frozen v2 protocol](../scripts/bench/repair/fair/PROTOCOL.md) ·
[Original FIFO results](repair-replay.md)

| Arm | Original p95, s | New p95 by round, ms | New pooled p50 / p95 / p99, ms | Actual-submit p95, ms | Correct repairs/s |
|---|---:|---:|---:|---:|---:|
| Fixed | 251.074 | 443.067 / 426.088 / 470.518 | 222.432 / 448.089 / 513.508 | 446.710 | 4.193 |
| asyncio | 34.563 | 107.957 / 88.311 / 83.440 | 65.803 / 97.074 / 133.863 | 96.252 | 21.512 |
| Hocket | 33.236 | 88.679 / 81.289 / 115.880 | 63.641 / 94.688 / 124.566 | 94.655 | 21.964 |

The comparison above recomputes **both** series from planned arrival through
successful terminal observation, including outer admission and cleanup.
The original report used actual submit as its primary clock. All timed
probes were busy in all rounds. Each gate requires at least 100 per round,
nearest-rank p95 strictly below 1,000,000 µs every round and pooled, and
complete success. No timed probe was submitted more than 10 ms late.
There were zero failures, timeouts, retries, unfinished jobs, residual
leases or working trees.

![Pooled Git p95 before and after shared admission](repair-fair/busy.svg)

*Two simulated producers shared one client. One submitted all repairs
and the other all checks. The 1,025th submission received the second
permit in all nine runs. In 1,440 timed waits from receipt to dispatch,
no new read or separately dispatched fix took a permit ahead of a
waiting check. Already running tasks could continue. All 60 timed
checks in the 48-repair merged-source control took over a second.
The 94.688 ms result is specific to this driver and source split.
It does not describe the SDK example or the daemon's default behavior.*

## How close were the releasing paths?

The [warm trials](repair-fair/rounds.md#asyncio-selection-at-48-repairs)
compared direct asyncio subprocesses with threaded Popen on Python 3.9.6
and 3.12.16 using identical fair handoff. The old 3.9.6 thread launcher
remained in contention. The two independent seeds selected 3.12.16 native
by summed planned p95, 404.657 ms versus 405.466 ms for 3.12.16 thread.
This is the best observed score among four candidates, by a narrow margin.
All three arms used that driver version on the measured runs.

Hocket's pooled p95 was 2.386 ms lower. The [matched observations](repair-fair/rounds.md#matched-hocket-and-asyncio-observations)
give a more qualified picture. Hocket finished faster for 114, 94 and
49 of 160 IDs per round. Its pooled burst p95 was lower (83.771 vs
97.555 ms) and its paced p95 higher (100.742 vs 96.322 ms). In round 3
asyncio had both lower p95 and higher throughput. One-minute host load
ranged from 2.78 to 9.57. Probes share a backlog within each of three
rounds. These data do not establish a general winner.

![All timed Git observations by planned arrival, with separate vertical scales](repair-fair/arrivals.svg)

## What changed for the backlog?

- **Admission order.** Git 0 was dispatched second in all nine new runs,
  after every read was submitted. It finished in 49.521–59.015 ms. At
  N=48, [swapping producer keys and alternating Git with digest checks](repair-fair/rounds.md#controls-at-48-repairs)
  preserved the second dispatch. Combining the two sources put Git 0
  behind all 48 reads again. Git and digest p95s then both exceeded 1 s
  on all three paths. The keys describe two producers, never task types.
  Source and task type coincided in the main runs. At N=48, 46 of 48
  requested waits differed between seeds 104 and 105. Those controls
  did not isolate source assignment alone.
- **Queue versus execution.** Pooled busy outer-wait p95 was 395.077 ms
  on fixed, 34.838 ms on asyncio and 34.004 ms on Hocket. From first
  observed slot to command entry the p95s were 23.273, 27.014 and
  25.241 ms. Payload p95s were 34.942, 39.036 and 39.289 ms, and
  exit-to-terminal p95s were 3.230, 3.124 and 2.889 ms. These
  [component percentiles](repair-fair/rounds.md#busy-git-stages-at-p95) do not add.
- **Cleanup and fix reentry.** Asyncio's timer-end to read-terminal p95
  fell from 72.477 s to 36.445 ms. Its fix submission to entry p95 is now
  527.749 ms. Hocket's observed stream-end to read-terminal p95 fell from
  117.049 to 35.074 ms. Its fixes now wait 473.029 ms at p95 from
  submission to entry. From becoming due to entry the p95 fell from
  33.267 s to 473.219 ms. Returning work makes progress sooner, delaying
  some first reads.
- **Adjacent FIFO checks.** Fixed, asyncio and Hocket again missed at
  239.094, 22.752 and 19.436 s p95 immediately before the second matching
  runs. Those FIFO values differ substantially from the archived second
  round. Hocket's adjacent batch actually took 43.375 s on FIFO and
  43.516 s with the client. The change clearly affects response order.
  The experiment also changed observation, driver and handoff, so it
  cannot assign a separate speedup to each change.

| Arm | Max first wait, old → new, s | Worst repair, old → new, s | Repairs over 60 s, new | Completions by 34 s, each round | Peak streams / RSS MiB |
|---|---:|---:|---:|---:|---:|
| Fixed | 252.247 → 245.490 | 252.640 → 245.937 | 2,352 | 129 / 130 / 127 | 2 / 36.92 |
| asyncio | 36.176 → 51.556 | 93.450 → 51.974 | 0 | 604 / 719 / 765 | 14 / 35.08 |
| Hocket | 32.106 → 49.253 | 66.382 → 49.703 | 0 | 730 / 770 / 621 | 15 / 47.09 |

The maximum gap between repair completions was 767.224 ms,
including the initial wait. The longest fix wait was 1.431 s on asyncio.
This is evidence of progress under this load. It gives no worst-case
guarantee for other workloads. Both releasing paths have a substantially
longer wait for their last first read than in v1.

**Capacity next.** Keep the two-start window for these quotas. Test
several real producers and a single-source burst at 2,048 and 4,096
before attempting 10,000. Track oldest first wait and time between
completed repairs alongside Git tails. The current 3,072-interval trace
cannot supply three new disjoint larger rounds. Predeclare any resampling.
At the observed fixed-pool throughput even 4,096 repairs would take
about 977 s if throughput held, beyond the 600 s guard. Budget time
and storage separately before scaling. No higher capacity was measured.

## Use the client

The [Python SDK example](../sdk/python/examples/fair_submit.py) feeds
an ordinary Hocket daemon from two producers. Use one shared queue and
one stable source key per producer. Enqueue **before** waiting on admission.
A follow-up keeps its source and sets `continuation=True`. See the
[setup and API](../sdk/python/README.md#share-a-submission-window).

```sh
python sdk/python/examples/fair_submit.py /path/to/repo --server http://127.0.0.1:8787
```

The example uses the SDK's HTTP client, limits live watchers to 32 and runs
mock tasks against a committed repository with the Git backend. The benchmark
uses the same [queue](../sdk/python/src/hocket/admission.py) directly with
standard-library adapters, a private fixture and plain directories. It
measures the scheduling policy through these adapters. It does not measure
SDK transport performance.

### What the queue does

In all nine original full runs, every initial read entered its command
before Git 0. Even the daemon's quick POSTs put a thousand jobs ahead of
an independent producer. Separating new work from continuations alone
would leave that whole initial batch in the fresh lane.

1. Keep the initial backlog outside the executor. Let at most two starts
   through. A permit covers dispatch through first observed suspension or
   completion. Suspended tasks and every pending submission remain in the
   workload. Internally resumed cleanup can still compete for compute.
2. Charge each source the elapsed time its permits occupied. Pick the least
   charged ready source. Break ties by the fewest outstanding permits and
   then rotation order. A newly active source starts at the minimum. No
   task contents, expected duration, IDs or future arrival times enter the
   decision. A worker that holds both its execution slot and its permit
   through a wait incurs the full elapsed cost.
3. Within a source, alternate FIFO queues of new and continuation work when
   both have items. The two Python adapters also hand compute and stream
   slots directly to queued waiters. This prevents a ready worker on Python
   3.9 from reclaiming a permit ahead of an awakened cleanup coroutine.

This is cooperative scheduling inside one client. Producers must share the
queue. A single new item from the same source can still sit behind its entire
batch. Other clients submitting directly to the daemon bypass this policy.
There is no durable client backlog, preemption or service guarantee when work
does not return its permits. The daemon and its default FIFO behavior are
unchanged.

## Reproduce without a model

From the repository root, recompute both published series with Python 3.9+
and the standard library. No daemon, HTTP service or model access is needed
for verification.

```sh
python3 -B scripts/bench/repair/audit.py docs/repair-replay --check
python3 -B scripts/bench/repair/fair/verify.py docs/repair-fair --check
python3 -B scripts/bench/repair/fair/test_fair.py
python3 -B sdk/python/tests/test_admission.py
```

For execution use the [v1 prerequisites](repair-replay.md#quick-start).
Choose a new folder. The small sample tests the paths with 16 repairs.
The full series took about 24 minutes on this host, including the three
FIFO anchors. The invocation below expects Python 3.9.6 as `python3` and a second
local interpreter. Substitute its real absolute path. Omitting `--modern`
limits the warm comparison to your base interpreter. The sample and full
run build with frozen, already cached Cargo dependencies.

```sh
scripts/bench/repair/fair/bench.sh /tmp/fair-smoke
scripts/bench/repair/fair/bench.sh /tmp/fair-full --full --modern /path/to/python3.12
python3 -B scripts/bench/repair/fair/verify.py /tmp/fair-full --check
```

The frozen measurement code is at
[04c705b0](https://github.com/yorkiemakoto/hocket/commit/04c705b0ca8c90a7b7bc4b15e6a8e2e4d92e710a).
Use the current branch for the verifier and generated tables. They were added
after the protocol freeze. All trials ran serially on the same shared Apple
M6 as v1, 12 logical CPUs, 32 GiB RAM, macOS 27.0 arm64, with the same
release daemon SHA-256
`6a197b78c20e55b34c9d778c7ae7aefd02650a90fd4d7a134c5716de2194e1da`.
The series records the binary digest, driver versions, start/end times,
load averages and order. Payloads all ran under Python 3.9.6.

### Work and matched controls

- The [v1 fixture and replay](repair-replay.md#what-ran) are unchanged.
  In each arm, enqueue 1,024 reads at time zero. Enqueue Git 0 at position
  1,025 before dispatch. Git 1–40 arrive every 100 ms through 4 s, Git
  41–160 every 250 ms through 34 s. The pace is open-loop. Preserve the
  same disjoint slices of 3,072 recorded arithmetic-request intervals by
  round and ID. The commands reproduce a failing boundary test, consume
  one of two canned answers, apply a local edit and check three regression
  cases. Compare every patch and report before deduplicating them.
  This measures no model quality, provider concurrency or coding latency.
  There were no live model requests or provider charges.
- Two CPU and two I/O scheduling slots, 16 simulated stream slots. Fixed
  keeps its pair from read through wait and inline fix. Asyncio and Hocket
  return the pair during model waits, reacquire for cleanup and submit the
  fix separately. Same local repository, private copies, homes, logs,
  payload interpreter, real Git comparison and payload completion marker.
  Python uses local subprocesses. Hocket includes loopback HTTP, per-task
  accounting, mock output, ownership checks and event delivery. Physical
  cores and memory are shared. These paths differ in more than scheduling.
- V2 waits for Git via `spawnve` to mark payload completion. V1 replaced the
  Python process via `execve`. V2 subscribes to task events at POST ack
  instead of command entry. Both Python arms use the selected launcher.
  Immediately before each round 2 arm, run its unmodified v1 counterpart on
  the same seed with the original Python and launcher. Those three archives
  start with `fifo-`. They check drift and remain outside the official pool.
- A 10 s command timeout and 600 s arm deadline are independent of the
  one-second target. Stop on errors, sampled driver plus daemon RSS reaching
  512 MiB or free disk falling to 4 GiB. RSS excludes command descendants.
  Active and slot samples are taken about every 200 ms, RSS, load and free
  disk about every second. Sampled peaks may miss brief spikes. No retries.
  Keep any `incomplete.json` separately. The verifier reports all scheduled
  checks including unsent ones as the denominator on partial evidence and
  rejects the series. For a legacy FIFO interruption, the verifier
  reconstructs 1,024 repairs and 161 Git checks from the frozen round 2
  anchor plan. The original exception type was not saved.

### Read the archive

Each gzip is one JSON object. Zip `keys` to each row and `sample_keys` to
each resource snapshot. Timestamps below are microseconds on the same
monotonic axis. `series.json` uses Unix seconds for the surrounding process
lifetimes. Health rows hold elapsed microseconds, 1/5/15-minute system load
and free bytes. File names encode seed, arm, driver and launcher. See the
[original data dictionary](repair-replay.md#audit-the-raw-rows) for shared
fields. V2 adds or changes the following observations.

| Fields | Meaning |
|---|---|
| `due`, `submit`, `source` | Scheduled time, actual receipt just before inserting into the outer queue, producer identity. A fix is due at read termination. |
| `dispatch`, `send`, `ack` | Permit granted, send and admission acknowledgement. In Python all three mean handing work to the local compute queue. The fixed inline fix reuses the read permit. |
| `slot`, `start` | Local compute acquisition or first observed CPU and I/O leases over SSE, then command entry after interpreter startup. This interval includes provisioning. |
| `exit`, `done` | End of the payload, then terminal observation. Git includes the child process exit. Teardown and observation remain inside the time to success. |
| `suspend`, `on`, `off`, `cleanup` | First compute suspension, timer or stream lease endpoints, then local removal start or observed compute reacquisition. Non-waiting daemon tasks expose no separate cleanup boundary. |
| `release` | Return of the outer permit. A fixed read and its inline fix share one return. |
| `pending`, `queued`, `active` | For Hocket, outer queue, daemon queue and daemon active tasks. For Python, pending is zero, queued is the outer queue and active includes all unfinished stages. |

Client-observed SSE times can lag, coalesce or omit states. Ack does not
timestamp daemon enqueue exactly. The service may already have acquired
a slot. The archive cannot isolate pure process startup, kernel lease
times, raw Git runtime alone or filesystem cleanup alone. V1 does not
have dispatch, lease acquisition, payload-end or cleanup stamps. The
[original and adjacent FIFO table](repair-fair/rounds.md#original-observations-and-adjacent-anchors)
uses only observed boundaries.
