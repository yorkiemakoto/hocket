# Installed SDK and two asyncio controls with 1,024 repairs

**The installed SDK missed one second on all three completed auto Git cells.**
With four producers and CallQueue, busy Git p95 was **1,488.177 ms** through
the SDK, **359.152 ms** through asyncio with Git CLI worktrees and **83.465 ms**
through asyncio with empty directories. The SDK verified all 1,024 repairs
in that cell. Git CLI completed the batch about 31 seconds sooner.

**The series stopped in cell 10 of 36.** The single-source Git CLI
BatchQueue control raised an error. Nine cells finished, one is incomplete
and 26 never started. All observations are from seed 1. No group has its
three required rounds. There is no pooled result, pass or general ranking.

[Raw records](repair-paired/) · [Per-cell results](repair-paired/rounds.md) ·
[All 36 plans](repair-paired/coverage.csv) · [Burst and steady distributions](repair-paired/phases.csv) ·
[Preregistration](../scripts/bench/repair/client/PAIRED.md)

![Busy Git p95 for the nine completed cells. The three SDK auto cells exceeded one second.](repair-paired/busy.svg)

## What ran

This combines [driver d080734](https://github.com/yorkiemakoto/hocket/commit/d0807344491184d737fa8bb29a7efde44d7c1636)
from #36 with a [separate release build of 951dd21](https://github.com/yorkiemakoto/hocket/commit/951dd219bc64ea2e52caff4ff9a931ccc09cce4b)
from #37. The measurements apply only to this combination. The
[earlier SDK results and failures](repair-client.md) retain their original versions.

Three paths used a fresh virtual environment with the local SDK installed
and Python 3.12.16 as driver. All invoked the same Python 3.9.6 payload,
validated the failing test, replayed a bounded answer, applied a local edit,
checked three passing cases and verified each patch and report. Only the
two distinct artifact sets are retained. All model waits replayed recorded
intervals locally. **No live DeepSeek calls or paid requests.**

- **SDK auto** used the installed public client, loopback HTTP create, SSE
  observation and stream exit for each task. The private daemon used default
  auto Git (gix with CLI fallback). One status and log readback per cell,
  source verification, daemon shutdown and root deletion are reported separately.
- **asyncio Git CLI** ran native subprocesses with a new detached Git worktree
  per command, retained it over the read wait and charged removal to compute
  capacity. It is the closest isolation comparison. Process startup, locking
  and ownership checks differ. Both asyncio paths lack server records, HTTP,
  SSE and the extra readback. The faster **asyncio empty** control retains
  the earlier private-directory isolation and omits Git checkout and removal.
- Four batches of 256, plus short Git and digest calls, shared one queue
  and event loop. W4 assigns one batch and mixed short work to each of four
  producers. W1 keeps those calls and merges the keys. Two CPU and two I/O
  slots, 16 simulated streams, two start permits and 32 active commands were
  fixed. Both opt-in queues were kept on every path. These timings do not
  measure fairness across independent clients or the daemon on its own.

## Arrival and completion

All 160 timed Git checks were busy in each completed cell. Git 0 is separate.
Times below are milliseconds from **planned arrival to verified success**.
The actual clock starts at outer receipt before admission. With W4 CallQueue
this gives 1,487.799 ms p95 on the SDK, 358.159 ms with Git CLI and
82.776 ms with empty directories. P95 must be strictly below
1,000 ms in every round and the three-round pool, with at least 100 busy
checks per round and all work verified and cleaned up.

| Cell | Sources | Path | Queue | Busy p50 / p95 / p99 | Burst p95 | Steady p95 | <1 s planned / actual, of 160 | Repairs/s | Last first entry, s |
|---:|---:|---|---|---:|---:|---:|---:|---:|---:|
| 1 | 4 | asyncio empty | Batch | 273 / 377 / 445 | 377 | 372 | 160 / 160 | 23.18 | 43.59 |
| 2 | 4 | SDK auto | Batch | 715 / 1,325 / 1,400 | 1,351 | 1,011 | 124 / 124 | 9.41 | 108.15 |
| 3 | 4 | asyncio Git CLI | Batch | 491 / 794 / 918 | 827 | 681 | 160 / 160 | 13.07 | 77.92 |
| 4 | 4 | asyncio empty | Call | 62 / 83 / 127 | 84 | 82 | 160 / 160 | 22.48 | 44.90 |
| 5 | 4 | SDK auto | Call | 169 / 1,488 / 1,893 | 1,590 | 764 | 134 / 135 | 9.33 | 109.20 |
| 6 | 4 | asyncio Git CLI | Call | 118 / 359 / 462 | 419 | 144 | 160 / 160 | 12.98 | 78.32 |
| 7 | 1 | asyncio Git CLI | Call | 115 / 355 / 397 | 394 | 141 | 160 / 160 | 12.99 | 78.20 |
| 8 | 1 | SDK auto | Call | 168 / 1,382 / 1,653 | 1,572 | 800 | 134 / 134 | 9.26 | 109.99 |
| 9 | 1 | asyncio empty | Call | 63 / 81 / 94 | 82 | 75 | 160 / 160 | 22.17 | 45.56 |
| 10 | 1 | asyncio Git CLI | Batch | 697 / ∞ / ∞ | 734 | ∞ | 88 / 88 | — | 840 missing entries |

[Phase CSV](repair-paired/phases.csv) gives nearest-rank p50/p95/p99 in µs
to payload entry and verified completion from both clocks. Burst covers
checks 1–40 at 100 ms spacing, steady covers 41–160 at 250 ms spacing.
Missing endpoints count at infinity. The stage columns use only observed pairs
and include their counts. [Round tables](repair-paired/rounds.md) give
exact µs-resolution values in ms, repair tails, throughput, peak resources
and cleanup. Throughput ends at the last verified command. No received
timed Git was over 10 ms late. There were no reported command timeouts.
The nine completed cells had no failed or discarded commands. Peak sampled
driver plus daemon RSS was 64.53 MiB, excluding command descendants.

Git 0 was receipt **1,025** in every started cell. Its permits in order
were 9, 9, 8, 9, 8, 9, 8, 9, 8 and 5. Each finished under one second.
[Coverage](repair-paired/coverage.csv) includes its receipt, dispatch,
entry and finish timestamps in µs for each started cell. Native send and
ACK denote local dispatch. Only SDK rows have remote terminal observations.

### Where the SDK waited

In the W4 CallQueue pair, receipt-to-dispatch p95 was **1,373.387 ms**
for SDK auto and **276.486 ms** for Git CLI. Dispatch to entry measured
81.389 and 55.550 ms, payload time 30.069 and 30.151 ms, and exit to
success 5.568 and 15.197 ms. SDK POST p95 was 2.374 ms and SSE close
p95 was 0.334 ms. The largest observed wait was before dispatch.
These are marginal quantiles. They do not add to an end-to-end percentile.
Lease snapshots can also arrive late.

The SDK's four-source CallQueue median fell from 715 to 169 ms relative to
BatchQueue. Its steady p95 improved, but its burst p95 **increased**.
Only 20/40 burst checks finished within a second, versus 114/120 steady.
The worst fix receipt-to-entry wait grew from 1.343 to 2.494 s.
At 34 s each producer had completed 59–60 repairs under CallQueue.
The SDK took 109.802 s to finish, versus 78.865 s with Git CLI and 45.549 s
with empty directories. W1 CallQueue also missed the target. W1 BatchQueue
has no completed cell. Serial position, host drift and a single seed prevent
isolating a source effect.

A useful next experiment would measure how long each start permit stays
occupied across checkout, payload and suspension, then compare bounded
admission windows on **all** paths under a new protocol. The same two
permits can limit intake when service takes longer. Current observations
cannot isolate a specific Git lock, HTTP cost or scheduler cause.

## Stop and denominators

[Cell 10](repair-paired/cell-10.json.gz) stopped at **16.818981 s** with
a native `ValueError`. Git 89 (permit 475) entered at 16.778154 s, exited
at 16.806873 s, began worktree cleanup at 16.809241 s and released its
permit at 16.819049 s without a verified completion. Fix 812 (permit 476)
acquired its slot at 16.807757 s, had no payload entry, and released at
16.819524 s, the last recorded task event. The worker records the stop
before returning its permit. That ordering points to the Git removal
path while another checkout was starting. The driver retained no Git
exit code or stderr. The specific filesystem cause is unknown.

- 475 adds and 471 removals were confirmed. Three other reads were
  suspended. The driver joined all local work and removed the temporary
  root at 16.931652 s. Independent per-worktree cleanup at failure remains
  unverified. The zero failed **states** in the generated table refers to
  remote terminal states. This native cell had one recorded run error.
- 1,319 of 2,249 planned stages reached the queue. 476 dispatched, 471
  verified and 1,773 never dispatched. No further dispatch followed the stop.
  Correct repairs were 179/1,024. The last observed first entry was 16.712190 s.
  Of 1,024 reads, 184 entered and exited the payload and 181 verified.
  That leaves 840 missing entries and 843 missing verifications. Fixes
  had 179 entries and verifications, leaving 845 missing. Of those, 843
  were never received, one queued and one dispatched without an entry.
  Complete repair tails and throughput are unavailable. Peak live count
  was 12, sampled RSS 38.19 MiB, load 5.10–5.40 and minimum free space
  13.38 GiB. No host limit fired.
- Git 1–88 passed within one second. Git 89 entered, exited
  the payload and reached cleanup without verification. Checks 90 and 91
  queued without dispatch. The other 69 had yet to arrive. Entry was 89/160
  under one second and completion 88/160. Both p95s are infinite. Digest
  was 22/40 within a second. The separate first check finished in 191.100 ms.
- Across **all planned cells**, 20,712/80,964 stages and 9,395/36,864
  repairs verified. Five dispatched stages lacked verified completion.
  The other 60,247 stages never dispatched, including conditional fixes.
  Of 5,760 timed Git plans, 1,528 verified and 1,440
  finished under one second from plan (1,441 from receipt). These are
  coverage counts only. The 26 untouched cells account for 4,160 timed
  Git plans. Seeds 2 and 3 never ran. No retry, substitution or pooling.

The [separate small-sample diagnosis](repair-diagnosis.md) identifies the
tasks holding both permits during Git 34, accounts for the batch time gap
and tests registration overlap. The original cleanup and checkout stages
overlapped. Their Git exit codes and exact process intervals remain unknown.

## Recheck offline

Run from the repository root with Python 3.9 or later. Neither command
starts a daemon. The first checks hashes and generated tables. The second
checks the plan and preflight records and regenerates the phase, coverage
and chart data in memory. Omitting `--check` from the first command returns
**1** as required for a stopped series.

```sh
dir=scripts/bench/repair/client
python3 -B "$dir/verify.py" docs/repair-paired --check
python3 -B "$dir/paired_report.py"
```

The [build record](repair-paired/build.txt) and [manifest](repair-paired/series.json)
identify the two commits, toolchain, SDK hashes and checked binary digest.
The [protocol](../scripts/bench/repair/client/PAIRED.md) is preserved as
registered before observation. Its introductory statement about future runs
describes that point in time. For a new independent reproduction, check out
the exact runtime commit in a separate clean clone with an empty target,
build offline as recorded, then use its absolute release binary and independently
checked digest with the exact driver checkout and a local wheelhouse. Follow
the protocol's dry-run and smoke commands before a new full series. The
stopped archive cannot be resumed.

[Preflight](repair-paired/preflight/) contains the dry-run plan and six
eight-repair cells. All 192 stages verified, with 64 Git CLI add/remove pairs,
64 confirmed SDK stream exits and two clean daemon exits. Separate fault
checks injected a fixture construction exception and a lost child reply.
The former had 32 unsent stages. The latter has unknown delivery and cleanup.
Each left the following five smoke cells untouched. A separate real local
SDK failure check replaced the commands in memory with `exit 7`. Two of
32 stages were sent and acknowledged, one failed, one had no observed terminal,
both streams closed and 30 were unsent. None of these checks enters the
formal measurements.
