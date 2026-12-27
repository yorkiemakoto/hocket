# Supplemental plain-backend pressure check

The [registered auto stop](DECISION.md) triggered on cell 04 after a
daemon worktree failure. Leave the auto before and after results and
the six unstarted auto plans in place. The main series retains its
original order, including A then a at N=128, W=16.

Only if those two asyncio observations complete, append one separate
SDK plain pair, p then P, on N=128, W=16 and seed 0. Keep all existing
inputs and limits. That gives BatchQueue, CallQueue, CallQueue, BatchQueue
in serial order across the two backends that can still run. The arrays
are never pooled with the N=1,024 series. Report all 56 timed Git checks,
14 digest checks, Git 0, repair age and any missing work. Single
exploratory observations cannot earn a verdict. No G or g restart,
change to the main archive, or retry of any observed plan.

Use a fresh virtual environment containing the same wheel implementation
and dependencies, the same release daemon, public SDK, frozen child and
serial launcher. Run the following from the checkout after the original
series, with `python` pointing to that environment.

```sh
python -I -B scripts/bench/repair/client/cross.py /tmp/hocket-cross --prior /tmp/hocket-full
python3 -B scripts/bench/repair/client/verify.py /tmp/hocket-cross --write --prior /tmp/hocket-full
```
