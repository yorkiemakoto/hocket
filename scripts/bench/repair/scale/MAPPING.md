# Supplementary key-only comparison

Freeze separately before running. This supplement uses the same frozen
[v3 workload](PROTOCOL.md) and is never pooled with the scale ladder.
Its purpose is to isolate changing source keys while holding even the
boundaries between bulk submissions fixed.

Run the three backends serially at N=128, seed 0, two producers dev0
and dev1, 64 repairs in each contiguous bulk submission. Keep the exact
same individual delays, payloads, producer and ID order, schedule, timer
and lease limits, host protection, 120 s watchdog and validation as the
v3 controls. Both producers issue Git and file-digest commands alongside
repairs. Keep the original producer in every row. Between paired runs
only change the mapping used by the shared admission queue.

| Name | dev0 key | dev1 key |
|---|---|---|
| ab | a | b |
| ba | b | a |
| aa | a | a |

Use direct ab, source ab, source ba, source aa, batch aa, batch ba, batch
ab in that order. Direct ignores key values and keeps the two original
submissions. Rotate the starting arm through asyncio, Hocket and fixed
with each case. Report actual dispatch order and waits for each producer,
using permit_no for dispatch and excluding inline fixes. Report the
whole sequence as archived rows, plus first, last and prefixes in the
summary. Compare planned p95 for all, burst and paced Git, planned p95
for digest commands, dispatch latency and maximum first-read wait.
One run per case, 56 timed Git commands and 14 digests. No acceptance
claim, tuning or retries. Host stops before dispatch can resume only the
untouched suffix. Keep the supplement in a separate directory.
