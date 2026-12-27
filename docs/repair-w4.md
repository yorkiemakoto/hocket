# Busy Git latency during 1,024 offline repairs

**With the same installed SDK, replacing #37 with #39 reduced anonymous
busy Git p95 from 2,268.903 to 97.623 ms.** The guarded native asyncio
Git CLI measured 468.799 ms. New auto was faster at p95 in every matched
window and pooled. Both new auto and the CLI finished 640 of 640 timed
Git checks within one second. This comparison covers four mixed producers
sharing a queue on one Mac.

![The original auto missed one second in all four blocks. Both new auto configurations and native asyncio passed in all four.](repair-w4/scheduled.svg)

All 16 cells finished. [Coverage](repair-w4/coverage.csv) accounts for
**16,384 of 16,384 verified repairs and 35,984 of 35,984 verified stages**.
No timed Git was received more than 10 ms late. There were no missing
submissions, unresolved deliveries, command failures, timeouts, unconfirmed
stream exits or unconfirmed cleanups. No cells were restarted. Before
cells 9, 11 and 12, the busiest process exceeded the 150% CPU gate.
Each waited one 10-second guard interval and passed before launch.
Total measured cell time was 1,272.252 s. The serial invocation including
setup, checks and waits took about 22½ minutes.

## Busy Git

Each cell had 160 timed Git requests. All fell before the last verified
repair, so the busy and full windows coincide here. Timing starts before
bulk receipt. Scheduled time includes lateness. Actual submission means
the caller's outer queue receipt, before the permit and any HTTP request.
Entry is the first payload timestamp. Completion requires verification.
Percentiles use nearest rank in integer microseconds. Missing endpoints
rank at infinity. The [registered target](../scripts/bench/repair/client/SERIES.md)
requires at least 100 busy requests per cell and scheduled completion p95
strictly below one second in each cell and pooled, with all checks passed.

**Scheduled / actual completion p95 in ms**, then the scheduled
subsecond count out of 160. A is original anonymous SDK auto, B anonymous
native CLI, C new anonymous SDK auto, D new auto with a fixture identity.

| Seed · order | A | B | C | D |
|---|---:|---:|---:|---:|
| 1 · ABDC | 2235.611 / 2234.072 · 115 | 398.965 / 397.128 · 160 | 98.950 / 98.784 · 160 | 97.856 / 97.010 · 160 |
| 2 · CDBA | 2359.461 / 2357.416 · 113 | 434.767 / 432.726 · 160 | 95.507 / 94.925 · 160 | 95.471 / 95.349 · 160 |
| 3 · BCAD | 2251.983 / 2250.438 · 116 | 516.090 / 514.207 · 160 | 95.510 / 95.441 · 160 | 97.784 / 97.520 · 160 |
| 41004 · DACB | 2217.297 / 2216.818 · 116 | 453.923 / 452.104 · 160 | 98.425 / 98.044 · 160 | 94.582 / 94.242 · 160 |

**Pooled p50 / p95 / p99 in ms** from 640 requests per arm. Entry and
completion had the same strict subsecond counts under both clocks.

| Arm | Origin | Entry | Verified completion | Under 1 s |
|---|---|---:|---:|---:|
| A | Scheduled | 161.354 / 2236.796 / 2617.413 | 193.228 / 2268.903 / 2648.805 | 460/640 |
| A | Actual | 159.300 / 2234.736 / 2617.166 | 191.644 / 2266.843 / 2648.558 | 460/640 |
| B | Scheduled | 72.994 / 428.620 / 555.631 | 116.077 / 468.799 / 598.681 | 640/640 |
| B | Actual | 71.945 / 427.052 / 555.526 | 115.116 / 467.665 / 597.750 | 640/640 |
| C | Scheduled | 35.382 / 63.274 / 93.615 | 68.673 / 97.623 / 130.394 | 640/640 |
| C | Actual | 34.053 / 62.905 / 91.976 | 67.877 / 97.254 / 128.755 | 640/640 |
| D | Scheduled | 36.339 / 63.554 / 92.808 | 69.823 / 97.600 / 127.282 | 640/640 |
| D | Actual | 35.386 / 63.151 / 92.280 | 68.578 / 97.346 / 126.437 | 640/640 |

