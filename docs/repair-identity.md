# Git identity and busy Git latency at 1,024 repairs

**With no committer, SDK auto missed the one-second target in all four
blocks. With a local synthetic committer it passed all four.** The same
guarded asyncio Git CLI comparison passed in both configurations. This
is a configuration experiment on a small offline fixture. The SDK,
scheduler, runtime and queue weights stayed fixed across blocks.

| Arm | Client and fixture committer | Scheduled busy p95 (ms) | Verified under 1 s, scheduled / actual | Passed cells |
|---|---|---:|---:|---:|
| A | SDK auto, absent | 2,163.021 | 468/640 · 468/640 | 0/4 |
| B | asyncio Git CLI, absent | 495.002 | 640/640 · 640/640 | 4/4 |
| C | SDK auto, local | 95.969 | 640/640 · 640/640 | 4/4 |
| D | asyncio Git CLI, local | 430.293 | 640/640 · 640/640 | 4/4 |

![Scheduled Git p95 in all four paired blocks](repair-identity/scheduled.svg)

The [one registered series](../scripts/bench/repair/client/IDENTITY.md)
completed 16,384 repairs across 16 cells. All **35,984/35,984** stages
were received, started and verified. Zero failures, timeouts, unconfirmed
sends, unresolved completions or drops. All 16 private roots were removed.
[Coverage](repair-identity/coverage.csv) includes conditional work.
The CLI send and acknowledgement fields mark local dispatch. Only the SDK
has network acknowledgements, SSE terminals and stream exits.

## Matched blocks

The two order pairs are exact reversals. Each arm occupies each position
once. Each block uses the same waits, owners and planned arrivals across
arms. Seeds 1–3 use disjoint slices of 3,072 recorded delays. Seed 41004
permutes the same observations again. These are four matched blocks on
one machine, with no assumption of independent model samples.

Each entry below is a within-seed difference in scheduled completion p95 in
ms, left minus right. [Paired differences](repair-identity/pairs.csv)
also cover actual receipt, throughput, waits and batch duration.

| Seed | Order | C−A | D−B | A−B | C−D |
|---:|---|---:|---:|---:|---:|
| 1 | ABDC | -2,054.707 | -89.726 | +1,641.549 | -323.432 |
| 2 | CDBA | -2,070.265 | -46.377 | +1,773.458 | -250.430 |
| 3 | BCAD | -2,102.854 | +46.498 | +1,774.269 | -375.083 |
| 41004 | DACB | -2,032.633 | -114.756 | +1,546.038 | -371.839 |

The SDK penalty for the absent committer was 2,032.633–2,102.854 ms
across both pairs of reverse orders. The CLI identity difference changed sign
in seed 3. With a committer, C was 250.430–375.083 ms faster at p95 than
D. Without one, A was 1,546.038–1,774.269 ms slower than B. The CLI's
whole-operation lock and the SDK's extra service work limit this
comparison to these two implementations.

### Every cell in serial order

Git 0 was actually received **1,025th** before any dispatch. Its plan
was time zero. Its permit number and completion time are separate from
the 160 timed Git commands. [N+1 details](repair-identity/nplus1.csv)
include receipt, dispatch, entry, verification and release.

| Cell | Seed | Arm | Plan p95 ms | Actual p95 ms | Plan under 1 s | Git 0 permit | Git 0 ms | Batch s | Repairs/s |
|---:|---:|---|---:|---:|---:|---:|---:|---:|---:|
| 1 | 1 | A | 2,148.858 | 2,146.795 | 118/160 | 9 | 552.142 | 125.868 | 8.136 |
| 2 | 1 | B | 507.309 | 505.893 | 160/160 | 10 | 309.768 | 85.810 | 11.933 |
| 3 | 1 | D | 417.583 | 416.947 | 160/160 | 10 | 307.844 | 85.420 | 11.988 |
| 4 | 1 | C | 94.151 | 92.957 | 160/160 | 9 | 224.002 | 50.902 | 20.117 |
| 5 | 2 | C | 94.504 | 94.139 | 160/160 | 9 | 224.574 | 50.907 | 20.115 |
| 6 | 2 | D | 344.934 | 344.713 | 160/160 | 10 | 316.756 | 85.386 | 11.993 |
| 7 | 2 | B | 391.311 | 390.848 | 160/160 | 10 | 309.901 | 85.504 | 11.976 |
| 8 | 2 | A | 2,164.769 | 2,162.704 | 117/160 | 11 | 664.402 | 126.617 | 8.087 |
| 9 | 3 | B | 424.613 | 422.621 | 160/160 | 10 | 317.965 | 86.889 | 11.785 |
| 10 | 3 | C | 96.028 | 95.941 | 160/160 | 9 | 225.008 | 51.374 | 19.932 |
| 11 | 3 | A | 2,198.882 | 2,197.965 | 116/160 | 9 | 570.992 | 126.511 | 8.094 |
| 12 | 3 | D | 471.111 | 470.360 | 160/160 | 10 | 316.789 | 86.466 | 11.843 |
| 13 | 41004 | D | 468.854 | 466.772 | 160/160 | 10 | 319.378 | 86.368 | 11.856 |
| 14 | 41004 | A | 2,129.648 | 2,127.577 | 117/160 | 10 | 587.243 | 126.347 | 8.105 |
| 15 | 41004 | C | 97.015 | 96.807 | 160/160 | 10 | 230.262 | 52.029 | 19.681 |
| 16 | 41004 | B | 583.610 | 582.786 | 160/160 | 10 | 317.297 | 86.416 | 11.850 |

