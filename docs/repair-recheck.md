# Isolated worker cleanup and #39 preflight

**Tool check only. Zero formal cells.** Neither `c761cda` nor `ac181b7`
is eligible for measurement. Review identified a remaining compatibility
issue with multiple Git configuration sources. This check covers one
fixture-local file. A later candidate can descend from those commits but
needs independent review, a new exact parent chain and a separate build
and driver binding. No automatic upgrade or fallback is authorized.

## Evidence

The [previous preflight](repair-candidate.md) remains reproducible on
its original revision. Its parent killed a worker group on deadline.
Native commands created separate sessions. In a [bounded reproduction](repair-recheck/legacy.json)
a native child started before the 450 ms deadline, slept 750 ms and
wrote a marker outside its already deleted private directory. The
child exited on its own. The example establishes a cleanup gap. It
cannot establish that previous measurements leaked processes.

The [new supervisor](../scripts/bench/repair/client/session_guard.py)
holds a private Unix session open until verification. Native commands
keep separate groups inside it. The daemon also uses process groups.
On expiry the supervisor stops the known dispatcher, checks session
ownership against the live leader before signaling individual members,
and checks emptiness and loopback port availability before and after
removing the root. The [controlled checks](repair-recheck/session-controls.json)
found two members at expiry, one after abrupt worker exit 8, and none on
normal completion. All three ended empty with the port reusable and
the partial reply preserved. A separate test covers missing replies and
secondary cleanup errors. A missing worker report leaves delivery unknown.
The scope excludes arbitrary payloads creating new sessions and loss of
the supervisor itself.

[Ten separate SDK probes](repair-recheck/probe/series.json) used fresh
daemons and controlled temporary repositories. On successful commands
the first instruction wrote an entry marker and the command verified
detached HEAD. The client checked SSE closure, terminal state, leases,
task readback and cleanup. Only the seven candidate functional probes
enabled worktree debug output. Records retain stdout order after
reconciliation to local permit 1 at EOF. Each entry is a permit, event
type and Boolean. For attempts the Boolean means success. For warnings
it identifies the HEAD/reflog message.

| Functional control | Observed creation | Git CLI add exit | Payload |
|---|---|---:|---|
| Original forced CLI, anonymous | external add | 0 | verified |
| Original forced gix, configured | forced path, no positive event | none | verified |
| Original auto, anonymous | warning and external add | 0 | verified |
| Second auto, anonymous and configured | primary succeeded once each | none | verified |
| Second auto, name only | primary failed, warning, fallback succeeded | 0 | verified |
| Second auto, invalid date | primary failed, warning, fallback failed | 128 | absent |
| Second auto, invalid then valid Boolean | primary failed, warning, fallback failed | none | absent |
| Second auto, two separate overflow cases | primary failed, warning, fallback failed | none | absent |

The Boolean inputs were `user.useConfigOnly=oops` followed by `true`,
then separate `2147483648` values for `user.useConfigOnly` and
`core.logAllRefUpdates`. In each case an earlier Git invocation exited
128. No CLI add ran. In all four expected failures both backend attempts
failed, the public API confirmed failure, and neither marker nor artifact
appeared. The probe checked unchanged config bytes before restoring
invalid fixtures for Git status. No trees, registrations, owners or
listeners remained. The debug events cover creation only. Source
validation can fall back separately without emitting these events.

The [injected stop](repair-recheck/fault/series.json) replaced the
first B removal with a synthetic error. Of 32 stages, 16 were received,
9 issued, 8 observed at entry and none verified. The other 23 were
unsent. D/A/C stayed unrun, keeping 128 planned. The last dispatch was
219393 µs, first failure 247699 µs, halt 247702 µs, operation exit
247708 µs and permit 8 release 247718 µs. Permit 9 was already in flight
and cancelled with unknown command exit. The [journal](repair-recheck/fault/cell-01.json.gz)
supports root cleanup, without proof of successful per-task deletion.
The injection says nothing about a real Git failure.