[Matched contrasts](repair-w4/pairs.csv) put C below A by 2,118.872 to
2,263.954 ms per block and below B by 300.015 to 420.580 ms. D minus C
ranged from −3.843 to +2.274 ms. Its pooled −0.023 ms difference does
not establish a configuration advantage or equivalence. There is no
configured #37 arm in this run.

[Same-ID comparisons](repair-w4/matched.csv) also show losses. C finished
later than A on one of 640 scheduled requests and later than B on 30.
For example, [cell 15](repair-w4/cell-15.json.gz), Git 70, took 241.205 ms
on C, including 162.249 ms inside the payload. A took 140.874 ms and
B took 95.281 ms on the same ID and seed. The records do not explain
that command's longer execution.

### Cold, burst and steady windows

Git 0 was due at zero and [received 1,025th](repair-w4/nplus1.csv) before
the first dispatch. It is separate from the 40-request burst at 100 ms
spacing and the next 120 at 250 ms spacing. The latter window can inherit
burst backlog. Each row below gives scheduled completion p95 in ms and
the count under one second for that window. The last column lists the
four actual Git 0 permit positions in seed order.

| Arm | Burst | Steady | Digest | Git 0 | Permits |
|---|---:|---:|---:|---:|---|
| A | 2362.561 · 40/160 | 1945.419 · 420/480 | 2165.006 · 115/160 | 679.228 · 4/4 | 11, 9, 9, 10 |
| B | 575.867 · 160/160 | 152.580 · 480/480 | 538.895 · 160/160 | 316.760 · 4/4 | 10, 10, 10, 10 |
| C | 119.360 · 160/160 | 97.260 · 480/480 | 86.042 · 160/160 | 281.298 · 4/4 | 11, 11, 9, 11 |
| D | 105.088 · 160/160 | 97.539 · 480/480 | 87.554 · 160/160 | 289.926 · 4/4 | 9, 11, 11, 11 |

[All cells and windows](repair-w4/latency.csv) include both clocks,
both endpoints, all three quantiles, lateness, counts and denominators.

## Where the wait changed

Each row decomposes **one scheduled p95 request** in ms. Different
requests determine the different arms' ranks. See [raw clocks](repair-w4/slow.csv)
and [overlapping permits](repair-w4/holders.csv).

| Arm · cell · Git | Due to receipt | Permit wait | Dispatch to entry | Command | Exit to verified | Total |
|---|---:|---:|---:|---:|---:|---:|
| A · 14 · 35 | 2.060 | 2148.776 | 85.960 | 28.267 | 3.840 | 2268.903 |
| B · 16 · 29 | 1.568 | 393.028 | 34.024 | 27.847 | 12.332 | 468.799 |
| C · 15 · 111 | 0.369 | 30.039 | 32.866 | 30.709 | 3.640 | 97.623 |
| D · 12 · 80 | 0.174 | 40.731 | 23.563 | 29.516 | 3.616 | 97.600 |

Both permits were occupied for 2,147.568 ms of A's wait, across 39
holders. On C, fix 94 and read 99 held permits 915 and 916 together
for 29.789 ms of Git 111's 30.039 ms wait. The primary difference is
the backlog before dispatch. Downstream preparation also became shorter.

[Permit accounting](repair-w4/service.csv) over 8,996 stages per arm
separates the two permits' cumulative occupancy from wall time. The
columns after wall time add to twice that time, apart from rounding.
A suspended read releases its permit before the mock wait finishes.

| Arm | Wall s | Dispatch to entry, permit s | Payload, permit s | Exit to release, permit s | Free, permit s |
|---|---:|---:|---:|---:|---:|
| A | 508.378 | 810.505 | 178.949 | 26.328 | 0.973 |
| B | 345.654 | 428.498 | 177.120 | 84.491 | 1.201 |
| C | 209.421 | 208.695 | 180.199 | 27.617 | 2.332 |
| D | 208.798 | 208.219 | 179.278 | 27.671 | 2.428 |

