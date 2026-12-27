# Where the two permits went

Two separate issues surfaced in local diagnostics. Native Git CLI **failed
during simultaneous adds**. On SDK auto, the anonymous fixture caused a
**CLI fallback on every creation** in two 128-repair samples. Giving the
temporary fixture a synthetic committer eliminated those warnings. With the
original queue, busy Git p95 fell from **1,485 to 119 ms** on that SDK path.

These are one-off diagnostics. The [1,024 series](repair-paired.md) remains
stopped in cell 10, with no new cells and no three-round result. Its records
cannot establish its fallback rate or the specific Git failure. No SDK,
daemon or production defaults changed. All repairs are synthetic. All model
delays are local replays with **zero live DeepSeek calls**.

[Raw samples](repair-diagnosis/matrix/) · [Fault controls](repair-diagnosis/controls/) ·
[Exploration including failures](repair-diagnosis/exploration/) ·
[Checksums](repair-diagnosis/SHA256SUMS) · [Offline calculations](../scripts/bench/repair/client/diagnosis_report.py)

## The exact request at p95

In [cell 5](repair-paired/cell-05.json.gz), Git 34 ranked 152nd of 160 by
planned time to success. It was receipt 1,089 and permit 97. Times below
are consecutive intervals on **that request**. The observed compute lease
was the first SSE snapshot. The terminal observation follows remote cleanup.

| Interval | ms |
|---|---:|
| Plan to outer receipt | 0.378 |
| Receipt to dispatch | 1,373.387 |
| Dispatch to create call | 0.018 |
| POST to acknowledgment | 2.137 |
| Acknowledgment to first observed lease | 0.536 |
| Observed lease to payload entry | 80.048 |
| Payload markers | 27.745 |
| Exit marker to observed terminal | 3.716 |
| Terminal to confirmed stream exit | 0.207 |
| Stream exit to verification | 0.005 |
| **Plan to verification** | **1,488.177** |

Actual receipt to verification took 1,487.799 ms. The return marker followed
verification by 0.003 ms. POST, subscription and provisioning can overlap.
The old snapshots cannot separate daemon queueing, checkout, ownership
checks, process startup, interpreter startup or removal from their enclosing
intervals. On [CLI](repair-paired/cell-06.json.gz) Git 34 took 310.741 ms,
including 234.182 ms before dispatch. Its own p95 was a different request.

The [permit timeline](repair-diagnosis/git-34.csv) lists every holder
overlapping 3.400378–4.773765 s. Digest 5 and fix 771 were active at receipt.
Permits 71–96 went to ten Git calls, two digests, seven reads and seven
fixes. Fix 261 returned permit 95 at 4.773743 s. Git 34 dispatched 22 µs
later while Git 33 still held permit 96. **Both permits were occupied for
1,372.398 ms** and one was occupied for 0.989 ms. The observed waits include
rotation, sender availability and event-loop scheduling. At 4 s the SDK,
Git CLI and empty control had 14, 2 and 0 received but undispatched short
calls respectively. Some later low-rate requests inherited burst backlog.

## Accounting for 30.937272 seconds of batch time

Sum each of 2,249 intervals from dispatch to release, clipped at the last
verification. A suspended read returns its permit before the replay delay.
The first four columns below use **permit-seconds**. With two permits their
sum equals twice elapsed time. Uncovered time includes timestamp gaps.

| W4 CallQueue | Dispatch to entry | Payload | Exit to return | Uncovered | Wall seconds |
|---|---:|---:|---:|---:|---:|
| SDK auto | 167.309806 | 45.012327 | 7.060791 | 0.221618 | 109.802271 |
| Git CLI | 94.207539 | 44.815833 | 18.557563 | 0.149063 | 78.864999 |
| Empty | 41.948680 | 44.485239 | 4.138040 | 0.525153 | 45.548556 |
| SDK minus CLI | +73.102267 | +0.196494 | −11.496772 | +0.072555 | +30.937272 |

Of SDK pre-entry time, preparation took 0.058137 permit-seconds, POST
3.826419, acknowledgment through observed lease 1.886974 and lease
observation through entry **161.538276**. CLI spent 12.557401 waiting
for a local compute pair and 81.650138 from acquisition to entry. Local
acquisition and an SSE observation are different boundaries. Dividing
the 73.102267 excess before entry by two gives 36.551134 wall seconds
before offsets. The payload difference alone accounts for 0.098247 s.

