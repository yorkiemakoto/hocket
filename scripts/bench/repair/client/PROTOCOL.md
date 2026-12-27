# Installed client study

Freeze this plan and the measurement harness before the first observation.
Preserve all earlier series. Only the public installed SDK may talk to the
daemon. Use the [prior 128 records](https://github.com/yorkiemakoto/hocket/tree/a01981a68ea14ec3799307f0fcd70e77024fd3cd/docs/repair-scale/) for
historical context only. No alternate transport, provider or live request.

## Paths and inputs

Use a fresh isolated virtual environment with the actual non-editable
SDK wheel and its HTTPX dependencies, no source path override. On the
same Apple M6 use release hocketd, the selected 3.12.16 driver and
/usr/bin/python3 3.9.6 payload. Keep the v2 native subprocess and fair
FIFO handoff for asyncio. Reuse the exact v2 payload, clocks, fixture,
canned responses, tests and validated exports. Retain two CPU and two
I/O scheduling slots, two Tokio threads, 16 simulated streams, 10 s
command timeouts, a shared two-start admission window and at most 32
outstanding commands including waits. The external coordinator owns
the queue, replay decision, dependent fix submission and export check.

- A is native asyncio with separate plain task directories, private HOME,
  logs and cleanup. G uses the SDK against the default auto Git backend.
  P uses the SDK with explicit plain directories, matching A most closely.
  G and P keep the normal in-memory daemon, serial create_task and one
  stream_task_events watcher per accepted task. No database. They include
  HTTP, SSE, output handling and daemon state that A does not implement.
  No replacing any of these operations between before and after.
- Use [v3's producer model](../scale/PROTOCOL.md) with W=4 unless
  specified. At t=0 submit W contiguous bulk calls, one from each
  caller, then Git 0 before the first dispatch. A caller owns one
  quarter of the repairs and its own Git and digest stream. Owner of
  bulk j, Git j and digest j is dev((j+s) mod W). Every fix inherits
  its caller. Use the original release intervals and rounding. At
  N=1,024 take v1's disjoint 1,024-element slices, seeds 1, 2, 3.
  SHA-256 sort zero-based indices by ASCII repair-v1/{index}.
  Pilot and crossover use the v3 seed 0 prefix (warm-81000/{index}).
  The replay file digest and validation rules remain as in v1.
- Git 1–40 every 100 ms, then every 250 ms up to 34 s (160 timed)
  at N=1,024 or 8 s (56 timed) at N=128. Schedule a digest 50 ms
  after each fourth timed Git. Time runs from before admission or
  queue materialization on all paths. The injector stays open loop.
  Smoke only runs G at N=8 with Git 0 then 12 checks at 40 ms intervals
  and a digest 20 ms after each fourth check. Smoke is a functional test.

## Order and decision

1. Diagnostic pilot at N=128, W=4, seed 0 with the existing installed
   BatchQueue. Run A, P, G serially. Compare all scheduled p95s, queue
   time, POST, SSE, slot observation, entry, execution, cleanup, sampled
   memory and first waits. The archived same-input plain Hocket result
   used a custom transport at a different time. Never pool or attribute
   the whole difference to HTTP. Do not rerun that transport.
2. Freeze one targeted change and its rationale separately before the
   next measurements. If receipt-to-permit p95 exceeds half planned Git
   p95 on G and A, prioritize a reusable admission change on all paths.
   Otherwise target the largest measured component, preserving public
   calls and the native asyncio implementation. No tuning on formal
   seeds. No decisions based on commands, labels, IDs, predicted durations
   or future work. Preserve defaults and report regressions.
3. At N=1,024 run these three matched blocks. Capitals mean unchanged
   BatchQueue. Lowercase uses the common optimization. Each path appears
   before and after, with mirrored positions and different opening paths.
   Use one new process, daemon where applicable and root per cell.

   | Seed | Serial order |
   |---|---|
   | 1 | A P G g p a |
   | 2 | p g a A G P |
   | 3 | G a P p A g |

4. At N=128, W=16, seed 0 run G A a g as an exploratory stress check.
   It has a single matched observation per case. No replication at 10,000.

## Reporting and safeguards

- Primary is busy timed Git planned arrival through validated success.
  Busy means due before the last successful fix, or all scheduled work
  for an incomplete batch. Use nearest rank over integer microseconds.
  Pass requires three complete rounds, each with at least 100 busy
  arrivals and p95 strictly below one second individually and pooled,
  all outputs correct and zero timeouts, drops, failures and residuals.
  Include actual receipt-to-success separately. Count all missing,
  failed, dropped and unfinished checks at infinity. Report p50/95/99,
  under-one-second counts, full schedule with and without Git 0, its
  dispatch rank, burst and paced p95, lag over 10 ms and digest results.
- Include closure of the SDK stream and validation on the completion
  clock. Store server timestamp lag separately as an approximate wall
  clock diagnostic with millisecond server precision. SSE may coalesce
  transitions. Record missing observations without fabricating a slot.
  Read back one final fix and its stdout via the SDK outside the main
  clock. Check empty leases in every terminal snapshot, exports, source
  integrity, worktree removal and temporary-root removal. Report post-run
  audit and teardown separately, including daemon stop.
- Report completed repairs per second to the last validated command,
  maximum first wait, repair p95/p99, worst repair and progress by
  the last Git due time. Pool rates by summing counts and times. Capture
  outstanding work and RSS every ~1 s, including driver and daemon,
  excluding command descendants. Include host load and disk. No
  claims about equality of physical isolation or service persistence.
- Require 1,200 descriptors, 10 GiB free and one-minute load <=8 before
  each arm. Allow 300 s to settle. A pre-arm stop may resume only the
  untouched suffix on the same configuration. Abort on RSS >=512 MiB,
  free disk <=8 GiB, 30 consecutive samples over load 18 or a watchdog
  of 60 / 120 / 300 s at N=8 / 128 / 1,024. Keep rejected records and
  do not retry observed arms. No infinite work admission or live traffic.
