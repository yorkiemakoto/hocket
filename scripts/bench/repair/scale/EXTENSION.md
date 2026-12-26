# Independent capacity follow-up after a host stop

The original [registered series](PROTOCOL.md) ended during seed 1
asyncio at N=4,096 when the last 30 load samples exceeded 18. Preserve
that observation, including 82 unfinished repairs, and the matching
completed Hocket run. The original series has no 4,096 verdict. Do not
resume, retry, pool away the failure, or replace any original records.

Freeze this file and extension.py before new observations. Use the exact
v3 implementation, same machine, payload and selected driver. Open an
independent series at 4,096 using fresh permutation blocks for seeds
**3 and 4** in place of 1 and 2. No previously attempted arm/size/seed
combination may recur. Keep the same four producers, per-producer work,
command mix, clocks, windows and criteria. Seed 3 rotates the developer
keys by three, seed 4 by zero. The input intervals are still reused.

Require the four observed 2,048 releasing arms to meet the original
capacity gate and three initial 1-minute load readings at or below 6
ten seconds apart before opening the extension. If the 10-minute
initial quiet check fails, do not start. All v3 pre-arm and in-arm
guards still apply. At 4,096 run Hocket then asyncio on seed 3, fixed on
seed 3 with the 143 s cutoff, then asyncio and Hocket on seed 4. Only
if all four new releasing arms pass the same 14 repairs/s and scaled
RSS gate, run 10,000 on seeds 3 and 4, reversing the releasing order
and keeping the fixed 335 s cutoff between them. Preserve whole
workflows through drain. A further in-arm host stop ends the expansion.
Report those outcomes independently from the original. Key-only and
contention studies remain separate at 128, after the scale work.