Dispatch to entry shrank by 601.810 cumulative permit seconds from A to C.
The observed provisioning-to-running interval totaled 632.465 s for A
(8,996 observations) and 23.306 s for C (8,991 observations). The missing
five snapshots are unmeasured. SSE times include observation delay and
cannot isolate checkout CPU, internal queueing or network overhead.
A had 8,996 mapped HEAD creation warnings. C and D had zero. The isolated
debug probes support a backend explanation for the simple fixture.
The timed runs do not establish a successful creation count by backend.

For B, all 8,996 add/remove pairs were verified. Add and remove held
the repository lock for 151.186 and 105.312 cumulative seconds. Permit
time waiting to enter those operations was 50.262 and 11.595 seconds.
C entered sooner after dispatch on all 640 matched Git IDs, yet spent
longer inside the payload on 555. Testing a narrower registration lock
would require a separate safety check and a new paired run.

## Bulk work and resources

[Per-cell results](repair-w4/summary.csv) include batch time through
the last verified command. Pooled throughput divides 4,096 repairs by
the sum of four cell times. The first wait and follow-up wait start at
actual receipt. Repair ages start at batch zero.

| Arm | Batch range s | Repairs/s | Max first wait s | Max fix wait s | Repair p50 / p95 / p99 / max s |
|---|---:|---:|---:|---:|---:|
| A | 126.562–127.610 | 8.057 | 127.127 | 3.310 | 70.480 / 122.074 / 126.443 / 127.610 |
| B | 86.148–86.822 | 11.850 | 86.218 | 2.423 | 47.619 / 82.961 / 85.895 / 86.822 |
| C | 51.969–52.903 | 19.559 | 52.270 | 1.164 | 28.309 / 50.311 / 52.014 / 52.903 |
| D | 52.008–52.293 | 19.617 | 51.710 | 1.286 | 28.166 / 50.155 / 51.814 / 52.293 |

[Every source](repair-w4/progress.csv) completed 256 repairs per cell.
By 34 s, each had finished 46–48 on A, 81–86 on B, 152–157 on C and
154–157 on D. No source starved in these finite batches. Long initial
waits remain. An exploratory 50 s threshold counted 2,730, 1,863, 149
and 135 of the 4,096 reads respectively. See the [read and fix
distributions](repair-w4/repairs.csv). This is no guarantee for
unbounded arrivals.

| Arm | Peak sampled RSS MiB | Peak load | Max live | Total post-verification cleanup s |
|---|---:|---:|---:|---:|
| A | 94.0 | 6.81 | 11 | 2.858 |
| B | 78.9 | 6.22 | 14 | 2.204 |
| C | 97.6 | 7.22 | 17 | 2.764 |
| D | 97.7 | 6.01 | 17 | 2.783 |

RSS samples roughly once a second cover the driver and daemon where
present. They exclude descendants and can miss transient peaks. C peaked
18.7 MiB higher than B. Free space remained above 13 GiB. Cleanup here
runs from last verification through artifact checks, shutdown and
temporary cell directory removal. The supervisor separately confirmed
private session cleanup, including listener checks for all SDK runs.

## What was compared