### Both clocks and equal windows

The scheduled clock starts at the planned arrival. The actual clock
starts when the outer client accepts the item, **before** its queue.
Entry is the payload marker. Completion requires successful verification.
Each cell had 160/160 Git arrivals due before its last verified repair.
Every arm therefore has the same Git 1–160 busy window in all four seeds.
No timed receipt was over 10 ms late. The gate requires at least 100 busy
items per cell, p95 strictly below one second in **every** cell and the
pooled arm, complete validation and cleanup.

P50 / p95 / p99 in ms, nearest rank over the 640 observations per arm.
[All cell and pooled quantiles](repair-identity/latency.csv) retain both
clocks, separate windows and strict counts. Missing endpoints rank at
infinity. Timestamps and durations in the raw rows and tables are in
microseconds unless otherwise labeled.

| Arm | Plan to entry | Plan to verified | Actual to entry | Actual to verified |
|---|---|---|---|---|
| A | 158.867 / 2,131.765 / 2,585.635 | 191.073 / 2,163.021 / 2,616.825 | 156.816 / 2,129.709 / 2,584.698 | 189.013 / 2,160.965 / 2,615.888 |
| B | 75.912 / 453.173 / 594.542 | 117.522 / 495.002 / 636.196 | 75.093 / 452.293 / 593.198 | 116.386 / 493.555 / 634.852 |
| C | 34.985 / 62.072 / 125.554 | 68.919 / 95.969 / 159.750 | 34.212 / 61.724 / 123.651 | 67.958 / 95.650 / 157.847 |
| D | 73.030 / 389.682 / 505.810 | 115.910 / 430.293 / 548.315 | 72.240 / 388.289 / 504.822 | 113.986 / 429.005 / 546.927 |

Scheduled completion p95 in ms and count strictly below one second.
Burst Git 1–40 arrives every 100 ms, then Git 41–160 every 250 ms
through 34 s. A digest follows every fourth Git by 50 ms.

| Arm | Burst | Steady | Non-Git digest |
|---|---:|---:|---:|
| A | 2,288.534 (40/160) | 1,710.633 (428/480) | 1,990.717 (113/160) |
| B | 627.528 (160/160) | 155.949 (480/480) | 545.726 (160/160) |
| C | 110.293 (160/160) | 94.669 (480/480) | 79.883 (160/160) |
| D | 544.093 (160/160) | 149.512 (480/480) | 473.720 (160/160) |

## Where the time went

