# Runtime comparison preflight

**Tool qualification only. No 1,024-repair cell has run under this
registration.** Candidate `c761cda` is ineligible for formal measurement.
Independent runtime review flagged compatibility with invalid Git boolean
settings. These checks did not test that case. The failed-date control
covers a different input. Keep this revision as historical evidence.

The [new
protocol](../scripts/bench/repair/client/CANDIDATE.md) was committed at
`f1787416ae9561d0cd7a1b8853b9d8b6d630d840` before the candidate was
supplied. Its [plan](repair-candidate/plan.json) reserves four complete
paired blocks with the original unweighted CallQueue. The [prior
16 cells](repair-identity.md) remain separate. The arm letters are local
to each experiment. Here A is original auto, B is guarded native asyncio,
C is candidate auto without a committer, D is the same candidate with a
fixture-local committer. All use the installed SDK's queue.

The [local manifest digest](../scripts/bench/repair/client/candidate-pair.sha256)
was frozen at `60a43d6427c7aa60fa60aae86df6238e914a8853` for **preflight
only**. The [driver](../scripts/bench/repair/client/candidate_probe.py)
used for the checks was `133313692cd60bc31e9ee9a4003998121bb76233`.
Both release executables and their local build declarations were checked
separately, including the Git parent, source tree and Cargo.lock. The
original clean build was reused. The candidate was built offline in a
separate clean detached clone and fresh target directory with two Cargo
jobs. Both use rustc and Cargo 1.100.0 and have the same Cargo.lock.

| Release | Source commit | Executable SHA-256 |
|---|---|---|
| Original #37 | `951dd219bc64ea2e52caff4ff9a931ccc09cce4b` | `0846dc308338e841b0f1a82ab775571b63522a5116e7343435319d0737a892af` |
| Candidate #39 | `c761cda6db3e895c9fd8a486c5cc6f1554f7b5b6` | `ecbfc20859f08a2de23479bfba4ded075a23fe5427474440166d2b0394a45a24` |

## Two kinds of evidence

The [seven one-task checks](repair-candidate/functional/series.json)
use fresh fixtures, daemons, public SDK calls, SSE, status readback and
cleanup. A successful command checks a detached worktree and writes its
HEAD for verification. A separate launcher records only exit codes of
external Git worktree adds after the fixture check. No UUID, path or raw
log is retained.

| Release and mode | Fixture | Creation evidence | Task |
|---|---|---|---|
| Original forced CLI | Absent | One CLI add, exit 0 | Completed |
| Original forced gix | Configured | Forced gix, no CLI add | Completed |
| Original auto | Absent | One mapped creation warning and one CLI add, exit 0 | Completed |
| Candidate auto | Absent | Primary returned true | Completed |
| Candidate auto | Configured | Primary returned true | Completed |
| Candidate auto | Name only | Primary false, warning, fallback true, CLI exit 0 | Completed |
| Candidate auto | Invalid committer date | Primary false, warning, fallback false, CLI exit 128 | Failed as intended, no artifact |

