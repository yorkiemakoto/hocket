# Installed client · example

[Methods and limits](../repair-client.md) · [Run order](series.json)

Times in milliseconds unless marked s. Triples show p50 / p95 / p99. Labels give path, policy, seed and producer count. Pool uses all three N=1,024 rounds. Seed 0 uses N=128 except in the eight-repair example. A dash means unavailable.

## Completed cells

The remaining tables cover only fully verified cells, with zero timeouts, retries, discards or residual task directories.

## Busy Git

Successful completion from planned arrival and actual outer receipt. Both include admission. Only complete three-round pools receive a verdict.

| Case | Planned | Actual | Planned <1 s | Actual <1 s | Gate |
| :--- | ---: | ---: | ---: | ---: | ---: |
| SDK auto · batch · 0 · W4 | 950.114 / 1393.445 / 1393.445 | 948.710 / 1391.367 / 1391.367 | 7/12 | 7/12 | — |

## Full schedule

Timed includes idle Git arrivals. Inclusive adds the N+1 check. Digest is separate. Lag >10 ms is counted from the original due time.

| Case | Timed p95 | Timed <1 s | Inclusive <1 s | Burst / paced p95 | Digest p95 | Digest <1 s | Late / max lag |
| :--- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| SDK auto · batch · 0 · W4 | 1393.445 | 7/12 | 8/13 | 1393.445 / — | 1349.978 | 0/3 | 0 / 2.148 |

## First check

Git 0 in each run. Timestamps from scheduled zero, ordinals one-based.

| Case | Receipt no. | Permit no. | Receipt | Dispatch | Entry | Success |
| :--- | ---: | ---: | ---: | ---: | ---: | ---: |
| SDK auto · batch · 0 · W4 | 9 | 9 | 0.100 | 541.168 | 639.882 | 685.665 |

## Repair cost

Seconds from zero for repair completion and oldest first entry. Maximum fix wait is from fix submission to command entry. Rate uses correct repairs over elapsed time to the last validated command, including any idle schedule tail.

| Case | Correct | Elapsed s | Repairs/s | Max first s | Max fix wait s | Completion s | Worst s |
| :--- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| SDK auto · batch · 0 · W4 | 8 | 1.848 | 4.328 | 1.097 | 0.883 | 1.240 / 1.848 / 1.848 | 1.848 |

## Where the time went

Marginal busy Git p95s. Slot is the first SSE lease observation or local acquisition. It may arrive late or be absent. Off to done is a separate read metric.

| Case | Outer | Spec | POST | Ack to slot | Slot to entry | Payload | Exit to done | Missing / late slot | Read off to done | Missing stream |
| :--- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| SDK auto · batch · 0 · W4 | 1288.033 | 0.055 | 2.536 | 2.436 | 102.868 | 42.452 | 6.441 | 0 / 0 | 119.363 | 0 |

## Public SDK observation

Busy Git p95s. Subscription overlaps execution. Notice lag uses the daemon's millisecond terminal wall timestamp. Other intervals use monotonic clocks.

| Case | Ack to watcher | Stream headers | First snapshot after headers | Exit to terminal | Notice lag | Close stream | Close to success |
| :--- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| SDK auto · batch · 0 · W4 | 0.033 | 1.366 | 0.050 | 5.991 | 1.109 | 0.476 | 0.011 |

## Resources and teardown

Repairs by last timed Git due time per source (min–max). Live is the exact outstanding peak. Waiting and RSS are sampled and exclude command descendants. Post includes verification, optional readback, stop and root removal.

| Case | By T | Zero sources | Live / waiting | Total / daemon MiB | Load | Min GiB free | Audit | Stop | Remove | Post |
| :--- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| SDK auto · batch · 0 · W4 | 0–0 | 4 | 7 / 12 | 50.70 / 10.22 | 7.24–7.24 | 12.81 | 24.815 | 0.829 | 11.546 | 37.190 |
