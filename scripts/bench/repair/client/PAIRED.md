# Installed SDK and separately reviewed runtime

This is a prospective, offline comparison after the worktree fix is
reviewed. No 1,024 results have been collected under this protocol.
The [published comparison](https://github.com/yorkiemakoto/hocket/blob/a01981a68ea14ec3799307f0fcd70e77024fd3cd/docs/repair-client.md) remains
on its original driver and daemon. Its auto failure, missed latency
target and faster native asyncio p95 remain in the record.

## Before running

From a clean PR #36 checkout, use a local wheelhouse as in the
[SDK quickstart](../../../../sdk/python/README.md#repair-a-local-fixture-offline).
Supply the absolute path of the independently reviewed release binary,
its full source commit and its **expected** SHA-256 from the build handoff.
The launcher does no Cargo build, networking or model work. It installs
the local SDK into a disposable venv. Only the actual smoke and formal
commands start the private loopback server.

```sh
export WHEELHOUSE=/path/to/local/wheels PYTHON_DRIVER=/path/to/python3.12
dir=scripts/bench/repair/client
# Set HOCKETD, RUNTIME_COMMIT and RUNTIME_SHA256 from the reviewed build.
set -- --binary "$HOCKETD" --runtime-commit "$RUNTIME_COMMIT" --runtime-sha256 "$RUNTIME_SHA256"
"$dir/bench.sh" /tmp/pair-plan --paired full "$@" --dry-run
"$dir/bench.sh" /tmp/pair-smoke --paired smoke "$@"
python3 -B "$dir/verify.py" /tmp/pair-smoke
# Only after review and authorization, with the same build and a new output.
"$dir/bench.sh" /tmp/pair-full --paired full "$@"
python3 -B "$dir/verify.py" /tmp/pair-full --write
python3 -B "$dir/verify.py" /tmp/pair-full --check
python3 -B "$dir/verify.py" /tmp/pair-full
```

Dry-run emits only `plan.json`. Smoke uses eight repairs and seed 0 in
each of six cells, AGD at four sources then agd at one. Only dry-run and
smoke accept `--runtime-commit unverified` for local wiring checks.
Record driver revision and fingerprint, SDK Python file hashes and package
versions, payload and driver Python versions, system, Git version,
declared runtime revision, daemon version and checked binary hash.
A hash checks the bytes against the supplied digest. The source-to-build
association comes from the reviewer. Report the combination explicitly,
without attributing results to main, #36 or #37 alone.

## Comparators and schedule

- G/g uses installed SDK create, HTTP/SSE through terminal and stream
  exit, one post-run result and log readback, and the daemon's default
  auto Git backend. D/d uses Python 3.12 native asyncio subprocesses
  and a detached Git CLI worktree added from HEAD and forcibly removed
  per command. Keep each read checkout through its simulated wait.
  Charge add, command and removal to the two shared compute slots,
  releasing both during the wait and reacquiring for cleanup. Check for
  leftover registrations and directories. No reuse of checkouts.
- A/a keeps the previous strong asyncio control with private empty
  directories. These arms are separate. No selecting the slowest
  comparator. D and A have no HTTP/SSE, server record or extra readback.
  Git CLI subprocess costs and ownership checks differ from the daemon's
  in-process gix and fallback. Every arm runs the same frozen
  [payload](../fair/payload.py) in its own directory. It copies the test
  inputs from the fixed local fixture even after checkout. The Git command
  compares one copied module against fixture HEAD. Every repair checks
  the failing boundary, validates the bounded replay, edits the copy,
  passes three cases and verifies the diff and report before success.
- Uppercase uses BatchQueue. Lowercase uses CallQueue. Retain **both**
  for every backend, with no fitting or selection from measured cells.
  The [previous decision](DECISION.md) identified outer wait as a
  bottleneck. CallQueue reduced p95 on both native and SDK plain paths,
  at the cost of longer waits for some fixes. Keep the fastest previously
  tested native launcher, FIFO slot handoff, two start permits, 32 active
  commands, two CPU and two I/O scheduling slots, 16 mock streams and
  ten-second command limits. Each CLI worktree operation has a separate
  ten-second limit. No queue sees commands, phase labels or future waits.
- Run serially on the same 12-CPU Mac. Three matched blocks of 1,024
  repairs. Read each row left to right. Each letter occupies each serial
  position once across the six sequences.

| Seed | First sequence | Second sequence |
|---|---|---|
| 1 | W4 AGDagd | W1 dgaDGA |
| 2 | W1 GaAdDg | W4 gDdAaG |
| 3 | W4 DdgGAa | W1 aAGgdD |

- Reuse the [locked intervals](../../../../docs/deepseek-intervals.jsonl)
  and [trace algorithm](../protocol.py). Take all 3,072 release intervals
  at 1,024, flush to EOF rounded to ms, sort by SHA-256 of
  `repair-v1/{zero-based index}`, then take disjoint 1,024 slices
  for seeds 1, 2 and 3. Smoke takes the first eight by `warm-81000/{index}`.
  Reuse each slice across the same seed. Observations are paired.
- Start the clock before receiving the four ordered bulk calls of 256
  (two for smoke). Owner of call j and short command i is respectively
  (j + seed) mod W and (i + seed) mod W. Fixes inherit their read owner.
  Only mapping changes between W4 mixed producers and W1 merged source.
  All callers share one queue and event loop. Git 0 arrives after all
  reads at scheduled zero, receipt 1,025 before first dispatch. Measure
  its actual receipt, permit ordinal, dispatch, entry and success. Timed
  Git 1–40 arrive every 100 ms, then 120 every 250 ms through 34 s.
  A digest follows every fourth timed Git by 50 ms. Smoke uses 12 at
  40 ms intervals and three digests offset by 20 ms. No special channel.

## Gates and accounting

Reuse the [host limits](PROTOCOL.md). Require 1,200 descriptors, at
least 10 GiB free and one-minute load at most 8 before each cell. Allow
up to 300 s for load to settle. A pre-start pause alone can resume with
`--continue-after-host-stop` and identical inputs. Sample about once
per second. Abort at free space <=8 GiB, driver plus daemon RSS >=512 MiB,
30 consecutive load samples over 18, or a 300 s arm watchdog (60 s smoke).
RSS excludes subprocesses and may miss peaks. Include host load, free
space, peak waiting, live slots and per-source progress by 34 s.
Stop the **whole paired series** on the first rejected cell. No retry,
substitution, skipping a failed backend or treating unstarted cells as
observations. Keep partial evidence, all planned denominators and the
untouched suffix. A stopped comparison cannot earn a verdict.

Busy Git excludes Git 0 and uses arrivals planned strictly before the
last verified repair, or all planned timed Git for incomplete repairs.
Count missing, failed, dropped, timed-out and unverified completions at
infinity. Actual receipt is at the outer queue before permit wait. Keep
observed entries even when validation fails, with missing entry at
infinity. Report nearest-rank p50/95/99 in integer microseconds from
both plan and receipt to payload entry and verified success, strict <1 s
fractions, lateness >10 ms, burst and steady tails, digest and first
check separately. Pool raw observations only within path, policy and W.
Require each round and its three-round pool below 1 s planned busy Git
p95, >=100 busy checks per round, all outputs valid and no residuals,
drops, timeouts or failures. Report verified repairs per second through
the last validated command, longest first wait, repair tails, worst fix
wait and teardown separately. No throughput for incomplete cells.
No claims about independent clients or live model behavior.

Full budget is 36 cells, 36,864 repairs, 5,760 timed Git checks plus 36
first checks and 1,440 digests, at most 80,964 command stages. Allow
roughly an hour or more on a quiet host based on earlier controls.
The aggregate arm watchdog allowance is three hours plus preflight
pauses and teardown. Actual runtime of the new pairing is unknown.
