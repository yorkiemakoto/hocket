# Installed client · crossover

[Methods and limits](../repair-client.md) · [Run order](series.json)

Times in milliseconds unless marked s. Triples show p50 / p95 / p99. Labels give path, policy, seed and producer count. Pool uses all three N=1,024 rounds. Seed 0 uses N=128 except in the eight-repair example. A dash means unavailable.

## Completed cells

The remaining tables cover only fully verified cells, with zero timeouts, retries, discards or residual task directories.

## Busy Git

Successful completion from planned arrival and actual outer receipt. Both include admission. Only complete three-round pools receive a verdict.

| Case | Planned | Actual | Planned <1 s | Actual <1 s | Gate |
| :--- | ---: | ---: | ---: | ---: | ---: |
| SDK plain · calls · 0 · W16 | 99.642 / 619.330 / 714.073 | 98.614 / 619.039 / 712.015 | 56/56 | 56/56 | — |
| SDK plain · batch · 0 · W16 | 1406.700 / 2175.825 / 2551.811 | 1404.623 / 2175.165 / 2550.201 | 11/56 | 11/56 | — |

## Full schedule

Timed includes idle Git arrivals. Inclusive adds the N+1 check. Digest is separate. Lag >10 ms is counted from the original due time.

| Case | Timed p95 | Timed <1 s | Inclusive <1 s | Burst / paced p95 | Digest p95 | Digest <1 s | Late / max lag |
| :--- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| SDK plain · calls · 0 · W16 | 619.330 | 56/56 | 57/57 | 619.330 / 117.476 | 762.211 | 14/14 | 0 / 2.187 |
| SDK plain · batch · 0 · W16 | 2175.825 | 11/56 | 11/57 | 2175.825 / 2017.592 | 2670.239 | 3/14 | 0 / 8.689 |

## First check

Git 0 in each run. Timestamps from scheduled zero, ordinals one-based.

| Case | Receipt no. | Permit no. | Receipt | Dispatch | Entry | Success |
| :--- | ---: | ---: | ---: | ---: | ---: | ---: |
| SDK plain · calls · 0 · W16 | 129 | 34 | 0.166 | 705.757 | 727.838 | 764.988 |
| SDK plain · batch · 0 · W16 | 129 | 46 | 1.007 | 1020.725 | 1042.115 | 1079.242 |

## Repair cost

Seconds from zero for repair completion and oldest first entry. Maximum fix wait is from fix submission to command entry. Rate uses correct repairs over elapsed time to the last validated command, including any idle schedule tail.

| Case | Correct | Elapsed s | Repairs/s | Max first s | Max fix wait s | Completion s | Worst s |
| :--- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| SDK plain · calls · 0 · W16 | 128 | 8.810 | 14.528 | 7.977 | 4.242 | 5.237 / 8.622 / 8.798 | 8.810 |
| SDK plain · batch · 0 · W16 | 128 | 8.885 | 14.407 | 8.321 | 2.404 | 4.831 / 8.517 / 8.686 | 8.734 |

## Where the time went

Marginal busy Git p95s. Slot is the first SSE lease observation or local acquisition. It may arrive late or be absent. Off to done is a separate read metric.

| Case | Outer | Spec | POST | Ack to slot | Slot to entry | Payload | Exit to done | Missing / late slot | Read off to done | Missing stream |
| :--- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| SDK plain · calls · 0 · W16 | 562.692 | 0.059 | 2.816 | 2.246 | 28.424 | 45.695 | 7.051 | 0 / 0 | 47.608 | 0 |
| SDK plain · batch · 0 · W16 | 2114.989 | 0.042 | 2.095 | 0.859 | 32.040 | 50.103 | 6.641 | 0 / 0 | 38.134 | 0 |

## Public SDK observation

Busy Git p95s. Subscription overlaps execution. Notice lag uses the daemon's millisecond terminal wall timestamp. Other intervals use monotonic clocks.

| Case | Ack to watcher | Stream headers | First snapshot after headers | Exit to terminal | Notice lag | Close stream | Close to success |
| :--- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| SDK plain · calls · 0 · W16 | 0.273 | 1.868 | 0.077 | 6.525 | 1.215 | 0.413 | 0.009 |
| SDK plain · batch · 0 · W16 | 0.091 | 0.779 | 0.064 | 6.363 | 1.149 | 0.458 | 0.008 |

## Resources and teardown

Repairs by last timed Git due time per source (min–max). Live is the exact outstanding peak. Waiting and RSS are sampled and exclude command descendants. Post includes verification, optional readback, stop and root removal.

| Case | By T | Zero sources | Live / waiting | Total / daemon MiB | Load | Min GiB free | Audit | Stop | Remove | Post |
| :--- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| SDK plain · calls · 0 · W16 | 6–8 | 0 | 24 / 127 | 50.34 / 7.88 | 5.29–5.59 | 13.04 | 40.775 | 1.526 | 128.498 | 170.799 |
| SDK plain · batch · 0 · W16 | 6–8 | 0 | 23 / 127 | 50.06 / 7.69 | 5.70–7.25 | 13.01 | 51.038 | 1.164 | 142.031 | 194.233 |