This is one serial run on one 12-CPU arm64 Mac. The installed Python SDK
and driver come from [the binding commit](https://github.com/yorkiemakoto/hocket/commit/15854e8d9f37d2a05d8ad7981d838b4740199c78).
The daemon comes from two different release builds. The
[qualification and build record](repair-series.md) links the pin,
[17 functional probes](repair-series/probe/series.json), stop controls
and eight-repair smoke. No cell was borrowed from those controls or any
previous benchmark.

| Arm | Path | Source repository |
|---|---|---|
| A | Installed SDK, original [#37](https://github.com/yorkiemakoto/hocket/commit/951dd219bc64ea2e52caff4ff9a931ccc09cce4b) auto | No committer |
| B | Python 3.12.16 asyncio and Git CLI | No committer |
| C | Installed SDK, new [#39](https://github.com/yorkiemakoto/hocket/commit/cebe20a1413f13326bcad874a827390e5d64d89f) auto | No committer |
| D | Same executable and SDK as C | Synthetic local committer |

All four producers share **one** installed SDK CallQueue. It grants two
starts, released on observed suspension or completion, with at most 32
live commands. All arms use two CPU slots, two I/O slots and 16 simulated
streams. Each stage gets a fresh detached checkout. Each repair runs a
failing check, replays a bounded reply, edits the fixture, passes three
checks and verifies the exported result. B uses the previously selected
native asyncio launcher and guards each entire worktree add and remove
per repository. Other operations overlap. The daemon can release its
registration lock earlier. SDK measurement includes HTTP submission,
SSE observation and closure. B has no service, HTTP/SSE or daemon
ownership checks. One SDK result and log are read back after timing.

Only the isolated candidate probe enabled debug creation events. The
ordinary runs kept info logging and permit-mapped warnings. A warning
shows a fallback attempt. **Zero warnings gives no count of successful
gix creates.** Source validation may also fall back silently. No payload
selector, probe priority, identity from the host or global Git setting
was used.

The [schedule](../scripts/bench/repair/client/SERIES.md) repeats four
fixed windows, each with a new execution of all four arms. It replays
3,072 historical intervals locally. The fourth window overlaps the first
three by 350, 357 and 317 observations. This does not add independent
model observations. No DeepSeek request was sent. The results describe
a synthetic repair, a shared client queue and these exact combined
builds. They do not estimate live model costs, independent clients,
arbitrary repositories, the default daemon alone or general runtime rank.

## Check the archive

From the repository root, use Python 3.12 and the standard library.
The first command verifies qualification, raw digests, planned coverage,
receipts, stage clocks, worktree lifecycle, cleanup and every derived
table and chart. The second checks the full archive byte by byte.

```sh
c=scripts/bench/repair/client
python3 -IB "$c/series_report.py"
(cd docs/repair-w4 && shasum -a 256 -c SHA256SUMS)
```

The raw [series manifest](repair-w4/series.json) gives cell order,
session checks and per-cell hashes. Each numbered gzip contains the
column names, per-stage arrays, actual source, receipt and permit, resource
samples, warning mappings or CLI operation journal, and cleanup audit.
The two exported fixture sets are shared only after a byte-for-byte
comparison. Keep [qualification](repair-series/) separate. For an
independent derivation, copy the numbered gzip files, `series.json` and
the eight files beginning `0.` or `1.` to a new directory and pass that
directory with `--write`. Existing derived files cannot be overwritten.

### Recorded execution command

The executable admission check needs a clean detached checkout of
`15854e8d9f37d2a05d8ad7981d838b4740199c78`, all named Git objects
including the authorization commit, the pinned local wheelhouse, both
release executables and private receipts. The receipt directory contained
`baseline.txt`, `candidate.txt`, the pin as `manifest.json`, and independent
supervisor and runtime review files as `driver-review.md` and
`runtime-review.md`. The launch consumed the single-use reservation.
This transcript documents the run. A new run requires new authorization.

```sh
c=scripts/bench/repair/client
binding=15854e8d9f37d2a05d8ad7981d838b4740199c78
approval=812b9b4dfdbf785a1fbc3521f9c0e8cbfebc2896
# ROOT is the private build directory. DRIVER is the pinned Python 3.12.16.
env -i HOME="$ROOT/home" TMPDIR="$ROOT/tmp" PATH=/usr/bin:/bin LANG=C \
  GIT_CONFIG_NOSYSTEM=1 GIT_CONFIG_GLOBAL=/dev/null \
  "$DRIVER" -IB "$c/series_run.py" full "$ROOT/full" \
  --checkout "$binding" --pair "$ROOT/pair" --wheels "$ROOT/wheels" \
  --baseline "$ROOT/baseline/target/release/hocketd" \
  --candidate "$ROOT/candidate/target/release/hocketd" \
  --approval "$approval" --evidence "$ROOT/results"
```
