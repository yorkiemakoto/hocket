# Registration for a paired anonymous Git runtime test

**Plan only.** No candidate has been supplied. This protocol fixes the
comparison before the implementation and the two-build manifest. The
[previous identity experiment](https://github.com/yorkiemakoto/hocket/blob/a01981a68ea14ec3799307f0fcd70e77024fd3cd/docs/repair-identity.md), its
32-warning baseline smoke and all earlier archives stay read-only.
There is no continuation, borrowing of measured cells or joint score.
The next experiment needs its own approved release artifacts and launch.

## Arms and one fixed order

Use the same 12-CPU arm64 Mac, one serial series of 16 fresh processes,
the [pinned environment and windows](candidate.lock.json), and these
**new** arm definitions. B has no daemon. C and D use the exact same
candidate executable. Each A measurement runs the original release again.

| Arm | Client | Runtime | Fixture committer |
|---|---|---|---|
| A | Installed SDK auto | #37 `951dd219bc64ea2e52caff4ff9a931ccc09cce4b` | Absent |
| B | Native Python 3.12 asyncio, guarded Git CLI | None | Absent |
| C | Installed SDK auto | Reviewed candidate for item 407 | Absent |
| D | Installed SDK auto | Same candidate | Local synthetic |

| Seed | Left to right | Delay sum (ms) | Indices |
|---:|---|---:|---|
| 1 | A B D C | 379113 | first 1024 |
| 2 | C D B A | 376405 | second 1024 |
| 3 | B C A D | 378116 | third 1024 |
| 41004 | D A C B | 378615 | first 1024 of second permutation |

Two pairs of reverse orders. Each arm takes each position once, each
directed adjacent pair once. Reuse the [3,072 observations](../../../../docs/deepseek-intervals.jsonl)
from release at 1,024 in file/call order. Round EOF minus flush with
`(us + 500) // 1000`. Sort zero-based indices by ascending SHA-256 of
UTF-8 `repair-v1/{index}`, or `warm-41004/{index}` for the last block.
The lock hashes each ordered compact JSON index array without whitespace.
The last block overlaps the first three by 350, 357 and 317 indices.
All windows were used before. They pair actual new executions on identical
inputs and supply no new independent model observations. No network model.

## Workload and costs

Inherit the [identity fixture](IDENTITY.md) and
[execution contract](PAIRED.md) with the arms, gates and reporting in
this registration. All arms use the same clean installed SDK, unweighted
CallQueue on one event loop and four mixed producers. Two start permits,
32 live commands, two CPU and two I/O scheduling slots and 16 simulated
streams. Release a start at observed suspension or completion. No queue
access to operation labels, probe IDs, durations or future events.

Start timing before receiving four ordered calls of 256 reads. Read call
and short stream index i use source (i + seed) mod 4. Fixes inherit their
read owner and arrive on successful read verification. Git 0 is due at
zero, received 1,025th before dispatch. Keep its actual receipt, permit
number, dispatch, entry and verification separate. Git 1–40 every 100 ms,
41–160 every 250 ms through 34 s, a digest 50 ms after every fourth timed
Git. The slower window can inherit backlog from the burst. Include cold
work. Allow one qualifying eight-repair smoke block in A B D C order with
the previous seed-zero inputs and no measured warm-up or tuning.

Use one fresh temporary source per cell. Verify the fixed commit and tree,
detached HEAD, clean status, local and effective config, strict committer
in source and detached checkout, normalized reflog and removal before timing.
Only D gets temporary local name and email. Disable global and system Git
config. Keep empty overrides only on anonymous external Git used for
identity checks and worktree management, out of gix. The payload's read-only
diff has its own environment. SDK external Git uses the same private
launcher in all SDK arms. Native CLI execs directly with the corresponding
environment. No changes to host config.

Each stage gets a new checkout. Keep the read tree through the mock delay,
then reacquire compute for cleanup. Use the same failing test, bounded
reply, edit, three passing cases, patch and report checks. Verify source,
worktrees, registrations, ownership and private-root removal. B keeps the
per-fixture gate through each entire add/remove subprocess. Work outside
these mutations can overlap. The original runtime can unlock earlier.
The CLI avoids HTTP/SSE, service state, ownership checks and post-run
status/log readback. SDK uses the public loopback API and streams, checks
leases, terminal state and stream exit and reads back one result and log
after timing. These differences prevent a general ranking.

## Release and evidence gates

1. Pin the original [build record](https://github.com/yorkiemakoto/hocket/blob/a01981a68ea14ec3799307f0fcd70e77024fd3cd/docs/repair-paired/build.txt)
   and binary SHA-256 `0846dc308338e841b0f1a82ab775571b63522a5116e7343435319d0737a892af`.
   Before future qualification, commit a separate two-build manifest,
   reviewed candidate build record and link by digest to the item 407
   evidence. Require distinct commit, executable digest and build record.
   Verify actual files, role, version, source tree and Cargo.lock declaration.
   Check clean inputs and both releases before each cell. No implicit
   binary, default rollback, substitute release or in-place rebuild.
2. Pin the SDK sources to the previous reviewed archive, rebuild a
   deterministic wheel from this branch and check its SHA-256. Check exact
   wheelhouse files and digests, installed distributions including pip,
   Python executables, payload, Git and OS against the lock. Install once
   from offline wheels into a private venv for the timed series. Recheck
   these versions and hashes against the lock, beyond cross-cell equality.
3. Before qualification run injected stop and parsing controls plus
   separate, untimed, single-command functional probes. A pinned
   **forced** gix or Git CLI success proves only its own forced path.
   A checked CLI add in an isolated auto probe establishes CLI use there.
   Only in separate candidate auto probes, on the very same release,
   enable `RUST_LOG=info,hocket_core::worktree=debug`. Confirm the real
   format and preserve only local permit, backend, success and event
   order. Expect a single primary result per task followed by exactly
   one fallback result on a recoverable primary error, matching a create
   warning. Primary failure plus fallback success is one successful
   creation. Reject unmapped, missing, duplicate, out-of-order or
   contradictory evidence, failed commands and cleanup errors. The
   proposed event contract needs joint validation before launch.
4. The 32-stage baseline smoke still needs 32 mapped HEAD/reflog
   creation warnings. B requires 32 verified add/remove pairs. For C
   and D verify mapping, counts, terminal and cleanup integrity without
   selecting for a warning total. A correct reduction to zero must be
   admissible. **All SDK smoke and measured cells use ordinary info
   logging.** No debug flags, extra Git probes or one-arm instrumentation
   during measurement. Use (cell, permit) for warning events. Store
   separate creation and removal attempts, terminal outcomes and
   unknowns. Missing positive backend evidence stays unknown. No inference
   of gix success from silence or extrapolation from a probe. Source
   validation can silently fall back. Never retain raw IDs, logs or paths.

## Stops, denominators and decision

Before each cell require 1,200 descriptors, free space at least 10 GiB,
load at most 8, no active compiler/build/daemon above 20% CPU, top process
below 150% and total below 600%. Allow 300 s to settle in 10 s steps.
Stop on free space at or below 8 GiB, driver plus daemon RSS at least
512 MiB, 30 consecutive one-second load samples over 18, 10 s command or
CLI operation timeout, 60 s smoke or 300 s full work watchdog. Bound the
whole child including setup, verification, shutdown and collection to
90 s smoke or 360 s full. On parent expiry stop only owned processes,
record cleanup status or unknown and halt.

Close admission at first observed failure before permit release. Keep
in-flight submissions, acknowledgements, terminals and unconfirmed
stream exits separate. Stop the series on any error, missing report,
input drift, timeout, invalid evidence or cleanup failure. Retain the
prefix, first error, last observed event, partial rows and unrun suffix.
No retry, replacement or resume. Keep 16,384 planned repairs, 35,984
stages including conditional fixes and 2,560 timed Git. Distinguish
unreceived, unsent, unconfirmed, unresolved, failed, late (>10 ms),
timed out and unmeasured. A lost report leaves delivery unknown.

For each cell and each arm pooled after all four blocks, report nearest
rank p50/p95/p99 in integer microseconds and strict subsecond counts from
plan and actual outer receipt to entry and verified success. Missing
endpoints rank at infinity. Busy = timed Git due strictly before last
verified repair, all scheduled timed Git for incomplete cells. Report
busy, full 160, burst, slower window, digest and Git 0 even when lengths
differ. No retrospective intersection. Report throughput through last
verified command, batch duration, maximum first entry and fix wait,
repair p50/p95/p99/max from zero, receipts and progress by source at
34 s, peak load, RSS excluding descendants, disk, cleanup and residuals.
Sum permit time separately from wall time. Keep each actual p95 row and
its overlapping holders. Compare C−A, C−B, A−B and D−C within each seed,
including signs in reverse orders. Compare identical Git IDs across all
160 using paired stage differences, never sums of marginal percentiles.

**Primary pass** requires C to have at least 100 busy items per cell,
scheduled busy verification p95 strictly below 1 s in every cell and
pooled, all commands verified and all cleanups complete. Any completed
miss or insufficient busy coverage fails this gate. Apply the same rule
to each other arm individually. Call a consistent reduction versus A
or B only when C's p95 is strictly lower in each paired block and pooled.
D checks configured compatibility under the same absolute gate, without
a contemporaneous configured old-runtime comparator. No equivalence or
causal backend claim. A stopped series has no verdict.
