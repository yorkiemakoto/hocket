# Installed client · pilot

[Methods and limits](../repair-client.md) · [Run order](series.json)

Times in milliseconds unless marked s. Triples show p50 / p95 / p99. Labels give path, policy, seed and producer count. Pool uses all three N=1,024 rounds. Seed 0 uses N=128 except in the eight-repair example. A dash means unavailable.

## Rejected and unstarted plans

Counts include the entire plan. Missing successful completions enter quantiles at infinity. Timed excludes Git 0. The short command counts include Git 0 and digests. Last is the latest observation, not a shutdown timestamp. Unknown task outcomes remain unresolved.

| Case | Outcome | Repairs | No first entry | Failed states | Unsent / unfinished short | Late Git | Git 0 permit / success | Timed planned | Timed actual | <1 s planned / actual | Digest <1 s | Last s |
| :--- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| SDK auto · batch · 0 · W4 | ValueError | 119/128 | 1 | 1 | 0 / 0 | 0 | 10 / 486.088 | 1011.654 / 1491.384 / 1506.583 | 1010.814 / 1489.341 / 1504.520 | 27/56 · 27/56 | 7/14 | 15.236 |

No retry. The cause of a failure is unknown unless a category is recorded.

## Completed cells

The remaining tables cover only fully verified cells, with zero timeouts, retries, discards or residual task directories.

## Busy Git

Successful completion from planned arrival and actual outer receipt. Both include admission. Only complete three-round pools receive a verdict.

| Case | Planned | Actual | Planned <1 s | Actual <1 s | Gate |
| :--- | ---: | ---: | ---: | ---: | ---: |
| asyncio · batch · 0 · W4 | 277.821 / 435.159 / 489.136 | 277.538 / 434.361 / 487.684 | 50/50 | 50/50 | — |
| SDK plain · batch · 0 · W4 | 269.490 / 479.757 / 509.311 | 268.772 / 478.950 / 507.780 | 51/51 | 51/51 | — |

## Full schedule

Timed includes idle Git arrivals. Inclusive adds the N+1 check. Digest is separate. Lag >10 ms is counted from the original due time.

| Case | Timed p95 | Timed <1 s | Inclusive <1 s | Burst / paced p95 | Digest p95 | Digest <1 s | Late / max lag |
| :--- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| asyncio · batch · 0 · W4 | 435.159 | 56/56 | 57/57 | 435.159 / 350.690 | 525.650 | 14/14 | 0 / 2.235 |
| SDK plain · batch · 0 · W4 | 479.757 | 56/56 | 57/57 | 479.757 / 391.224 | 443.262 | 14/14 | 0 / 2.235 |

## First check

Git 0 in each run. Timestamps from scheduled zero, ordinals one-based.

| Case | Receipt no. | Permit no. | Receipt | Dispatch | Entry | Success |
| :--- | ---: | ---: | ---: | ---: | ---: | ---: |
| asyncio · batch · 0 · W4 | 129 | 6 | 0.141 | 75.731 | 93.069 | 122.512 |
| SDK plain · batch · 0 · W4 | 129 | 10 | 0.168 | 180.559 | 198.231 | 229.765 |

## Repair cost

Seconds from zero for repair completion and oldest first entry. Maximum fix wait is from fix submission to command entry. Rate uses correct repairs over elapsed time to the last validated command, including any idle schedule tail.

| Case | Correct | Elapsed s | Repairs/s | Max first s | Max fix wait s | Completion s | Worst s |
| :--- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| asyncio · batch · 0 · W4 | 128 | 8.102 | 15.798 | 6.147 | 0.620 | 3.653 / 6.327 / 6.445 | 6.580 |
| SDK plain · batch · 0 · W4 | 128 | 8.103 | 15.797 | 6.453 | 0.510 | 3.793 / 6.434 / 6.580 | 6.882 |

## Where the time went

Marginal busy Git p95s. Slot is the first SSE lease observation or local acquisition. It may arrive late or be absent. Off to done is a separate read metric.

| Case | Outer | Spec | POST | Ack to slot | Slot to entry | Payload | Exit to done | Missing / late slot | Read off to done | Missing stream |
| :--- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| asyncio · batch · 0 · W4 | 385.269 | 0.000 | 0.000 | 0.376 | 20.454 | 33.566 | 2.679 | 0 / 0 | 29.903 | 0 |
| SDK plain · batch · 0 · W4 | 429.467 | 0.033 | 1.824 | 1.277 | 18.484 | 31.897 | 2.734 | 0 / 0 | 33.272 | 0 |

## Public SDK observation

Busy Git p95s. Subscription overlaps execution. Notice lag uses the daemon's millisecond terminal wall timestamp. Other intervals use monotonic clocks.

| Case | Ack to watcher | Stream headers | First snapshot after headers | Exit to terminal | Notice lag | Close stream | Close to success |
| :--- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| SDK plain · batch · 0 · W4 | 0.112 | 1.103 | 0.042 | 2.519 | 1.089 | 0.295 | 0.006 |

## Resources and teardown

Repairs by last timed Git due time per source (min–max). Live is the exact outstanding peak. Waiting and RSS are sampled and exclude command descendants. Post includes verification, optional readback, stop and root removal.

| Case | By T | Zero sources | Live / waiting | Total / daemon MiB | Load | Min GiB free | Audit | Stop | Remove | Post |
| :--- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| asyncio · batch · 0 · W4 | 32–32 | 0 | 19 / 127 | 36.12 / 0.00 | 5.04–5.33 | 13.34 | 26.209 | 0.014 | 96.971 | 123.194 |
| SDK plain · batch · 0 · W4 | 32–32 | 0 | 18 / 127 | 49.94 / 7.56 | 5.04–5.33 | 13.24 | 24.944 | 0.926 | 87.106 | 112.976 |
