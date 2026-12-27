# A real SDK repair loop with two scheduling slots

[Per-round data](repair-client/rounds.md) · [Compressed task records](repair-client/) ·
[SDK example](../sdk/python/README.md#repair-a-local-fixture-offline) ·
[Earlier four-source result](repair-scale.md)

The [next offline comparison](../scripts/bench/repair/client/PAIRED.md)
pins a separately supplied runtime and adds a native asyncio Git worktree
control. Only the plan and eight-repair wiring checks have run. The
measurements below retain their original runtime, driver and controls.

**The default Git backend missed the target, then a task failed.**
The closest directory-matched comparison completed on SDK `plain` and
native Python 3.12.16 asyncio. With the same opt-in `CallQueue`, busy
Git p95 was **101.027 ms on the SDK and 97.546 ms on asyncio**. Both
completed all 480 timed checks within a second. These are installed
client results. The [10,000-repair comparison](repair-scale.md) used a
different driver.

## Three matched rounds at 1,024

Each of four simulated producers sent one initial batch and its own
Git and digest commands. All 160 timed Git checks in each completed
1,024 cell were busy. The target requires p95 strictly below one second
in all three rounds and pooled, at least 100 busy checks per round and
full success. The clock starts at planned arrival before queueing. The
second clock starts at actual receipt, also before admission. The SDK
clock ends after terminal observation, stream closure and verification.
Each row pools raw checks and sums elapsed times across three rounds.

| Path and queue | Planned p50 / p95 / p99, ms | Actual p95, ms | <1 s | Repairs/s | Max first / worst finish, s |
|---|---:|---:|---:|---:|---:|
| asyncio · BatchQueue | 311.503 / 588.264 / 803.822 | 586.399 | 478/480 | 17.794 | 81.373 / 82.035 |
| asyncio · CallQueue | 66.849 / 97.546 / 139.558 | 96.304 | 480/480 | 21.012 | 50.423 / 50.821 |
| SDK plain · BatchQueue | 285.016 / 434.614 / 579.828 | 434.438 | 480/480 | 21.471 | 49.850 / 50.589 |
| SDK plain · CallQueue | 66.799 / 101.027 / 162.398 | 100.133 | 480/480 | 21.316 | 50.686 / 51.392 |

- **Admission mattered on both paths.** The SDK's receipt-to-permit
  p95 fell from 376.839 to 35.569 ms, asyncio's from 513.043 to
  35.384 ms. The new queue reduced planned p95 in every paired round.
  On the SDK, batch throughput **fell** from 21.471 to 21.316 repairs/s
  and the oldest first entry was 0.836 s later. Maximum wait for a fix
  to enter was 1.296 s on the new SDK path and 1.372 s on asyncio.
- **The 3.481 ms pooled gap is a small, unstable ordering.** With
  `CallQueue`, SDK p95 by round was 117.387 / 84.703 / 87.054 ms.
  Asyncio measured 105.591 / 105.846 / 83.133 ms. SDK burst p95 was
  higher (130.694 vs 87.534 ms) and paced p95 lower (95.471 vs
  103.169 ms). The SDK completed the three batches in 144.119 s total
  versus 146.204 s for asyncio. The SDK lost two individual rounds
  on elapsed time. In the original asyncio queue's first round,
  one-minute host load reached 18.93 and one timed Git arrived 23.496 ms
  late. Preserve that run. A rate difference here cannot be attributed
  solely to the policy or runtime.
- **Transport remained measurable.** After the change, SDK POST p95 was
  2.219 ms. Opening the SSE stream took 1.464 ms at p95. From payload
  exit to terminal notice took 3.130 ms, including teardown and delivery.
  Closing the stream took another 0.382 ms at p95. HTTP and command
  intervals overlap. The SDK included a daemon and peaked at 60.02 MiB
  sampled RSS versus 39.38 MiB for asyncio. Post-run checks and teardown
  took at most 706.420 and 563.264 ms respectively, reported outside
  command latency.
- Git 0 was submitted **1,025th** and dispatched 9th / 10th / 10th
  on the new SDK path, 10th / 11th / 11th on asyncio. All six finished
  within 244 ms. Both paths had 120/120 digests under a second. All
  12,288 planned repairs across these four rows were verified with no
  timeouts, failures, drops or leftover task directories. Even the least
  advanced producer completed 148 repairs by 34 s on the new SDK path.
  These finite batches do not establish a maximum wait.

## Sixteen producers at 128

After the auto stop, a [separately frozen check](../scripts/bench/repair/client/CROSSOVER.md)
ran the [SDK plain pair](repair-client-cross/rounds.md) in reverse order
after the two [asyncio controls](repair-client/rounds.md). One observation
per case, including the idle tail, with the same 56 timed Git checks
and 14 digests. No gate verdict or pooling with 1,024.

| Path | Timed Git p95, batch → calls | Git 0, batch → calls | Digest p95, batch → calls | Max fix wait, batch → calls |
|---|---:|---:|---:|---:|
| asyncio | 1,650 → 487 ms | 396 → 699 ms | 2,078 → 553 ms | 1.678 → 2.607 s |
| SDK plain | 2,176 → 619 ms | 1,079 → 765 ms | 2,670 → 762 ms | 2.404 → 4.242 s |

All timed Git checks met one second with the new queue on both paths.
The first check got slower on asyncio. The longest fix wait increased
on both. These counts concern the new first-turn order. In the earlier
[16-producer experiment](repair-scale.md#increasing-the-number-of-active-producers)
both first Git checks exceeded one second on the experimental queue.

## Default Git backend

**No three-round result on the default backend.** With `BatchQueue`,
the first 1,024-repair auto run finished all repairs in 115.154 s.
Its planned busy Git p95 was 1,174.033 ms with 127/160 under a second.
Receipt 1,025 went out ninth and completed in 479.422 ms.

On the next auto cell, using `CallQueue`, a digest operation failed
before payload entry. Its receipt number was 1,057. The public terminal
error matched worktree
creation failure on both the primary and fallback paths. The specific
filesystem cause is unknown. The pilot also had a pre-entry failure
under `BatchQueue`. These observations do not establish a causal
connection with either queue. No kernel or default setting was changed.

The [rejected record](repair-client/cell-04.json.gz) has 11/1,024
verified repairs and 1,005 without first entry. Git 0 completed in
656.749 ms and 6/160 timed checks met one second. Including Git 0, 7/161
planned Git checks finished under one second. Of 201 Git and digest
plans, 163 never reached the outer queue, another 17 were queued
without a send, and 183 lacked verified completion. The frozen table's
“Unsent” column counts missing outer receipts. **180** had no SDK send.
Missing observations count at infinity. The temporary root was removed.
Final lease state for the whole arm is unknown. As registered, the
remaining six auto cells including the two 16-producer diagnostics
were never started. Counts for these plans are explicit in the
[rejection table](repair-client/rounds.md#rejected-and-unstarted-plans).
There was no retry. No auto timing is pooled with a plain result.

### Two sends after observed failure

Both archived failed cells started one more POST after the first failed
SSE snapshot. The old observer returned a permit before its task callback
propagated the error. This let the sender run first. Both extra requests
lack a create response. Server acceptance and execution remain unknown.

- [Pilot, cell 03](repair-client-pilot/cell-03.json.gz). Read 31
  (permit 318) failed at 15,234,554 µs and released at 15,234,836.
  Fix 126 (permit 320) dispatched at 15,234,855 and sent at 15,234,889.
  Permit 319 was already acknowledged before the failure.
- [Main, cell 04](repair-client/cell-04.json.gz). Digest 3 (permit 50)
  failed at 3,022,081 µs and released at 3,022,366. Git 16 (permit 51)
  dispatched at 3,022,390 and sent at 3,022,430. Git 14 was acknowledged
  earlier but had no observed terminal state.

These additional counts use planned commands, including one read and one
conditional fix per repair. “No ACK” counts started calls without a returned
ID. “Pending” counts ACKs without an observed terminal snapshot. “Terminal”
includes the failed state. All timestamps above are relative to cell zero.

| Cell | Planned | Received | Sent | ACK | Terminal | No ACK | Pending | No send | Verified |
|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| Pilot 03 | 327 | 323 | 320 | 319 | 315 | 1 | 4 | 7 | 314 |
| Main 04 | 2,249 | 1,079 | 51 | 50 | 47 | 1 | 3 | 2,198 | 46 |
| Main 04, Git and digest subset | 201 | 38 | 21 | 20 | 19 | 1 | 1 | 180 | 18 |

Both failed snapshots had empty leases. Neither had a stream closure
timestamp. A missing timestamp leaves closure unverified. The two
unconfirmed sends and seven other pending commands retain unknown
outcomes. No historical record, successful sample or gate changed.

The revised [coordinator](../scripts/bench/repair/client/measure.py)
stops dispatch synchronously on the first observed failure, before
asynchronous stream exit or returning a held permit. It checks again
after admission and before invoking the SDK. It blocks follow-up work
and records counts at the stop so equal microsecond timestamps remain
auditable. A POST already underway can acknowledge later. Cancelling a
local observer does not call `cancel_task` or prove remote cancellation.
No automatic retry was added. The example now records `close_attempt`,
successful context exit (`closed`), local slot ownership after joining,
unconfirmed stream closures and the private daemon exit status. The SDK
library and daemon defaults are unchanged.

The [offline regressions](../scripts/bench/repair/client/test_dispatch.py)
force both queue orders, overlapping observers, late ACKs, cancellation
and stream errors. The archive verifier prints delivery counts separately
from the frozen tables. If another path stops after auto, it reports both
stops and the untouched suffix. Only the synthetic tests have that second
stop. An error-bearing `completed` or one with live leases is counted as
an invalid completion. Its task state is known even if the stream closure
is unconfirmed. A completed task with an unverified export earns no repair
credit. In a second failure check both failed snapshots were observed,
but only one stream exit was confirmed. Cancelling observers during teardown
can interrupt a close. The verifier checks the order of partial observations,
allows early permit return on read suspension and rejects noninteger report
counts or export indices.

The original stop-correction smoke verified eight repairs and all 32
command stages, 32 stream exits and a clean daemon exit. Its timed Git
checks were 6/12 under one second with p95 1,661.304 ms. This was a
functional check only. In a separate local failure test using the
installed SDK and plain backend, every payload was replaced with a
command exiting 7. Two calls were in flight when the first failure was
observed. Both had ACKs, failed states and stream closure. The other
30 planned stages had no send. No capacity measurements were repeated
for this correction.

## Reproduce from a clean install

See the [English quickstart](../sdk/python/README.md#repair-a-local-fixture-offline)
for prerequisites, wheel inventory and the one-command example. Use
new directories. The shell script builds hocketd in release mode using
the frozen Cargo cache. It creates a new virtual environment, builds and
installs a non-editable SDK wheel and checks its installed Python files
against the checkout. It does not use `PYTHONPATH`, a mock HTTP transport
or a source-tree import of the SDK. The Mac run used the local setuptools
84.2.1 archive after checking its file hashes against its wheel RECORD.

```sh
export WHEELHOUSE=/path/to/local/wheels
export PYTHON_DRIVER=/path/to/python3.12
dir=scripts/bench/repair/client
"$dir/bench.sh" /tmp/hocket-example
python3 -B "$dir/verify.py" /tmp/hocket-example
"$dir/bench.sh" /tmp/hocket-pilot --mode pilot
"$dir/bench.sh" /tmp/hocket-full --mode full
```

Each series is serial and separate. A failed run exits nonzero and
preserves its evidence. Only a pre-start host pause can resume. Use the
same arguments and directory with `--continue-after-host-stop` once the
host recovers. Unstarted arms of a stopped series do not count as
successes. The earlier pilot is a diagnostic, with no performance gate.
For a **new** supplemental run, use the [crossover command](../scripts/bench/repair/client/CROSSOVER.md)
only after a matching full series on this same revision stops auto and
completes both 16-source asyncio controls. Supply that series explicitly
with `--prior`. The launcher checks the exact installed file hashes,
dependency versions, driver fingerprint and `target/release/hocketd` hash.
Prepare a separate matching venv for this command. The quickstart removes
its disposable venv on exit.

For the **published** pair the [main driver](https://github.com/yorkiemakoto/hocket/commit/e5f59dc5612623d3a169a81cd4873ba75f5b5504)
and [crossover checkout](https://github.com/yorkiemakoto/hocket/commit/afb18ad4bdbdd150efada5731a108a4a650953c1)
used the same `calls.py` wheel sources. A launch against that parent
requires the latter checkout, the original binary hash, SDK source hashes
and dependency versions in [series.json](repair-client/series.json).
The manifest does not contain hashes for third-party wheels.
[61d13ec](https://github.com/yorkiemakoto/hocket/commit/61d13ec39f58e79c42a43ad1bb43697c3494fb28)
renamed the module to `call_queue.py` for the [archived example](repair-client-example/rounds.md)
and [sample patch](repair-client-example/0.patch). Its queue bytes match,
but the filename and import line differ. The current driver fingerprint
also differs. Neither newer setup can extend the published parent.
Use the **current verifier** for both archives. It checks the historical
import mapping offline. The crossover checkout predates the verifier.

To check the archives locally without a build, daemon or SDK, run the
following from the checkout with Python 3.9 or newer. `--check` checks
integrity and reproduces the tables including registered negative results.
Plain verification returns nonzero on a rejected series.

```sh
dir=scripts/bench/repair/client
for folder in docs/repair-client-rejected docs/repair-client-preflight docs/repair-client-pilot docs/repair-client \
              docs/repair-client-cross docs/repair-client-example; do
    python3 -B "$dir/verify.py" "$folder" --check
done
python3 -B "$dir/test_client.py"
python3 -I -B "$dir/test_dispatch.py"
python3 -I -B "$dir/test_pairing.py"
```

## What actually runs

1. The [coordinator](../scripts/bench/repair/client/measure.py) creates
   a private two-case Git fixture, starts a daemon on loopback and
   merges simulated developer calls. It uses an installed SDK queue
   on **every** path. The two local Python workers use the earlier
   native asyncio implementation with FIFO handoff.
2. The [SDK executor](../sdk/python/examples/repair_executor.py) calls
   `create_task` once per command and watches `stream_task_events`
   through terminal state. On the first observed model suspension it
   releases the start permit and keeps the watcher. Otherwise it holds
   the permit until completion. The daemon runs the command in a new
   directory, simulates the configured wait, handles leases, writes
   output and removes its worktree. Terminal snapshots must have no
   error or live lease. The public readback uses `get_task` and
   `get_task_log` for one fix after the last timed command.
3. The unchanged [payload](../scripts/bench/repair/fair/payload.py)
   reads the committed fixture, copies the module, executes the
   regression cases and requires exactly one failing boundary. The
   coordinator verifies the request and writes one of two bounded JSON
   answers on shared local storage. A separate fix task changes a
   comparison in a private copy, reruns all three cases, and writes
   a unified diff and test report. The coordinator checks each export
   before counting completion. The two unique sets of artifacts survive
   teardown, with an export index on every successful fix.
4. The coordinator checks source cleanliness and task directories,
   closes the client, stops its daemon and removes the temporary root.
   The original checkout is never patched. There is no SDK workflow
   engine, remote artifact store, model-generated patch or durable task
   database involved here. These are trusted local commands. Git and
   digest checks do actual file work. The **model wait is simulated**.
   No provider request, payment or credential lookup is required.

The Git backend is the stock auto selection, gix with Git CLI fallback.
The archives cannot identify which implementation served an individual
worktree. The explicit plain backend avoids creating a linked checkout.
The payload still copies and tests the identical files and executes
real Git checks against a private working copy. Plain is closest to the
asyncio directories. The SDK arms additionally include the HTTPX client,
SSE, daemon scheduling, output format and in-memory task records. Their
timings do not isolate the cost of one transport. The benchmark reuses
the original local worker and command markers, with no direct task
requests outside the SDK.

## Pilot and scheduling decision

[Plan](../scripts/bench/repair/client/PROTOCOL.md) ·
[Decision before the full blocks](../scripts/bench/repair/client/DECISION.md) ·
[Pilot rows](repair-client-pilot/rounds.md) ·
[First rejected smoke](repair-client-rejected/rounds.md)

The original plan landed in [d55cd1f](https://github.com/yorkiemakoto/hocket/commit/d55cd1f9d634486c09e22c6cff7dc35e792a5bee).
[394501e](https://github.com/yorkiemakoto/hocket/commit/394501e0eaddd507b008457e755dacb3542f941b)
resolved a macOS symlink in preflight before any work ran. The first
eight-repair example validated 32 stages but rejected the extra log
readback. A silent successful command still has a log section header.
[2a09bf3](https://github.com/yorkiemakoto/hocket/commit/2a09bf34dedebe18dbd6d44933e2fdef9c021fa4)
checked the command, exit, timeout and empty body before the pilot.
The [corrected smoke](repair-client-preflight/rounds.md) passed. The [formal revision](https://github.com/yorkiemakoto/hocket/commit/e5f59dc5612623d3a169a81cd4873ba75f5b5504)
retained the pilot and added only failure-category logging and stop
handling to the measured driver. Successful operations were unchanged.

**All 56 timed Git checks per arm** at N=128, seed 0, W=4, in ms at p95.
The first two observations come from the
[earlier driver](repair-scale/rounds.md). It measured completion before
stream closure. The two studies ran at different times. These marginal
p95s do not add and the slot observation can be late.

| Path | Planned | Outer | Dispatch to ack | Ack to slot | Slot to entry | Payload | Exit to done |
|---|---:|---:|---:|---:|---:|---:|---:|
| Earlier asyncio | 356.255 | 307.106 | 0 | 0.470 | 49.109 | 36.607 | 2.164 |
| Earlier plain driver | 469.994 | 419.728 | 0.422 | 0.731 | 23.482 | 37.241 | 2.752 |
| Current asyncio | 435.159 | 385.269 | 0 | 0.376 | 48.651 | 36.308 | 2.679 |
| SDK plain | 479.757 | 429.467 | 4.138 | 1.616 | 39.395 | 36.340 | 2.734 |
| SDK auto, rejected | 1491.384 | 1387.387 | 2.176 | 0.648 | 73.374 | 30.650 | 3.961 |

On plain, POST itself measured 4.033 ms and stream closure 0.295 ms.
The largest component was waiting for admission. In the auto pilot
receipt 32 took permit 318 and reached a failed terminal state before
any payload entry marker. All short checks had completed but only
119/128 repairs were verified. The daemon's failure text was not kept.
The failure's exact cause is unknown. The rejected run is diagnostic
only. No measurements from the original transport enter the SDK pool.

The registered admission trigger fired on both asyncio and auto.
`BatchQueue` charges each developer for observed permit time and rotates
calls within each lane. `CallQueue` instead shares that time between first
turns of submissions and work already in progress. Rotate first turns
by producer, then share remaining work by measured service per producer
and alternate tails with continuations. Each bulk call also gets a first
turn. Neither policy sees commands, future delays, IDs or probe labels.
A caller splitting one large batch into many calls can change its share.
The queues operate on one event loop and bound outstanding starts.
The full submitted backlog is materialized. Independent SDK clients,
daemon defaults and callers bypassing the submitter have no such ordering.

## Reading the archives

- Each cell has a compressed JSON object. Zip `keys` with each row and
  `sample_keys` with each resource sample. Timestamps are relative
  monotonic microseconds unless named otherwise. `receipt` and `permit`
  are one-based. `due` precedes actual outer `submit`, `dispatch`, command
  construction and `send`. No waiting is removed from the primary clock.
  `ack` is the create response or local handoff. `slot` is a client lease
  observation or local acquisition. `start` and `exit` are payload markers.
- On SDK paths `watch`, `headers` and `first` track the watcher, stream
  opening and initial snapshot. `terminal` records any terminal state,
  `closed` records a successful stream context exit, and `done` includes validation. The
  separate `notice_us` estimate uses the millisecond daemon wall timestamp
  and includes clock quantization. SSE can coalesce transitions. Missing
  observations stay missing. Subscription overlaps execution.
- The four simulated callers each submit 256 repairs and both command
  types. Git 0 is received 1,025th before the first permit. The following
  40 Git arrivals are 100 ms apart. The last 120 are 250 ms apart through
  34 s. A digest arrives 50 ms after every fourth timed check. The same
  three non-overlapping slices of the frozen 3,072 historical intervals
  apply to each path. Every repair has the same requested wait across
  matching cells. Arithmetic-request intervals and two fixed answer
  templates provide no evidence on real coding quality or provider limits.
- The 12-CPU Mac is shared. One-minute load must be at most 8 before each
  arm. Disk, RSS, high-load and watchdog guards apply. Sampled RSS combines
  the driver and daemon, excluding command descendants. Samples may miss
  peaks. The producer streams share a host and a queue. Three serial blocks
  cannot establish a general runtime ranking.
