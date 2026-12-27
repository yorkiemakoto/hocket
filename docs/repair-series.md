# W4 paired runtime qualification

The [new registration](../scripts/bench/repair/client/SERIES.md) keeps
the earlier W4 clocks, order and decision rules. It pairs two independently
built releases with the installed SDK from this branch. The
[qualification archive](repair-series/) contains no scored cells.

| Frozen input | Git object |
|---|---|
| Registration | `364f1aea3ba2a95c50e34ede5fdb4ac85f1941a2` |
| Driver | `fa5e59aac8186f8f8a82c39121e0d4aa9e9bbf97` |
| Clean checkout with [pin](../scripts/bench/repair/client/series-pin.json) | `15854e8d9f37d2a05d8ad7981d838b4740199c78` |
| Original auto | `951dd219bc64ea2e52caff4ff9a931ccc09cce4b` |
| Candidate auto | `cebe20a1413f13326bcad874a827390e5d64d89f` |

The [release lock](../scripts/bench/repair/client/series.lock.json) identifies
every single parent and tree, the original Cargo.lock, both executables
and their local build receipts. Built separately and serially on arm64
Darwin 27.0.0 with rustc and Cargo 1.100.0, Apple Git 2.54.0 and clean
detached checkouts. The #37 executable matched the original bytes. The
[dependency lock](../scripts/bench/repair/client/candidate.lock.json)
covers both interpreters, Git, ten offline wheels and the SDK wheel.
The SDK was built in a private root with wheel packaging mask 022 and
installed into fresh Python 3.12.16 environments. Receipts and binaries
remain local. These are combined branch results.

## Before scoring

* [Ten rejected bindings](repair-series/refusals/) include each retired
  binary. All 17 planned probes stayed unrun in each refusal. In two
  [synthetic inventory faults](repair-series/inventory/) the supervisor
  kept the parent timeout and unknown delivery. Only the transient error
  ended in confirmed cleanup. The tests own final teardown.
* [The first injected B removal failure](repair-series/fault/series.json)
  stopped all further sends at 9 of 32. Of 128 planned stages, the
  remaining 23 in B were unsent and the other 96 unrun.
* [Seventeen functional probes](repair-series/probe/series.json) include
  three original controls. On the candidate, three primary returns
  succeeded (anonymous, configured and direct switch), three fell back
  successfully (partial, two sources and spaced switch) and eight failed
  on both backends without entering the payload. Invalid date and linked
  directory saw add exit 128. The six other rejections saw a Git failure
  before add. All checked terminal, stream, readback and cleanup.
  Attempt sequences use local permit 1. A warning is not a second create.
* The [ordinary ABDC smoke](repair-series/smoke/series.json) verified all
  128 stages. A had 32 mapped HEAD warnings, B had 32 verified add/remove
  pairs and neither C nor D logged a fallback. Positive auto backend
  counts remain unknown at info level. Debug is confined to the isolated
  candidate probes. All 22 real worker sessions had confirmed cleanup.

Recompute using only Python and the checked-in files. Use the historical
tree for the previous recheck because its supervisor digest differs.

```sh
c=scripts/bench/repair/client
python3 -IB "$c/series_audit.py" docs/repair-series --checkout 15854e8d9f37d2a05d8ad7981d838b4740199c78
python3 -IB "$c/series_run.py" plan
python3 -IB -W error -m unittest discover -s "$c"
old=$(mktemp -d)
git archive 60ed9130bf8dcc9bd479b84d62eff867e236ce53 docs scripts sdk | tar -xf - -C "$old"
(cd "$old" && python3 -IB "$c/recheck_audit.py")
```
