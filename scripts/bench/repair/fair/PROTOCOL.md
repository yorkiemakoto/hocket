# Bounded client admission, v2

Freeze this document, admission.py, series.py, trial.py, payload.py and the
[v1 sources](../PROTOCOL.md) before measurement. No daemon changes. Same
host and release binary as v1. No provider traffic or external repository.
The pass rule changes to planned time. Always also show actual-submit time.

## Diagnosis and intervention

The v1 archives lack slot and exit stamps. In each of nine runs 1,024 reads
entered before Git 0. Pooled timed Git p95 from ack to entry was 251.042,
34.524 and 33.196 seconds (fixed, asyncio, daemon), versus 33, 50 and 52 ms
from entry to terminal. Python's ack equals submit. On Python 3.9.6 the
asyncio p95 from timer expiry to read terminal was 72.477 s. On the daemon
the p95 from fix becoming due to entering the command was 33.267 s.
By the last probe's entry, 459/0/548 fixes had started on asyncio versus
1,024/1,024/1,024 on the daemon. Test both admission and reentry.

- One shared SDK FairQueue. One producer submits a batch of workflows.
  An independent periodic producer starts immediately after item N, before
  any work is dispatched. Both enqueue at their original v1 arrival times.
  An opaque source key is stable per producer. A follow-up inherits its
  source. Neither name nor task contents influence selection.
- Window = two outstanding starts. A permit lasts from dispatch to the
  first observed compute suspension or terminal event. The fixed worker
  retains it through its wait and inline fix. Suspended tasks still count
  towards completion and resources. No speculative posting of the backlog.
- Pick the ready source with minimum cumulative observed permit nanoseconds,
  then fewest outstanding permits, then rotation order. Start a newly active
  source at the current minimum. Retire empty inactive sources. Within one
  source alternate fresh and continuation FIFO lanes when both are ready,
  starting with fresh. No estimate of future cost. A continuous finite set
  of sources with bounded holding times and returning permits gets progress
  as service is charged. No hard deadline or guarantee under identity churn.
- Both Python arms use a FIFO direct handoff for compute and stream permits
  including cleanup after suspension. Keep the earlier threaded Popen path
  and native subprocess path intact. Hocket uses the stock mock provider and
  plain worktree API with serialized POSTs and SSE for all tasks from ack.
  Use identical fixture, payload interpreter and successful-exit marker
  across arms. Wait for the same Git executable as v1 via spawnve so a
  marker can follow it. This adds a parent process relative to v1.
  Include all backend-specific overhead. No external calls.

## Locked sequence

Use v1's exact seed permutation, schedules, two CPU and two I/O slots,
16 simulated streams, validation, isolation, resource guards, 10 s command
timeout and 600 s arm deadline. One fresh process per trial, serial.
Base driver and all payloads use the original Python 3.9.6 on this host.
Include a local 3.12.16 driver via --modern. Other hosts can omit --modern.
The SDK module itself is loaded directly to keep these trials stdlib-only.

1. Independently warm all fair asyncio candidates on seeds 101 and 102,
   N=48, Git 0 then 20 timed probes every 40 ms. In order use base thread
   (previous winner), base native, modern thread, modern native, then reverse.
   Minimize sum of nearest-rank planned-to-terminal timed Git p95s, then
   sum of batch durations, then first order. Use that driver for all arms
   and that launcher for both Python arms. Warm fixed and Hocket on 103.
2. Separate controls at N=48 on each arm. Seed 104 swaps producer keys
   from a/b to b/a. Seed 105 merges them into a/a. In both, replace odd
   timed probes with a non-Git file digest check through the same path.
   Keep Git 0. Report initial reads ahead and both payload distributions.
   Never use controls for tuning or acceptance.
3. Run all three v1 rounds at N=1,024, rotating fixed/async/Hocket as in v1.
   Before each round 2 arm insert one exact v1 run on its seed with the
   original driver and winner (thread or stock daemon). Archive these
   separately as drift checks. No results removed based on host load.
   Smoke uses N=16 and the warm schedule throughout, only round 1, no anchors.

## Accounting

All times use the driver's monotonic microsecond axis. Log due, submit
(receipt before any queue wait), dispatch (selection), send, ack (daemon
admission confirmation or local compute enqueue), slot (first observed
compute lease), start (command entry), exit (payload end), suspend,
stream on/off, cleanup (read reacquisition or local removal start), done
(terminal observation including cleanup) and permit release. In fixed,
the inline fix shares the read permit. The daemon may grant before ack.
SSE observation can be delayed or coalesced. Keep missing lease observations
null. Never substitute them for command markers. For non-waiting daemon
commands exit-to-done includes process exit, removal and notification.
Record system load and free disk, plus v1 samples including RSS and
outer backlog. Abort on pressure or errors, preserve partial data.

Git 0 is separate. Of Git 1–160 report all, busy (planned before the last
fix in that arm), common busy prefix, idle, burst 1–40 and paced 41–160.
A pass requires all planned work correct, no residuals, >=100 busy per
arm-round and busy planned-to-success p95 strictly below 1,000,000 us
each round and pooled for the arm. Missing, failed or timed-out probes
cost infinity and remain in the planned denominator, even if not injected.
Reject any incomplete series. Report nearest-rank p50/95/99, actual
submit-to-done, strict subsecond counts, submission lag and counts >10 ms,
failures, timeouts, maximum first and fix wait, worst repair completion,
progress during injection, batch wall time and correct repairs/s. Pool
raw samples and sum batch durations. No reranking from measured rounds.
Retain misses and freeze any further correction separately before reruns.