### What the new observations add

The installed SDK exposed first observed provisioning and running snapshots
on all 327 commands in each auto sample. With the original queue, the
anonymous fixture used **24.014269 permit-seconds** before entry, including
0.008024 preparing the call, 0.567805 in POST, 0.239232 until provisioning
was observed, **17.690662** between provisioning and running, then
5.508546 until payload entry. With a synthetic committer these were
0.007478, 0.552428, 0.228268, **0.684494** and 5.752290, totaling
7.224958. The anonymous CLI control spent 15.214833 before entry,
including 1.887369 awaiting compute, 1.674245 awaiting the registration
gate and 5.694357 in add. The remaining time includes setup and launch.

On the SDK, the first observed provisioning-to-running interval covers
worktree creation and output setup plus observation lag. Exact internal
lock time, daemon queueing and subprocess start are still unmeasured.
For timed Git, all 56 paired observations of that interval gave p95
58.393 ms without fixture identity and 3.370 ms with it. Running to
entry measured 19.086 and 19.334 ms. These marginal quantiles are
separate diagnostics. Never sum them into a request or scale a sample
back onto the stopped series.

The old fixture passed an identity only to the initial commit. The
[identity variant](../scripts/bench/repair/client/diagnose.py) sets
`Fixture` and `test@example.invalid` in **only the new temporary source**
after that identical commit. Both paths get the same setting. No
operator Git identity, global configuration or credentials are needed.
In the reviewed [auto implementation](https://github.com/yorkiemakoto/hocket/blob/951dd219bc64ea2e52caff4ff9a931ccc09cce4b/crates/hocket-core/src/worktree.rs#L718-L768)
a warning marks a fallback attempt, with a task field for create and
a path field for remove. Only counts and a fixed HEAD/reflog category
survive. On the anonymous samples all 327/327 creates per sample warned
about linked HEAD and reflog initialization. Both identified samples
had 0/327. All four logged zero remove fallbacks. The successful tasks
and warnings indicate CLI creation after gix failure on the first pair
and gix on the second. Validation can fall back silently. The public
SDK has no per-operation backend or fallback-duration field. This
measurement depends on the reviewed binary's tracing and warning text.

## A second lever, applied equally

[The experimental queue](../scripts/bench/repair/client/diagnose.py)
charges twice the elapsed permit time to already-started calls. When both
groups compete, this targets approximately two parts of service for first
turns and one for ongoing batches and continuations. Every real call gets
one first turn. Neither group sees command text, IDs, future waits or
probe labels. Producer rotation, continuation order, two start permits
and 32 live slots remain unchanged. This local adapter uses the pinned
queue's internal accounting. It is experimental and has no SDK switch.

Each row below ran once, serially, in [plan order](repair-diagnosis/matrix/plan.json).
Each used four mixed producers sharing one queue, four batches of 32,
the first 128 seed-1 waits, two CPU and two I/O scheduling slots, 16 mock
streams, Git 0 then 40 burst checks, 16 slower checks and 14 digests.
Only checks planned before the last verified fix count as busy. The all-56
column keeps a common denominator. P95 uses nearest rank from plan to
verification in ms. Last read is the longest first wait from plan.
Throughput ends at the last verified command, even after the last repair.

| Path | Fixture | Queue | Busy <1 s | Busy p95 | All 56 p95 | Repairs/s | Last read s | Worst fix wait s |
|---|---|---|---:|---:|---:|---:|---:|---:|
| SDK auto | Anonymous | Original | 35/56 | 1484.722 | 1484.722 | 7.895 | 15.267 | 2.635 |
| Git CLI | Anonymous | Original | 56/56 | 570.688 | 570.688 | 10.049 | 12.122 | 1.802 |
| Git CLI | Identified | Original | 56/56 | 700.354 | 700.354 | 10.203 | 11.921 | 2.292 |
| SDK auto | Identified | Original | 54/54 | 119.330 | 119.330 | 15.801 | 6.766 | 0.973 |
| SDK plain | Anonymous | Original | 52/52 | 88.535 | 90.854 | 15.807 | 6.149 | 0.830 |
| SDK auto | Anonymous | Weighted | 56/56 | 373.486 | 373.486 | 8.039 | 15.281 | 2.573 |
| Git CLI | Anonymous | Weighted | 56/56 | 151.220 | 151.220 | 10.019 | 12.200 | 2.144 |
| Git CLI | Identified | Weighted | 56/56 | 166.888 | 166.888 | 10.088 | 12.071 | 1.563 |
| SDK auto | Identified | Weighted | 54/54 | 93.139 | 96.824 | 15.796 | 6.961 | 0.891 |

All nine samples verified 128 repairs and 327 stages apiece, checked
artifacts and source cleanliness, and cleared worktrees, registrations,
ownership records and temporary roots. SDK cells additionally confirmed SSE
closure, one status/log readback and clean daemon exit. CLI lacks HTTP,
SSE, server records and daemon ownership checks. Plain omits Git checkout.
The original empty control remains in the old report.

Weighting reduced outer-wait p95 on anonymous SDK auto from 1,368.819 to
269.990 ms despite continued fallback. The matched CLI still finished
short calls sooner. Its worst fix wait increased from 1.802 to 2.144 s.
Weighting did little for batch throughput and the last read started later
in each pair. The ordering reversed with the identified fixture. These
finite, serial samples cannot establish sustained fairness, a generally
faster runtime, independent-client behavior or the 1,024 target.

## The native stop and the narrower control

In [the original worker](https://github.com/yorkiemakoto/hocket/blob/d0807344491184d737fa8bb29a7efde44d7c1636/scripts/bench/repair/client/measure.py#L360-L404),
Git 89 reached cleanup. That requires a zero payload exit and an exit
marker. Cleanup calls `git worktree remove --force` and checks its status
at line 367 before verifying success. The worker records the stop and
returns its permit without yielding. Permit 475 returned first. Fix 812
on permit 476 was in the checkout stage without an entry marker. This
points to the removal path. The original error message, Git status,
stderr and exact subprocess overlap remain unknown. No daemon ran there.

Three checks used Apple Git 2.54.0 in disposable fixtures.

- The initial [serial](repair-diagnosis/exploration/serial.json.gz) and
  [overlapping](repair-diagnosis/exploration/overlap.json.gz) trials completed
  72 and 200 operations. Four initial adds kept three peers present.
  Each of 32 or 96 pairs added a new tree and removed its predecessor.
  Overlapping removes were scheduled 0–3.5 ms after add in 0.5 ms steps.
  All 96 overlapped at the caller. Four final removals cleared each fixture.
- In a separate [unlocked W4 CallQueue sample](repair-diagnosis/exploration/prefix-sample-3.json.gz),
  **two adds actually overlapped**. Fix 121 began add at 9.957410 s.
  Read 125 began add at 9.959187 s and returned **128** with the
  `commondir` category. Its error was recorded at 9.969012 s, the gate
  closed at 9.969018 s and the first add was cancelled with unknown status.
  309/327 stages were received, 291 dispatched, 283 verified, 36 never
  dispatched and 102/128 repairs verified. The temporary root was deleted.
  Deletion of each individual checkout at failure is unverified. This was
  a new add failure, distinct from the old W1 removal clue.
- The [deterministic controls](repair-diagnosis/controls/) held a sibling's
  `commondir` empty to model a registration in progress. Without a gate,
  both an unrelated add and a remove returned 128 with that category,
  stopping after 2/4 and 3/4 operations. Restoring the file before launch
  or making the peer wait for the mutation gate yielded four successful
  operations in each scenario. Separate 32-stage faults for a payload
  returning 7 and an injected result assertion stopped with 30 and 18
  unsent stages. Neither was classified as a Git error. The separate
  [control recheck](repair-diagnosis/controls/recheck/) exercises stricter
  launcher assertions on those same eight scenarios.

[GitCell](../scripts/bench/repair/client/measure.py) now guards **only
the add and remove CLI invocations in each private fixture**. It retains
fresh detached HEAD checkouts through replay waits and charges cleanup to
compute capacity. No retries. Each operation records the local task,
permit, phase, active peers, relative times, process return code if known,
exception class and only allowlisted Git hints. On error it records the
failure and closes admission before releasing the gate. A queued waiter
checks the stop before spawning. A cancelled process with no observed
return stays unknown.

The gate has a cost. In the original-queue anonymous sample the 654 add
and remove waits totaled 2.471349 seconds of cumulative compute-slot
time, with p95 17.139 ms. In 192 cases a payload started its command phase
while another was in that phase. At 9 s the guarded sample had 76 verified
repairs and the subsequently stopped unlocked sample had 89. This partial
comparison cannot supply a successful unlocked throughput. The lock is
local to this harness, with no coordination across clients. Retain the
old CLI evidence separately.

[Exploratory records](repair-diagnosis/exploration/) include the first
eight-repair CLI sample. A parent import selected an older verifier and
stopped after that sample. It used the system Python launcher. The next
plan resolved the Python executable and imported the intended verifier
first. It stopped in sample 3 as above. The remaining eight and six
samples respectively never ran. Both plans and their prefixes remain
separate from the later nine new samples. Four additional eight-repair
SDK checks established warning categories, tested the identity change
and checked the final counter. Repeated exported examples were identical
and are kept once in the matrix directory. No pooling or substitution.

## Recheck and reproduce

From the repository root, the offline checks require only Python 3.9+.
The older stopped series still returns 1 in strict mode without `--check`.

```sh
c=scripts/bench/repair/client
python3 -I -B -m unittest discover -s "$c"
python3 -I -B "$c/verify.py" docs/repair-paired --check
python3 -I -B "$c/paired_report.py"
python3 -I -B "$c/diagnosis_report.py"
```

The [original evidence](https://github.com/yorkiemakoto/hocket/tree/69a49e423c5a800b493592a64207468b47ed7276/docs/repair-paired)
used driver `d0807344491184d737fa8bb29a7efde44d7c1636`.
The new experiment ran in a private copy with the installed #36 SDK,
Python 3.12.16 driver and Python 3.9.6 payload. Only the driver and
temporary fixture varied. The [separate #37 release](repair-paired/build.txt)
was unchanged at `951dd219bc64ea2e52caff4ff9a931ccc09cce4b`, SHA-256
`0846dc308338e841b0f1a82ab775571b63522a5116e7343435319d0737a892af`.
The matrix worker `measure.py` SHA-256 was
`82b2993b96b1b518be82089f6e8f58bbd39fce871d9f8893d10157110cf28769`.
The packaged diagnostic launcher adds the controls, explicit subcommands
and child-report handling to the experimental launcher.

For the bounded checks, set `PYTHON_DRIVER` to Python 3.12, `WHEELHOUSE`
to the [offline wheels](../scripts/bench/repair/client/wheels.txt),
`HOCKETD` to the absolute reviewed binary and `RUNTIME_SHA256` to its
independently checked digest. Use a fresh destination. No build or
network access is required.

```sh
set -eu
c=scripts/bench/repair/client
out=$(mktemp -d)
mkdir "$out/sdk" "$out/home"
cp -R sdk/python/src sdk/python/pyproject.toml sdk/python/README.md "$out/sdk/"
"$PYTHON_DRIVER" -I -m venv "$out/venv"
py=$out/venv/bin/python
env -i PATH=/usr/bin:/bin HOME="$out/home" PIP_CONFIG_FILE=/dev/null \
  "$py" -I -m pip --disable-pip-version-check install --no-cache-dir --no-index \
  --find-links "$WHEELHOUSE" --only-binary=:all: "$out/sdk"
"$py" -I -B "$c/diagnose.py" controls "$out/controls"
"$py" -I -B "$c/diagnose.py" matrix "$out/matrix" "$HOCKETD" "$RUNTIME_SHA256"
```

The separate `diagnose.py unlocked OUT` control runs **one** bounded
128-repair CLI sample. It may fail and exits nonzero after preserving
the report. The registration race is timing-dependent. Never repeat
until a desired result appears.

## Smallest next preregistration

First isolate the fixture effect under the original two-permit CallQueue.
Use two matched, serial, reversed blocks of four W4 cells (SDK auto and
guarded CLI, each with and without the temporary identity). Freeze independent
128-repair slices for seeds 1 and 2, same 56 timed checks, both clocks,
all-56 and busy denominators, both resource caps and identical artifacts.
Keep CLI gate waits and warning counts. Assess weighting separately on
both paths with the same paired order. Include the original empty control
if making a broader path comparison. One sampled run per variant here
does not select a winner or change the existing protocol.

Use the same machine and pinned builds. Require load at most 8, at least
10 GiB free and 1,200 descriptors before launch. Stop the whole new block
on any command, Git, validation, cleanup or observation failure, missing
child, 10 s command or operation deadline, 120 s arm watchdog, <=8 GiB free,
>=512 MiB sampled driver plus daemon RSS or 30 consecutive samples over
load 18. Preserve unknowns and the full unstarted suffix. Any later formal
comparison requires a new registration and authorization. Never resume
the 36-cell series.
