# One paired W4 series after qualification

This is a registration, **not launch approval**. Keep the complete
[CANDIDATE.md](CANDIDATE.md) contract, including the workload, costs,
preconditions, stops, denominators and decision rules. Bind only the two
[listed releases](series.lock.json). Repeat A in every block. No prior
observation, smoke, rejected control or interrupted series supplies a cell.

| Arm | Installed client and backend | Temporary repository |
|---|---|---|
| A | SDK, HTTP/SSE, original #37 auto | anonymous |
| B | Python 3.12 asyncio, guarded native Git CLI | anonymous |
| C | SDK, HTTP/SSE, #39 at cebe20a auto | anonymous |
| D | same release and path as C | local fixture committer |

In order, run 1 ABDC, 2 CDBA, 3 BCAD, 41004 DACB, once, serially. Preserve
the [index hashes](candidate.lock.json) and all 3,072 recorded model
intervals. The last window reuses 350/357/317 observations from the first
three. These are matched executions on reused inputs. There are no new
model requests. One shared unweighted CallQueue handles four mixed
sources, two starts, 32 live commands, 2 CPU and 2 I/O slots, 16 mock
streams. Keep the public SDK path and B's whole-operation per-repository
add/remove coordination, including verification. Runtime registration can
unlock earlier. B avoids HTTP/SSE, daemon state and ownership/readback costs.
No task labeling for priority, no added instrumentation in scored runs.

Time from before the first call including cold work and outside waits.
Per cell keep 1,024 read/fix pairs, Git 0 due at zero (receipt 1,025,
record actual permit), 40 at 100 ms intervals and 120 at 250 ms through
34 s plus 40 digests. Preserve 16,384 repairs, 35,984 command stages and
2,560 timed Git, even after a stop. Retain actual receipt and planned
arrival to entry and verified completion, nearest-rank p50/p95/p99 and
strict subsecond counts including missing endpoints at infinity. Report
N+1, busy, burst, slower, all timed and digest separately, per cell and
pooled per arm, plus all original paired contrasts, throughput, tails,
progress, permit occupancy, resource peaks and cleanup. The C gate requires
100 or more busy Git in each cell, scheduled busy verification p95 < 1 s
in each and pooled, complete verification and cleanup. Consistent advantage
requires strict improvement in each pairing and pooled. No verdict on a
stop. Keep partial, outstanding, unreceived, unconfirmed and unrun work
distinct. Never assume delivery from a missing report.

## Binding and admission

* Use fresh clean detached trees, isolated HOME and empty separate targets
  with the same offline Cargo cache. Build sequentially with
  `cargo build --release --frozen --offline -p hocketd -j 2`. Match both
  receipts and SHA-256 values before executing either binary. Validate
  single parents, trees and Cargo.lock for #37 and all four #39 commits.
  The three intermediate commits are mandatory ancestors only.
* Immediately after this registration freeze the driver, then a one-file
  binding commit. Check that exact clean checkout, driver tree, scripts
  including the 720ecb2 supervisor, both local receipts, local copy of
  the pin, locked wheels and installed bytes. Retain all prior environment
  checks. Reproduce the SDK wheel with 022 inside a private root. Verify
  before each cell and inside its worker. Use a fresh output per mode.
* Only offline controls are authorized now. A future full invocation
  requires separate explicit authorization following independent review.
  Supply a single new Git commit adding only `series-approval.json` beside
  the driver, on top of the qualification evidence commit directly after
  binding. Record exact binding, candidate, evidence checksum, review
  digests and single-use scope. Check both local review files and audit
  the archived qualification against that commit before launch. Keep
  the binding checkout unchanged. Reserve the local one-use marker before
  setup. No replacement, resume, alternate order or repeated warmup.
  The commit and marker are operational checks, not proof of authority.

## Controls and failure boundaries

Preserve all [previous controls](RECHECK.md). Inject the first B removal
failure in BDAC. D/A/C remain unrun. Keep the original ten probes and add
these candidate auto cases in fresh fixtures. Compare the detached commit,
source config and log, sidecar bytes, and absence of the linked HEAD log
where disabled. Require the corresponding Git add result or a measured Git
failure before add. Failed creates must fail terminal readback without
payload entry. Check leases, closed stream, daemon exit and no residue.

| Added input | Required create result |
|---|---|
| Two include paths, logAllRefUpdates true then false | CLI, logging disabled |
| Two paths, true then overflowing 2g | both fail |
| worktreeConfig true, worktree logging disabled | primary, logging disabled |
| worktreeConfig quoted leading space then 1, same file | CLI, logging disabled |
| Same spaced switch with invalid useConfigOnly | both fail |
| Include the refs directory | both fail |
| Conditional include of refs only in the linked checkout | both fail |

Only isolated candidate probes collect debug return events. Join after EOF
to local permits, reject missing, conflicting or reordered attempts. Record
the primary, warning and fallback separately from terminal success. Keep
the ordinary eight-repair ABDC smoke (A requires 32 mapped HEAD warnings,
B requires 32 add/remove pairs) and any future scored series on info.
No positive auto backend counts inferred there.

Keep all original host and watchdog gates (90/360 s whole child, 60/300 s
work, 10 s command). Stop dispatch at first failure. Allow the frozen
supervisor's separate seven-second cleanup budget. Success requires a
reported reply, zero exit and zero survivors, empty session and a reusable
observed daemon listener on both sides of removal (no listener for B),
removed root, confirmed cleanup and no extra diagnostics. Even recovered
enumeration failure stops the series. Preserve original error, secondary
errors, null checks, partial replies and untouched suffix. Continued loss
of process inventory can leave unidentified subgroups alive. Stop with
cleanup unconfirmed and never signal by name or infer removal.
