# Requalification of the second #39 commit

This addendum authorizes offline preflight **only**. The original
[CANDIDATE.md](CANDIDATE.md) schedule, windows, paired contrasts, weights,
clocks, health limits, stopping rules, denominators and decision rules
remain frozen. Use the same A/B/C/D roles with the second #39 commit in
both C and D. The first #39 commit is a required historical parent and
is ineligible as a release. The old tool lock and rejected setup remain
historical. No scores from either preflight enter the 16 cells. A formal
launcher and independent acceptance are still outstanding.

## Launch boundary

[recheck.lock.json](recheck.lock.json) pins the exact source trees, single
parents through #37, Cargo.lock, two builds and retired digest. Each build
starts from a clean detached checkout in its own directory and empty target
with a private HOME and shared offline registry cache. Both use
`cargo build --release --frozen --offline -p hocketd -j 2`, rustc and
Cargo 1.100.0 on arm64 Darwin 27.0.0. Retain receipts and binaries locally.
The receipts attest to the build procedure. Neither the common version
string nor the digest alone proves how a binary was built.

Freeze a separate single-file pin immediately after the driver commit.
Check the exact clean pin checkout, its single parent driver, tree, file
digests, registration, pair manifest and both receipts, runtime objects,
actual bytes and versions before use. Reuse the hash-locked tool, OS,
offline wheels and SDK checks in [candidate.lock.json](candidate.lock.json).
Rebuild and install the SDK in a private offline environment. Recheck the
binding before each worker and installed code and distributions inside
before any task. Fail closed on any mismatch. A new version requires new
pins. No automatic fallback to another executable.

## Untimed controls

* Use one private session per worker. Native commands retain independent
  process groups inside it. The session leader stays alive for ownership
  checks even if the dispatcher dies. Stop the dispatcher on expiry,
  reap remaining owned descendants, verify session emptiness and probe
  any observed localhost listener before and after directory deletion.
  Missing replies leave delivery unknown. Keep the original error,
  secondary cleanup failure and unrun suffix. Scope is the two controlled
  launchers. Arbitrary commands that detach into new sessions are outside
  this experiment.
* Repeat the original seven isolated functional cases. Append to the
  anonymous fixture three invalid local configurations in order, each in
  a new daemon. Use `user.useConfigOnly=oops` then `true` in the same file,
  `user.useConfigOnly=2147483648` and `core.logAllRefUpdates=2147483648`.
  Verify unchanged configuration bytes before restoring the valid fixture
  for status checks. Require failed creation on both backends, failed
  terminal and readback, no command entry, no artifact, released leases,
  closed stream and no residual tree, registration or owner. Check CLI
  add exit 128 on the invalid date. For an invalid boolean distinguish
  failure before add from an actual failed add, require a measured Git
  failure, and reject unknown status or execution of the payload.
* Candidate functional probes alone use the debug create events. Preserve
  order, local permit, attempt result and warning position through EOF.
  Require primary success alone, or primary failure then a warning then
  one fallback result. Verify outcomes independently. Every SDK smoke
  keeps ordinary info logging and unknown positive create counts.
* Inject the original first B removal failure in BDAC. Verify actual
  metadata, first non-cancellation error, two-permit limit, no dispatch,
  send or operation start at or after the first failure, halt before
  release and the full 128-stage plan. Reject ambiguous dispatch ties.
  D/A/C stay unrun. Separately check the ordinary seed-zero ABDC smoke
  with eight repairs per arm. Keep A's 32 mapped warnings, B's 32
  verified checkout/removal pairs, full validation and all cleanup gates.
  Any unexpected error ends that series. Never substitute a fresh cell.
