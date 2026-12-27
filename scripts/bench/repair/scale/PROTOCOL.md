# Capacity replay v3

Freeze this protocol, workload.py, series.py, the SDK batches.py and the
[v2 fingerprint](../fair/PROTOCOL.md) before executing any scale trials.
Keep the [original FIFO](../PROTOCOL.md) and v2 archives unchanged. No
live provider access, external repositories, prior tickets or credentials.

## Shared inputs

Run serially on the previous Apple M6 host with the same release daemon.
Use Python 3.12.16 native subprocesses (the v2 warm winner), including for
fixed, and the same driver for Hocket. Python 3.9.6 runs the identical
[v2 payload](../fair/payload.py) on all paths. Keep v2 fixture creation,
timers, two assertion cases, disposable plain directories, output checks,
command timeouts, direct FIFO compute/stream handoff, 2 CPU + 2 I/O
scheduling slots, 16 simulated streams, two Tokio threads, loopback POST
and event observations. Fixed occupies both leases through its timer and
inline fix. Include all queueing and terminal cleanup. No CPU pinning.
A driver replay models developers, with no real developer data.

Use the 3,072 v1 release intervals (SHA-256
`f3110d6b09478bfb724840d7ceb555f03f544069e127832396138bd0611df6d3`),
rounded to ms as in v1. For round s = 0 (controls), 1 or 2, and block
b = 0,1,... sort their zero-based file indices by SHA-256 of ASCII
`warm-{81000+100*s+b}/{index}`. Concatenate full permutations until N
delays are available and take the first N. Each block samples without
replacement. Blocks, sizes and rounds reuse observations. The same
prefix, fixture case and requested wait apply to each ID on every arm.
This supplies no new evidence about models or provider latency.

- W stable producers, each owning N/W repairs and an independent stream
  of one-off commands. Producer j has key dev((j+s) mod W). One client
  merges their arrivals in time order. At t=0 it accepts all W bulk
  submissions in j order (contiguous IDs), then Git 0 (actual receipt
  N+1), all before dispatch. All work including copying into queues is
  on the clock. Record original receipt order and the actual dispatch
  number for each permit. An inline fixed fix uses the read permit.
- Git i belongs to producer i mod W. Git 1–40 every 100 ms, then every
  250 ms from 4.25 s to T inclusive. After each fourth timed Git add
  an ordinary digest command 50 ms later. Digest j (zero based) belongs
  to j mod W. T = 8/64/128/320 s at 128/2,048/4,096/10,000 repairs.
  All arms have the same open-loop arrivals independent of completion.
  Sources carry both batch and ad hoc work. No scheduler can inspect a
  command, ID, duration, future arrivals or probe status. Continuations
  inherit the source. No admission before receipt.
- **source** is the unchanged v2 FairQueue with window two, charging
  elapsed permit time by producer and alternating new and continuing work.
  Its fresh FIFO can put a developer's own short commands behind that
  developer's bulk call. The v2 merged-source control already observed this.
- **batch** is the registered remedy on all three paths. Use the same
  outer source accounting, window and continuation alternation. Within
  each lane keep one pending turn per actual submission call. Select one
  item from the front call, rotate its tail to the back, and remove empty
  calls. A one-item call joins the same ring. Overlapping calls preserve
  their own internal order. Count every tail item in the outer backlog.
- **direct** at 128 only removes the application queue policy and window.
  Use ordinary serialized daemon POSTs or a local ready FIFO. The daemon
  can have more than two posted tasks and Python still has two workers.
  Both keep the same backend quotas. This tests bypassing the submitter,
  not independent network clients fighting over one server.

## Serial matrix and limits

1. Controls at N=128, round 0, in order source1, source4, direct4,
   batch1, batch4, batch16, where the suffix is W. Rotate starting arm
   through asyncio, Hocket, fixed for each case. Compare the queue order,
   non-Git probes and tails under source merging and increased fan-in.
2. Matched single-source check at N=2,048, round 1. Run source1 on
   asyncio then Hocket and batch1 on Hocket then asyncio.
3. Primary series, W=4, batch. Ascend through 2,048, 4,096 and 10,000.
   Run asyncio then Hocket in round 1 at 2,048 and 10,000 and reverse at
   4,096. Run fixed once on round 1, then the releasing paths in reverse
   order with round 2 waits. No combining two-round results with fixed,
   controls or single-source observations.
4. Fixed has a 650 s full budget at 2,048. The v2 fixed throughput was
   4.193/s. For larger sizes reserve a single observation through the
   entire arrival train plus 15 s (143 / 335 s). Stop assigning new work
   at that point, finish both in-flight workflows and retain the pending
   tail. These are censored observations only, never a gate pass or a
   full batch rate. No extrapolated results.
5. Use a fresh process and root per arm. Require >=1,200 descriptors,
   >=10 GiB free before each start and 1-minute load <=8 on 12 logical
   CPUs (allow 300 s to settle). Stop at RSS >=512 MiB for driver plus
   daemon, free space <=8 GiB or 30 consecutive 1 s load samples >18.
   Sample occupancy about every 200 ms, load, free disk and RSS about
   every second. Command timeout 10 s. Hard arm watchdogs are 120,
   650, 500 and 900 s in ascending size order. Never queue more than
   the finite plan. Abort on error and retain partial rows. No retries.
6. Before each larger primary size require four completed releasing
   trials at the preceding size, each >=14 correct repairs/s and
   peak sampled RSS scaled by the N ratio <450 MiB. Stop on a failed
   gate. These estimates are solely admission guards. A host stop
   before a new arm permits later continuation of the untouched suffix
   after the same safety checks. Never replace an observed outcome.

Default smoke uses N=16, W=4, round 0, source/direct/batch on asyncio,
Hocket, fixed, in that order. Git 0 then 12 probes 40 ms apart plus
a digest 20 ms after each fourth timed Git. Watchdog 60 s. No tuning.

## Decision rules

- Busy Git excludes Git 0. Include every scheduled Git due before the
  final successful repair. If repairs are incomplete count the entire
  remaining schedule as busy. Primary pass per releasing path and size
  requires both complete rounds, >=100 busy probes per round, all
  correct outputs, zero failures, timeouts or residuals and planned
  arrival to success p95 **strictly below one second** each round and
  pooled. Use nearest rank ceil(p*n/100) over raw integer µs. Record
  actual submission separately. Count missing, late, failed, unsent or
  unfinished checks against the planned denominator, missing completion
  at infinity. Report all scheduled checks with and without Git 0, the
  40-probe burst, paced tail, digest controls, lag >10 ms and p50/95/99.
- Report completed repairs per wall second to last terminal observation
  and elapsed time including all checks. Pool by summing complete batch
  durations. Censored rates apply only to the observed window and drain.
  Report first wait and total repair age from time zero, worst fix wait,
  and pending counts by producer. Record maximum gap from injection
  through the last repair, and progress by T. An unfinished workflow
  at the watchdog is a failure. Pending work at a planned fixed cutoff
  remains censored. Neither is evidence of infinite starvation.
- Define the source share check using Jain's index (sum x)^2 /
  (W * sum x²) on per-source completed repair counts by T. Report
  zero-progress sources and worst per-source timed Git p95 separately.
  Equal counts need not mean equal occupied permit time. Label the
  first tested fan-in or scale with p95 >=1 s, if observed. A trend or
  a single exploratory observation cannot establish a capacity limit.
