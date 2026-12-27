# Busy Git latency during 1,024 offline repairs

With the same installed Python SDK, switching the daemon from
[#37](https://github.com/yorkiemakoto/hocket/commit/951dd219bc64ea2e52caff4ff9a931ccc09cce4b)
to [candidate #39](https://github.com/yorkiemakoto/hocket/commit/cebe20a1413f13326bcad874a827390e5d64d89f)
reduced anonymous busy Git p95 from **2,268.903 to 97.623 ms**. Native
asyncio with guarded Git CLI worktrees measured **468.799 ms**.

**These are historical builds.** [Main at `d9b36ed`](https://github.com/yorkiemakoto/hocket/commit/d9b36ed3cba13399e192acb524c06190207cb011)
includes #37 and #38 but lacks the #39 changes. The timings above
apply only to the pinned builds. The [64-session replay](repair-sessions.md)
uses a different baseline, a client-side model wait and a fixed arrival
window. Its results are reported separately.

The [eight-repair SDK example](../sdk/python/README.md#repair-a-local-fixture-offline)
is a functional check and needs no archived data.

![Scheduled Git p95 exceeded one second on the original auto build in all four rounds. Both new auto configurations and asyncio passed in all four.](repair-w4/scheduled.svg)

## Results and costs

Four rounds per arm ran serially on one Mac. Each cell had 1,024 repairs,
one extra Git request submitted at position 1,025 and 160 timed Git checks.
All timed checks arrived before the last repair completed. All **16,384
repairs and 35,984 stages** verified, with no timeouts or unconfirmed cleanup.
The [registered target](../scripts/bench/repair/client/SERIES.md) was a
scheduled-to-verified p95 strictly below one second in each cell and pooled.

| Path | Scheduled p95 ms | Submitted p95 ms | Scheduled <1 s | Repairs/s | Max first wait s | Peak sampled MiB |
|---|---:|---:|---:|---:|---:|---:|
| #37 SDK auto | 2268.903 | 2266.843 | 460/640 | 8.057 | 127.127 | 94.0 |
| asyncio Git CLI | 468.799 | 467.665 | 640/640 | 11.850 | 86.218 | 78.9 |
| #39 SDK auto | 97.623 | 97.254 | 640/640 | 19.559 | 52.270 | 97.6 |
| #39 SDK auto with local committer | 97.600 | 97.346 | 640/640 | 19.617 | 51.710 | 97.7 |

Only the last row has a Git committer. Scheduled time includes late receipt.
Submission starts at the shared client queue, before a permit or HTTP.
Four mixed producers shared one optional `CallQueue` with two permits,
two CPU and two I/O slots and 16 simulated streams. Each stage used a fresh
detached checkout. A synthetic repair required a failing check, bounded
reply, edit, three passing checks and verified export. The four windows
reused 3,072 recorded intervals with overlap. No live model was called.

The CLI holds a per-repository lock through each add and remove. The daemon
can release its registration lock earlier. Only the SDK path includes HTTP,
SSE and daemon ownership checks. Ordinary logs cannot establish the number
of successful primary creates from zero fallback warnings. On anonymous
#39, 149 of 4,096 first waits exceeded 50 seconds. Each source finished
its batch, which gives no starvation guarantee under sustained arrivals.
RSS sampled the driver and daemon about once per second, excluding children
and potentially missing peaks. These results apply to this shared queue
and host.

## Historical evidence

The [full report](https://github.com/yorkiemakoto/hocket/blob/a01981a68ea14ec3799307f0fcd70e77024fd3cd/docs/repair-w4.md), [per-cell records, tables and checksums](https://github.com/yorkiemakoto/hocket/tree/a01981a68ea14ec3799307f0fcd70e77024fd3cd/docs/repair-w4),
[driver and build qualification](https://github.com/yorkiemakoto/hocket/blob/a01981a68ea14ec3799307f0fcd70e77024fd3cd/docs/repair-series.md) and
[all earlier archives](https://github.com/yorkiemakoto/hocket/tree/a01981a68ea14ec3799307f0fcd70e77024fd3cd/docs/) are pinned to `a01981a`. The comparisons below
used different drivers, backends or windows. Their samples stay separate.

* [Original FIFO](https://github.com/yorkiemakoto/hocket/blob/a01981a68ea14ec3799307f0fcd70e77024fd3cd/docs/repair-replay.md) missed the target on all three paths.
  [Fair admission](https://github.com/yorkiemakoto/hocket/blob/a01981a68ea14ec3799307f0fcd70e77024fd3cd/docs/repair-fair.md) gave submission 1,025 the second permit
  with two sources. All 60 timed checks in the smaller same-source control exceeded a second.
* [At 10,000 repairs](https://github.com/yorkiemakoto/hocket/blob/a01981a68ea14ec3799307f0fcd70e77024fd3cd/docs/repair-scale.md), asyncio measured 447 ms and
  Hocket 496 ms. First waits reached 462 and 506 seconds respectively.
  The fixed pool still had 8,849 queued at cutoff.
* [SDK failures and two unconfirmed sends](https://github.com/yorkiemakoto/hocket/blob/a01981a68ea14ec3799307f0fcd70e77024fd3cd/docs/repair-client.md) preceded
  a [36-cell comparison](https://github.com/yorkiemakoto/hocket/blob/a01981a68ea14ec3799307f0fcd70e77024fd3cd/docs/repair-paired.md) stopped in cell 10.
  [Small diagnostics](https://github.com/yorkiemakoto/hocket/blob/a01981a68ea14ec3799307f0fcd70e77024fd3cd/docs/repair-diagnosis.md) reproduced a CLI conflict.
  The original error's cause remains unknown.
* [Identity controls](https://github.com/yorkiemakoto/hocket/blob/a01981a68ea14ec3799307f0fcd70e77024fd3cd/docs/repair-identity.md) measured 2,163 ms without
  a committer and 96 ms with one on #37. See also the earlier
  [candidate](https://github.com/yorkiemakoto/hocket/blob/a01981a68ea14ec3799307f0fcd70e77024fd3cd/docs/repair-candidate.md) and [recheck](https://github.com/yorkiemakoto/hocket/blob/a01981a68ea14ec3799307f0fcd70e77024fd3cd/docs/repair-recheck.md) controls.

## Verify offline

Normal development, CI and [verifier tests](../scripts/bench/repair/README.md)
use local fixtures. For historical results, use a clone containing the named
Git object. From the repository root, export the matching scripts, SDK
and data together to a fresh directory. Python 3.9+ and `shasum` suffice.
This reads saved records without starting a daemon or replaying a workload.

```sh
(
  set -eu
  rev=a01981a68ea14ec3799307f0fcd70e77024fd3cd
  out=$(mktemp -d)
  git archive -o "$out/source.tar" "$rev" docs scripts sdk
  tar -xf "$out/source.tar" -C "$out"
  cd "$out"
  python3 -IB scripts/bench/repair/client/series_report.py
  (cd docs/repair-w4 && shasum -a 256 -c SHA256SUMS)
  printf 'Export retained at %s\n' "$out"
)
```

Expect 35,984 planned stages and a match for every checksum. A shallow
checkout may lack the commit. The linked snapshot preserves the original
data and matching verifier together.
