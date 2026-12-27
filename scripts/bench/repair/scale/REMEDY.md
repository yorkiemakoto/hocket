# Secondary contention experiment

The v3 round-0 batch control at 128 repairs produced all-timed Git p95
of 356 / 470 ms on asyncio / Hocket with four producers, rising to
1,676 / 1,939 ms with sixteen. The first check took dispatch positions
46 and 47 there. Fixed crossed one second already at four producers.
Retain all original results. Freeze this document, calls.py and remedy.py
before this separate follow-up.

Test a two-level queue on the identical 128-repair fixture, round 0
permutation, clock, developer assignments, batch boundaries, arrival
trace and three backends. Only the choice of ready turn changes. One
pool of two global permits balances accumulated observed permit time
between calls that have never run and work which has already made
progress. Initial turns include every developer's bulk call. All
remaining items from a started call and all continuations share the
other group. Within each group share measured service by developer and
alternate new work and continuations, rotating the tails of bulk calls.
This gives first turns a share even when a developer is busy in another
call. No key, item, duration estimate or command is consulted. It can
change per-developer shares and rewards splitting work into many calls.
Keep this experimental policy out of production and the primary pool.

Run W=4 Hocket/fixed/asyncio then W=16 fixed/asyncio/Hocket as in
the matching v3 controls, after the main series and key-only study.
Compare to the existing batch4 and batch16 records once each. No reuse
as additional rounds. Compare all 56 scheduled Git probes at planned
p95, digest p95, oldest read and repair progress with the previous six
records. One serial run per cell, separated in time from the controls.
Identical 120 s watchdog, 10 s command timeout, disk, RSS and load
guards. Stop on error without retry. Resume only a never-started suffix
on a pre-arm host stop.
