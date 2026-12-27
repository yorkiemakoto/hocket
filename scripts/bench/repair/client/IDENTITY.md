# Four paired blocks for local Git committer visibility

This registration covers one new offline series. Never resume the
[stopped series](https://github.com/yorkiemakoto/hocket/blob/a01981a68ea14ec3799307f0fcd70e77024fd3cd/docs/repair-paired.md) or pool its results
or the [diagnostics](https://github.com/yorkiemakoto/hocket/blob/a01981a68ea14ec3799307f0fcd70e77024fd3cd/docs/repair-diagnosis.md) with this run.
No capacity or product claim follows from the smoke test. The question
is whether an identity visible in the disposable source changes the
default auto backend, costs and latency relative to a matched CLI.

## Locked inputs

Use the clean #36 driver descended from evidence
`d1d367f869fe983dc1cf69f1822cf24395a195f4` and CLI guard
`a2510ddfb7ac430726b29c7a4315ecd0d81d700f`. Use the [separate release
build](https://github.com/yorkiemakoto/hocket/blob/a01981a68ea14ec3799307f0fcd70e77024fd3cd/docs/repair-paired/build.txt) from #37
`951dd219bc64ea2e52caff4ff9a931ccc09cce4b`, SHA-256
`0846dc308338e841b0f1a82ab775571b63522a5116e7343435319d0737a892af`.
Require the same 12-CPU Mac, Git 2.54, clean Python 3.12.16 venv with
the local SDK installed from offline wheels, Python 3.9.6 payload, and
fixed source, dependencies, toolchain and executable hashes. Record
all on-path Python inputs including validation, configuration checks,
registration, build declaration, driver revision and binary digest.

| Arm | Execution | Disposable fixture |
|---|---|---|
| A | Installed SDK auto | No committer |
| B | Native asyncio Git CLI | No committer |
| C | Installed SDK auto | Synthetic local committer |
| D | Native asyncio Git CLI | Synthetic local committer |

All arms start from the same commit and tree in a fresh private repository.
The initial commit uses only command-scoped synthetic settings. Set
`user.useConfigOnly=true` locally everywhere. Only C and D get local
`user.name=Fixture` and `user.email=test@example.invalid`. No global
changes or host Git identity. Before timing, check effective config and
`git var GIT_COMMITTER_IDENT` in the source and one fresh detached
checkout, HEAD, clean status, checkout contents, reflog identity and
removal. Store only expected categories, statuses and hashes.

Git CLI can fill a missing name and email from the OS for a non-strict
reflog write even when strict identity fails. For anonymous CLI processes
only, use a single space for GIT_COMMITTER_NAME and an empty
GIT_COMMITTER_EMAIL. Git strips the space and writes empty fields. Assert
this on the disposable checkout. Do not pass either environment field to
gix, which can treat even empty values as present. The isolated daemon
resolves external Git through a private launcher which immediately execs
the system Git with the appropriate environment. Native asyncio uses
direct exec with the same effective environment. Keep this strongest
guarded native launcher. External Git startup on the daemon can include
the launcher cost. Both configured and anonymous SDK arms use the same
launcher mechanism. Do not attribute the effect exclusively to gix time.

## One fixed schedule

One untimed-for-analysis smoke block A B D C (eight repairs each, original
seed 0 schedule and waits), plus independent fault controls. Require clean
smoke results, 32 CLI add/remove pairs per CLI arm, all 32 ACKs, terminal
observations and SSE exits per SDK arm, and corroborated create fallback
counts on A and C (32 and 0). Retain the smoke and negative controls
separately. No other measured-cell warmup, cache priming or tuning.
Each full cell has its own fresh process, setup checks and, on SDK,
daemon. Include cold requests and all work after time zero.

| Seed | Serial order |
|---:|---|
| 1 | A B D C |
| 2 | C D B A |
| 3 | B C A D |
| 41004 | D A C B |

These are two pairs of reverse orders. Each arm occupies each position
once. The twelve directed neighbor pairs each occur once. The 3,072
recorded release intervals and rounding follow [trace](../protocol.py).
Seeds 1–3 use successive disjoint slices of 1,024 from the permutation
by SHA-256 of `repair-v1/{index}`. Seed 41004 takes the first 1,024 from
the permutation by `warm-41004/{index}` over the **same** intervals.
This fourth ordering overlaps the first three in observations. Report
matched signs and differences without assuming independent model data.
No real model requests. No changes or fitting after observation.

Keep [PAIRED](PAIRED.md) workload, CPU and I/O scheduling limits of two
each, 16 simulated streams, 32 active commands, **unweighted** CallQueue
and two start permits. Four mixed producers share one client event loop.
Four ordered calls of 256 enter at time zero. Map calls and short work
by (index + seed) mod 4. Fixes inherit the read source. Same inputs and
scheduled sequence per seed. Conditional fixes and actual permit order
depend on completion. Receive Git 0 at position 1,025 before dispatch,
report its real permit, entry and verification. Git 1–40 at 100 ms intervals,
41–160 at 250 ms intervals through 34 s, digest 50 ms after every fourth.
Use identical read, failed test, bounded reply after the replay wait, fix,
three passing tests, patch and report verification. Each read, fix and
short command gets a new worktree. Preserve the read checkout over the
wait. Return the start permit at observed suspension or after completion.
CLI holds the fixture-local gate only for Git add/remove, charges operations
to compute capacity and preserves native subprocess execution. No retries.
SDK uses create, public SSE, stream exit and extra post-run status/log
readback. CLI has no HTTP, server state, ownership checks or SSE.

Use the existing per-operation CLI markers and SDK stream snapshots.
No polling of task state or per-task diagnostic subprocesses. Count
the fixed release's create/remove fallback warnings after shutdown.
Correlate only local permit numbers, suppress IDs, paths and raw logs.
Count gix successes by subtraction for verified operations only when the
mapping is complete. Never infer success or zero from a lost report.
Validation fallback is uninstrumented. SDK provisioning and running are
first observed snapshots. Show coverage, never impute exact internal
queue, Git lock or removal durations from them.

## Gates, outcomes and analysis

Before every launch require 1,200 descriptors, at least 10 GiB free,
one-minute load <=8, no other active build or daemon above 20% CPU,
no process >=150% and total sampled CPU <600% (one logical core = 100%).
Allow 300 s for settling, then stop. Store only aggregate observations.
Once running keep the original sample guard, <=8 GiB free, driver plus
daemon >=512 MiB or 30 consecutive one-second load samples >18 stop
the run. Child RSS omitted. Ten seconds per command and CLI operation,
60 s smoke or 300 s full watchdog. On any failure, timeout, invalid
evidence, cleanup problem, changed inputs, missing child or host stop,
save observations and halt the series. No retries, replacement or resume.
Preserve unknowns, conditional fixes and all unstarted cells. The budget
is 16 cells, 16,384 repairs, 35,984 stages and 2,560 timed Git calls.

Use nearest rank in integer microseconds from plan and outer receipt to
payload entry and successful verification. Count missing endpoints at
infinity, late receipts >10 ms, failures, timeouts, unresolved, unreceived
and unsent separately. A busy timed Git is due strictly before the last
verified repair or any timed Git on an incomplete cell. Keep burst and
slower segments separate. Report p50/p95/p99, strict <1 s counts, N+1,
resource peaks, cleanup, verified repairs/s through the last validated
command, longest first wait, worst fix wait, repair tails and per-source
progress at 34 s. Finite completion does not prove absence of starvation
under sustained arrivals. Sum dispatch-to-release intervals clipped at
last validation, split at payload markers. Separate cumulative permit
time and wall time. For each busy planned p95 identify its actual row
and intersect its waiting interval with every other permit.

Compare C−A, D−B, A−B and C−D within each seed. Pool raw samples only
within a single arm after all four complete blocks. For each arm require
at least 100 busy samples per cell, every cell and pooled planned busy
completion p95 strictly below 1 s, all commands verified and all cleanups
complete. Preserve misses even if an aggregate looks favorable. A stopped
series has no verdict. No weighting, runtime changes or post hoc selection.