Only the last four isolated functional probes set `NO_COLOR=1` and
`RUST_LOG=info,hocket_core::worktree=debug`. The [candidate code](https://github.com/yorkiemakoto/hocket/blob/c761cda6db3e895c9fd8a486c5cc6f1554f7b5b6/crates/hocket-core/src/worktree.rs#L793-L816)
logs the return of each create attempt. The [parser](../scripts/bench/repair/client/candidate_events.py)
drains through EOF and matches the quoted task and backend, plus the
unquoted boolean, against a local permit after HTTP acknowledgement.
The primary is gix. The fallback is Git CLI. One failed primary followed
by one successful fallback counts as **one** creation. Duplicate, missing,
malformed, out-of-order and contradictory records fail validation.
`created` counts only debug outcomes. `confirmed` also considers forced
selection or observed CLI add status. The name-only and invalid-date
changes are probe-only overrides applied after the initial fixture check.

The [ordinary smoke](repair-candidate/smoke/series.json) used info logging
and the standard execution paths on a fresh SDK installation. **128/128
stages verified**, with eight repairs per arm and cleanup in every cell.
A produced 32 mapped HEAD/reflog fallback warnings. B recorded 32 CLI
add/remove pairs. C and D each observed zero creation warnings. The
primary success totals in these smoke cells remain **unknown**. A forced
backend, the separate debug probes and silence at info level cannot
establish the per-task backend in another process. Source validation can
fall back silently. The CLI gate covers each entire add/remove invocation.
The daemon can unlock earlier and also pays for HTTP/SSE and service
state. No latency or capacity ranking follows from this check.

## Rejections and stopping

- The [first attempt](repair-candidate/rejected/series.json) stopped in
  setup before any task. The inherited 077 mask changed eight ZIP entry
  modes in the locally built SDK wheel. The wheel digest was
  `20b052c77db476f2f0d86c7deaec9d01f576ad7e09a6b291f5a4611543e7810a`.
  A separate build comparison found identical file contents. Restoring
  the original 022 mask only for wheel packaging inside a private
  directory reproduced the registered wheel byte for byte. The lock was
  unchanged. The stopped manifest records a ValueError and all seven
  unrun checks. It alone cannot identify the packaging cause.
- The [injected stop](repair-candidate/fault/series.json) made the first
  CLI remove return 128 with a synthetic `commondir` hint. Permit 8
  recorded the error at 239,869 µs, the stop at 239,873 µs and operation
  exit at 239,880 µs. Permit 9 was already in flight and cancelled with
  unknown command exit. Of 32 planned stages, 15 were received, nine
  dispatched, 23 unsent and none verified. The private root was removed
  and the other three cells remained unrun. This negative control
  establishes stop behavior only.

## Offline verification

From the evidence checkout, use the standard library to check the
registration, preflight records, [digests](repair-candidate/SHA256SUMS)
and the original identity series. The archive verifier checks the
sanitized evidence. It cannot reconstruct raw logs or prove how a binary
was built from the public files alone.

```sh
c=scripts/bench/repair/client
python3 -IB "$c/candidate.py" plan
python3 -IB "$c/candidate_audit.py"
python3 -IB "$c/identity_report.py" docs/repair-identity
python3 -IB -m unittest discover -s "$c"
```

For local qualification only, use the two checked releases, local pair
directory (`manifest.json`, `baseline.txt`, `candidate.txt`), Python 3.12.16,
Apple Git 2.54.0, Python 3.9.6 payload and the exact [wheelhouse and
distribution lock](../scripts/bench/repair/client/candidate.lock.json).
Point the variables at their existing absolute paths on the build host.
These files stay local. The CLI refuses a changed receipt, missing
candidate or substituted binary. Each invocation requires a new output
directory and builds its own private SDK environment without an index.

```sh
set -eu
c=scripts/bench/repair/client
out=$(mktemp -d)
"$PYTHON_DRIVER" -IB "$c/candidate.py" check-pair \
  --pair "$PAIR" --baseline "$ORIGINAL" --candidate "$CANDIDATE"
for mode in probe fault smoke; do
  "$PYTHON_DRIVER" -IB "$c/candidate_probe.py" "$mode" "$out/$mode" \
    --pair "$PAIR" --baseline "$ORIGINAL" --candidate "$CANDIDATE" --wheels "$WHEELHOUSE"
done
```

The fault check returns success only for a validated injected stop.
No entry point in this driver starts formal load. To replace the
candidate, preserve this protocol and pair lock. Use a new versioned
binding, a clean isolated build, fresh digest and toolchain checks
against both releases and the same qualification gates. A future
launch requires independent review of that exact replacement, a
separate formal manifest binding the review and builds, and explicit
authorization. All work here was offline with simulated
model waits.