The [separate eight-repair smoke](repair-recheck/smoke/series.json)
verified 32 stages in each of A, B, D, C. Git 0 was received ninth and
dispatched at permits 9, 8, 9, 9 respectively. A had 32 mapped HEAD/reflog
creation warnings. B verified 32 add/remove pairs. D and C each had
zero warnings. All 96 ordinary SDK stages used info logging, so positive
primary counts remain unknown. B holds its repository lock over each
entire registration command and has no HTTP or SSE. The daemon may
release its lock earlier. These checks support no capacity or ranking
claim. Model waits are offline replay with zero new model requests.

## Reproduction

At the evidence revision, audit the [26 checksummed files](repair-recheck/SHA256SUMS)
and original archives offline. Python 3.12 runs the live Unix process
regressions. The archive audit requires only the standard library.

```sh
c=scripts/bench/repair/client
python3 -IB "$c/recheck_audit.py"
python3 -IB "$c/candidate_audit.py"
python3 -IB "$c/identity_report.py" docs/repair-identity
python3.12 -IB -m unittest discover -s "$c"
```

The [addendum](../scripts/bench/repair/client/RECHECK.md) was frozen at
`6d8d01e782885054afb66520269685353eeb8b5d`. The driver was
`c9d401293b0fe2b3052a6a499bb9d2ece74b90c6`. The [separate pin](../scripts/bench/repair/client/recheck-pin.json)
was the sole addition at `0dea5f740b34b911b71a5de47d9162960f7d202f`.
The [source and build lock](../scripts/bench/repair/client/recheck.lock.json)
records each exact single parent, tree, Cargo.lock and local receipt digest.

| Runtime | Commit | Release SHA-256 |
|---|---|---|
| #37 | `951dd219bc64ea2e52caff4ff9a931ccc09cce4b` | `0846dc308338e841b0f1a82ab775571b63522a5116e7343435319d0737a892af` |
| #39 tool check | `ac181b7b5b87cfefcfbfd5ca9a6d332ccecddd06` | `b71b1bfdf935e8ca3eafe98e51d7b7a65987e3a5c2f0df3129d5af9bb335112b` |

Both fresh builds used separate clean detached sources and empty targets,
the same offline registry cache and `cargo build --release --frozen --offline -p hocketd -j 2`.
The baseline matched the previous executable byte for byte. The
[dependency lock](../scripts/bench/repair/client/candidate.lock.json)
pins Python 3.12.16, payload Python 3.9.6, Apple Git 2.54.0 and ten
offline wheels. The driver checked the rebuilt SDK wheel, its installed
modules, eight installed runtime dependencies against wheel bytes and
all distribution versions including pip. Setuptools and sniffio were
present in the wheel directory only. A development check initially
looked for installed sniffio and raised KeyError before any task.

For local requalification use a **clean detached checkout at the pin**
with the three runtime Git objects available. Supply absolute paths to
the locked Python, wheels, binaries and private receipt directory
containing `baseline.txt`, `candidate.txt` and a byte copy of the pin
as `manifest.json`. The published archive alone cannot supply these
inputs. Each invocation requires fresh output outside the repository.

```sh
set -eu
c=scripts/bench/repair/client
pin=0dea5f740b34b911b71a5de47d9162960f7d202f
out=$(mktemp -d)
for mode in fault probe smoke
do
  "$PYTHON_DRIVER" -IB "$c/recheck.py" "$mode" "$out/$mode" \
    --checkout "$pin" --pair "$PAIR" --baseline "$BASELINE" \
    --candidate "$CANDIDATE" --wheels "$WHEELHOUSE"
done
```

[Eight refusal controls](repair-recheck/refusals) changed one input set
at a time. They supplied the old driver revision, the old manifest, a
modified build receipt, retired binary, baseline in both roles, swapped
binaries, missing binary or incomplete wheels. Each stopped before
installation and dispatch with all ten entries unrun. The output records
only ValueError and the plan. The directory names describe the injected
inputs. The [tests](../scripts/bench/repair/client/test_recheck.py)
also cover a synthetic wrong version, event corruption, failure ordering,
premature permit return and a lost worker. No formal mode exists in
this driver.