The [pinned auto implementation](https://github.com/yorkiemakoto/hocket/blob/951dd219bc64ea2e52caff4ff9a931ccc09cce4b/crates/hocket-core/src/worktree.rs#L718-L768)
warns on a fallback attempt for creation (`task`) or removal (`path`).
The [collector](../scripts/bench/repair/client/measure.py#L77-L123)
drains daemon stdout at `RUST_LOG=info`. After shutdown it retains counts
and [maps warnings](../scripts/bench/repair/client/identity_plan.py)
to local permit numbers. Raw logs, paths and daemon task IDs are discarded.

- **A** had 8,996 create warnings across 8,996 verified stages. Every
  permit matched once and every warning indicated linked HEAD/reflog
  initialization. This supports 8,996 failed gix creates followed by
  8,996 successful CLI fallbacks, with zero primary creates by subtraction.
- **C** had zero observed create warnings. Neither SDK arm had removal or
  unclassified warnings. Under complete warning delivery the residual
  counts are 8,996 primary creates in C and 8,996 primary removals in
  each SDK arm. These are **conditional estimates**. No positive per-call
  gix success events were recorded. Exact primary success totals remain
  unconfirmed. Source validation can silently fall back and is uncounted.
- **B and D** each logged 8,996 successful CLI adds and 8,996 successful
  CLI removals directly. Their per-fixture gates covered 254.180 and
  253.839 cumulative seconds of Git operations respectively. Total waits
  for those gates were 72.913 and 71.166 seconds, of which 62.896 and
  61.225 occurred while still holding a start permit.

Two permits are available simultaneously. The [service table](repair-identity/service.csv)
sums each dispatch-to-release interval through the last verified command
of its cell. The last four columns are **permit-seconds**, summing to
twice elapsed wall time before rounding. A suspended read can finish
cleanup after its start permit is returned.

| Arm | Four batches, wall s | Dispatch to entry | Payload | Exit to return | Unoccupied |
|---|---:|---:|---:|---:|---:|
| A | 505.342 | 805.548 | 178.434 | 25.371 | 1.332 |
| B | 344.618 | 427.185 | 176.177 | 83.944 | 1.931 |
| C | 205.211 | 203.011 | 178.728 | 26.385 | 2.298 |
| D | 343.641 | 425.155 | 176.271 | 83.879 | 1.978 |

Across four blocks A consumed 602.536 more permit-seconds before entry
than C and took 300.131 more wall seconds. Timed Git receipt-to-permit p95 was
2,039.701 ms in A and 36.986 ms in C. Dispatch-to-entry p95 was 94.175
and 26.210 ms. The observed provisioning-to-running p95 was 74.305 and
4.189 ms over 640/640 timed calls in each arm. Across all stages that
snapshot interval was available for 8,996/8,996 in A and 8,993/8,996
in C. Three provisioning observations were absent in cell 15. The
table reports valid pair counts and skips missing or reversed snapshots.

This locates a substantial difference before payload entry as permits
turn over. The SSE snapshots include observation delay and can span
worktree creation and output setup. Internal queue, pure Git time,
backend validation, lock time and exact removal time on the SDK are
unmeasured. Intervals spanning suspended reads include the simulated
wait. The next useful check would instrument successful backend choices
and safe registration lock boundaries in a separately registered build.

### The requests at p95

[The nearest-rank rows](repair-identity/slow.csv) and
[overlapping permit holders](repair-identity/holders.csv) identify the
actual request at each cell and pooled p95. The following are durations
on two individual rows. No subtraction between quantiles is involved.

| Arm and request | Receipt lag ms | Queue ms | Dispatch to entry ms | Payload ms | Exit to verified ms | Total ms |
|---|---:|---:|---:|---:|---:|---:|
| A, cell 11 Git 35 | 2.056 | 2,038.451 | 91.258 | 27.559 | 3.697 | 2,163.021 |
| C, cell 5 Git 115 | 0.093 | 39.483 | 23.249 | 29.480 | 3.664 | 95.969 |

Git 35 arrived while Git 21 and fix 768 held permits 60 and 61.
Permits 60–96 intersected its wait. Both slots were occupied for
2,037.208 ms and one for 1.243 ms, or 4,075.659 permit-ms. Permit 97
went to Git 35. Its own observed provisioning-to-running interval was
72.754 ms. The terminal SSE event followed payload exit by 3.469 ms,
then stream close and verification took 0.228 ms. Git 115 in C waited
behind fixes 618 and 362, with both slots occupied for 39.462 ms and
one for 0.021 ms. Its own provisioning-to-running interval was 2.544 ms.

## Throughput and last repairs

[Per-cell and pooled summaries](repair-identity/summary.csv) count verified
repairs divided by time through the last verified command. Batch and
teardown time sum over four cells. Longest first entry is measured from
zero and worst fix wait from receipt. Repair tails run from zero through
verified fix. Values below use seconds except throughput and RSS.

| Arm | Batch sum | Repairs/s | Last first entry | Worst fix wait | Repair p95 / p99 / max | Peak MiB | Teardown sum |
|---|---:|---:|---:|---:|---|---:|---:|
| A | 505.342 | 8.105 | 126.024 | 2.979 | 121.184 / 125.620 / 126.617 | 67.5 | 2.754 |
| B | 344.618 | 11.886 | 86.403 | 2.510 | 82.672 / 85.485 / 86.889 | 51.4 | 2.230 |
| C | 205.211 | 19.960 | 51.492 | 1.236 | 49.291 / 50.972 / 52.029 | 67.8 | 2.833 |
| D | 343.641 | 11.919 | 86.058 | 2.229 | 82.458 / 85.331 / 86.466 | 51.3 | 2.219 |

By 34 s each [source](repair-identity/progress.csv) had verified
47–49 fixes in A, 82–87 in B, 155–162 in C and 83–87 in D. All
finished 256 per source. Even in C, one repair waited 51.492 s
for its first payload entry. This finite test cannot rule out starvation
under sustained arrivals. RSS samples combine driver and daemon,
excluding descendants. Peak one-minute load was 7.44 and minimum
sampled free space exceeded 13 GiB. Eight cells required one 10-second
pre-launch wait on the single-process CPU guard. Setup and those waits
are outside command timing. The 16 batches totaled 1,398.813 seconds.

## What changed between arms

Each fresh fixture starts at commit `e3c4ceb37443ef7e7e76d4eaef21a3246ebc4bc5`
and tree `e4476250d9d95c10cf7e961c61e787d788d3927a`. The seed commit uses
command-scoped values only. No host Git profile, global setting change,
provider credentials or external model call. All arms set
`user.useConfigOnly=true` locally. Before time zero the
[driver](../scripts/bench/repair/client/identity_run.py) reads both local
and effective fields and checks the source plus a fresh detached worktree.
It checks HEAD, tree, clean status, the linked HEAD reflog and removal.

| Arms | Local and effective name/email | Strict committer check in source / checkout | Reflog |
|---|---|---|---|
| A, B | Absent | exit 128 / 128 | empty name and email |
| C, D | Fixture and test@example.invalid | exit 0 / 0, both match | fixture |

A missing strict identity alone can still let external Git derive an OS
identity for a non-strict reflog. The isolated anonymous Git processes get
a single space for the name and an empty email, confirmed empty after
normalization. The daemon sees neither variable. It finds external Git via
a private launcher in **both** SDK arms. Native asyncio execs the system
Git directly with the same effective environment. The extra launcher can
cost the SDK on fallback. This comparison includes all of those effects.
The evidence stores check outcomes, without names from the machine or logs.

- **A/C** use the installed Python SDK with the default auto backend of
  the [separate #37 daemon](repair-identity/preflight/build.txt). One
  sender calls the public API over loopback HTTP, observers watch SSE,
  verify terminal state and released resources and exit the streams.
  After timing, the client reads back one finished task and its log.
- **B/D** use native Python 3.12 asyncio, the same client queue and a
  [per-fixture gate](../scripts/bench/repair/client/measure.py#L375-L467)
  around each **entire** Git CLI add or remove, through process exit.
  Payloads, model waits and validation stay outside. No server, HTTP,
  SSE, ownership protocol or readback. The
  [runtime's Unix coordination](https://github.com/yorkiemakoto/hocket/blob/951dd219bc64ea2e52caff4ff9a931ccc09cce4b/crates/hocket-core/src/worktree.rs#L214-L389)
  covers a shared Git directory. It can unlock before gix checkout or
  [when fallback registration links become readable](https://github.com/yorkiemakoto/hocket/blob/951dd219bc64ea2e52caff4ff9a931ccc09cce4b/crates/hocket-core/src/worktree.rs#L533-L626).
  The longer native gate can penalize the CLI. Adding up its waits cannot
  predict the performance of an equally safe narrower lock.

All four use one unweighted `CallQueue` shared by four mixed producers on
one event loop. Each has a 256-read call plus short work and dependent fixes.
Two start permits, two CPU and two I/O scheduling slots, 16 mock streams,
32 live client commands. A read holds its checkout through suspension,
releases a start permit on observed suspension and reacquires compute
for cleanup. Each read, fix and short command gets a separate worktree.
The coordinator checks a real failing test, supplies one of two fixed
answers after a [replayed interval](deepseek-intervals.jsonl), then
checks the edit, three passing cases, exact patch and report. Commands
copy the tiny fixture inputs and compare a file against HEAD. This does
not test a large repository, independent clients, live DeepSeek quality
or a new feature of the default scheduler.

## Read or reproduce

The [registration](../scripts/bench/repair/client/IDENTITY.md) is frozen
at `a3b7edd64b1afc1c86c58fbb1e35cd6d28c434d5`. The
[manifest](repair-identity/series.json) pins input and installed-module
hashes, wheel versions, host guards, the balanced order and every cell
digest. Each [compressed cell](repair-identity/cell-01.json.gz) contains
`keys` and `rows` in receipt order. Zip the two to recover one event record
per stage. See the [archive](repair-identity/) for the 16 raw cells, two
representative exports, generated tables and separate controls.
The SDK driver is `5303880c49eb0a40a028f45f5a4c943d8aa21c2e`.
The independently built release is
`951dd219bc64ea2e52caff4ff9a931ccc09cce4b`, SHA-256
`0846dc308338e841b0f1a82ab775571b63522a5116e7343435319d0737a892af`.
The measurements apply to this specific two-PR combination.
The earlier [stopped series](repair-paired.md) and
[128-repair diagnostics](repair-diagnosis.md) remain separate.

At this evidence revision, verify the archive with the Python standard
library only. It rechecks the schedules, all stage rows, Git journals,
snapshots, exports, cleanup, warning maps, controls, CSVs, SVG and
[checksums](repair-identity/SHA256SUMS). No daemon or SDK installation
is needed for this step.

```sh
python3 -IB scripts/bench/repair/client/identity_report.py docs/repair-identity
```

For a **new** experiment, keep this evidence checkout for the verifier,
then run from a second clean checkout of the pinned driver. Use the same
12-CPU Mac, interpreter versions, offline wheel set and exact existing
release binary. Point the variables at local absolute paths. Stop if
any expected check fails. The synthetic fault command must exit nonzero
with the first remove failure and three unrun cells. Never resume a
stopped plan or reuse an output directory.

```sh
set -eu
audit=/path/to/evidence/scripts/bench/repair/client/identity_report.py
export PYTHON_DRIVER=/path/to/python3.12.16
export WHEELHOUSE=/path/to/offline-wheels
export HOCKETD=/path/to/pinned/release/hocketd
ulimit -n 1200
out=$(mktemp -d)
run=scripts/bench/repair/client/identity.sh
"$run" plan "$out/plan"
if "$run" fault "$out/fault"; then exit 1; fi
"$run" smoke "$out/smoke"
"$PYTHON_DRIVER" -IB "$audit" "$out" --qualify
# Only for a separate approved series after the registered gates pass.
"$run" full "$out/full"
"$PYTHON_DRIVER" -IB "$audit" "$out" --replication --write
"$PYTHON_DRIVER" -IB "$audit" "$out" --replication
```

The shell installs the local SDK in a private environment without a package
index. The measurement uses the Mac's Python 3.9.6 for the payload, Git
2.54 and Python 3.12.16 for both clients. Cold calls count. A host guard,
failure, timeout, invalid report or cleanup error ends the entire series.

### Qualification evidence excluded from the scores

- A [pre-registration environment check](repair-identity/preflight/environment.json.gz)
  passed blank name/email overrides to the **daemon** and observed zero
  creation warnings for 32 commands. Blank variables can behave differently
  from absent variables. The registered driver confines them to external
  Git as described above.
- The [first qualification](repair-identity/preflight/first/smoke/series.json)
  at `e9b21ab05a03ab4ddc1a1c97cab4921f60c2baf0` stopped after A.
  The 32 successful commands produced 32 create warnings but zero mapped
  permits. A [one-task diagnostic](repair-identity/preflight/format.json)
  found quoted tracing IDs. The [parser fix](https://github.com/yorkiemakoto/hocket/compare/e9b21ab...5303880)
  accepts one matched pair of quotes. No workload, order or score changed.
- [Final qualification](repair-identity/preflight/accepted/smoke/series.json)
  verified all 128 stages and cleanup. Both SDK arms had 32 ACKs,
  terminal observations and stream exits. A mapped 32 creation warnings,
  C observed none. Each native arm completed 32 add/remove pairs.
  The [fault control](repair-identity/preflight/accepted/fault/series.json)
  injected exit 128 on the first remove, classified `commondir`, closed
  admission and removed the private root. Nine stages dispatched, 23
  unsent, no verified success, three other cells untouched. Both sets of
  dry runs, faults and smoke records remain in the archive.
