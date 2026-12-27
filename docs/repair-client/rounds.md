# Installed client · full

[Methods and limits](../repair-client.md) · [Run order](series.json)

Times in milliseconds unless marked s. Triples show p50 / p95 / p99. Labels give path, policy, seed and producer count. Pool uses all three N=1,024 rounds. Seed 0 uses N=128 except in the eight-repair example. A dash means unavailable.

## Rejected and unstarted plans

Counts include the entire plan. Missing successful completions enter quantiles at infinity. Timed excludes Git 0. The short command counts include Git 0 and digests. Last is the latest observation, not a shutdown timestamp. Unknown task outcomes remain unresolved.

| Case | Outcome | Repairs | No first entry | Failed states | Unsent / unfinished short | Late Git | Git 0 permit / success | Timed planned | Timed actual | <1 s planned / actual | Digest <1 s | Last s |
| :--- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| SDK auto · calls · 1 · W4 | ValueError | 11/1024 | 1005 | 1 | 163 / 183 | 0 | 9 / 656.749 | ∞ / ∞ / ∞ | ∞ / ∞ / ∞ | 6/160 · 6/160 | 0/40 | 3.024 |
| SDK auto · calls · 2 · W4 | not-started | 0/1024 | 1024 | 0 | 201 / 201 | 0 | — / — | ∞ / ∞ / ∞ | ∞ / ∞ / ∞ | 0/160 · 0/160 | 0/40 | — |
| SDK auto · batch · 2 · W4 | not-started | 0/1024 | 1024 | 0 | 201 / 201 | 0 | — / — | ∞ / ∞ / ∞ | ∞ / ∞ / ∞ | 0/160 · 0/160 | 0/40 | — |
| SDK auto · batch · 3 · W4 | not-started | 0/1024 | 1024 | 0 | 201 / 201 | 0 | — / — | ∞ / ∞ / ∞ | ∞ / ∞ / ∞ | 0/160 · 0/160 | 0/40 | — |
| SDK auto · calls · 3 · W4 | not-started | 0/1024 | 1024 | 0 | 201 / 201 | 0 | — / — | ∞ / ∞ / ∞ | ∞ / ∞ / ∞ | 0/160 · 0/160 | 0/40 | — |
| SDK auto · batch · 0 · W16 | not-started | 0/128 | 128 | 0 | 71 / 71 | 0 | — / — | ∞ / ∞ / ∞ | ∞ / ∞ / ∞ | 0/56 · 0/56 | 0/14 | — |
| SDK auto · calls · 0 · W16 | not-started | 0/128 | 128 | 0 | 71 / 71 | 0 | — / — | ∞ / ∞ / ∞ | ∞ / ∞ / ∞ | 0/56 · 0/56 | 0/14 | — |

No retry. The cause of a failure is unknown unless a category is recorded.

Receipt 1057 matched worktree error, primary failed, fallback failed, worktree add.

## Completed cells

The remaining tables cover only fully verified cells, with zero timeouts, retries, discards or residual task directories.

## Busy Git

Successful completion from planned arrival and actual outer receipt. Both include admission. Only complete three-round pools receive a verdict.

| Case | Planned | Actual | Planned <1 s | Actual <1 s | Gate |
| :--- | ---: | ---: | ---: | ---: | ---: |
| asyncio · batch · pool | 311.503 / 588.264 / 803.822 | 310.884 / 586.399 / 803.454 | 478/480 | 478/480 | pass |
| asyncio · calls · pool | 66.849 / 97.546 / 139.558 | 65.599 / 96.304 / 138.414 | 480/480 | 480/480 | pass |
| SDK plain · batch · pool | 285.016 / 434.614 / 579.828 | 284.309 / 434.438 / 579.714 | 480/480 | 480/480 | pass |
| SDK plain · calls · pool | 66.799 / 101.027 / 162.398 | 65.779 / 100.133 / 160.345 | 480/480 | 480/480 | pass |
| asyncio · batch · 1 · W4 | 414.960 / 730.980 / 1068.512 | 414.638 / 730.814 / 1065.681 | 158/160 | 158/160 | — |
| SDK plain · batch · 1 · W4 | 305.163 / 482.750 / 610.846 | 304.932 / 481.529 / 608.996 | 160/160 | 160/160 | — |
| SDK auto · batch · 1 · W4 | 676.455 / 1174.033 / 1436.759 | 675.777 / 1173.715 / 1436.532 | 127/160 | 127/160 | — |
| SDK plain · calls · 1 · W4 | 78.812 / 117.387 / 185.694 | 77.935 / 117.020 / 184.544 | 160/160 | 160/160 | — |
| asyncio · calls · 1 · W4 | 67.597 / 105.591 / 142.348 | 67.278 / 105.455 / 141.166 | 160/160 | 160/160 | — |
| SDK plain · calls · 2 · W4 | 61.011 / 84.703 / 142.069 | 59.348 / 84.058 / 140.356 | 160/160 | 160/160 | — |
| asyncio · calls · 2 · W4 | 72.690 / 105.846 / 139.558 | 71.580 / 104.397 / 138.414 | 160/160 | 160/160 | — |
| asyncio · batch · 2 · W4 | 294.683 / 417.974 / 497.921 | 294.212 / 417.641 / 497.016 | 160/160 | 160/160 | — |
| SDK plain · batch · 2 · W4 | 282.960 / 425.799 / 518.205 | 282.648 / 423.746 / 516.158 | 160/160 | 160/160 | — |
| asyncio · calls · 3 · W4 | 62.613 / 83.133 / 88.361 | 61.022 / 82.661 / 86.924 | 160/160 | 160/160 | — |
| SDK plain · batch · 3 · W4 | 274.660 / 395.765 / 434.614 | 273.953 / 394.526 / 434.438 | 160/160 | 160/160 | — |
| SDK plain · calls · 3 · W4 | 61.353 / 87.054 / 111.741 | 59.806 / 86.889 / 109.995 | 160/160 | 160/160 | — |
| asyncio · batch · 3 · W4 | 274.300 / 402.700 / 572.487 | 272.284 / 402.037 / 570.737 | 160/160 | 160/160 | — |
| asyncio · batch · 0 · W16 | 921.756 / 1649.667 / 1674.158 | 919.700 / 1649.423 / 1673.365 | 29/51 | 29/51 | — |
| asyncio · calls · 0 · W16 | 69.271 / 487.476 / 601.137 | 68.374 / 487.281 / 600.091 | 50/50 | 50/50 | — |

## Full schedule

Timed includes idle Git arrivals. Inclusive adds the N+1 check. Digest is separate. Lag >10 ms is counted from the original due time.

| Case | Timed p95 | Timed <1 s | Inclusive <1 s | Burst / paced p95 | Digest p95 | Digest <1 s | Late / max lag |
| :--- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| asyncio · batch · pool | 588.264 | 478/480 | 481/483 | 567.140 / 589.116 | 679.498 | 119/120 | 1 / 23.496 |
| asyncio · calls · pool | 97.546 | 480/480 | 483/483 | 87.534 / 103.169 | 88.765 | 120/120 | 0 / 5.063 |
| SDK plain · batch · pool | 434.614 | 480/480 | 483/483 | 509.189 / 407.699 | 526.236 | 120/120 | 0 / 2.227 |
| SDK plain · calls · pool | 101.027 | 480/480 | 483/483 | 130.694 / 95.471 | 81.321 | 120/120 | 0 / 2.996 |
| asyncio · batch · 1 · W4 | 730.980 | 158/160 | 159/161 | 616.488 / 755.996 | 836.561 | 39/40 | 1 / 23.496 |
| SDK plain · batch · 1 · W4 | 482.750 | 160/160 | 161/161 | 594.683 / 449.256 | 526.236 | 40/40 | 0 / 2.153 |
| SDK auto · batch · 1 · W4 | 1174.033 | 127/160 | 128/161 | 1390.438 / 999.072 | 1256.669 | 29/40 | 0 / 2.171 |
| SDK plain · calls · 1 · W4 | 117.387 | 160/160 | 161/161 | 153.945 / 103.320 | 113.214 | 40/40 | 0 / 2.996 |
| asyncio · calls · 1 · W4 | 105.591 | 160/160 | 161/161 | 88.919 / 110.607 | 90.781 | 40/40 | 0 / 5.063 |
| SDK plain · calls · 2 · W4 | 84.703 | 160/160 | 161/161 | 86.589 / 84.092 | 65.297 | 40/40 | 0 / 2.069 |
| asyncio · calls · 2 · W4 | 105.846 | 160/160 | 161/161 | 85.689 / 109.337 | 92.865 | 40/40 | 0 / 2.739 |
| asyncio · batch · 2 · W4 | 417.974 | 160/160 | 161/161 | 446.351 / 405.470 | 450.463 | 40/40 | 0 / 2.073 |
| SDK plain · batch · 2 · W4 | 425.799 | 160/160 | 161/161 | 480.616 / 395.517 | 529.590 | 40/40 | 0 / 2.227 |
| asyncio · calls · 3 · W4 | 83.133 | 160/160 | 161/161 | 86.721 / 82.732 | 67.591 | 40/40 | 0 / 2.516 |
| SDK plain · batch · 3 · W4 | 395.765 | 160/160 | 161/161 | 424.084 / 384.957 | 454.694 | 40/40 | 0 / 2.089 |
| SDK plain · calls · 3 · W4 | 87.054 | 160/160 | 161/161 | 101.556 / 80.015 | 68.006 | 40/40 | 0 / 2.098 |
| asyncio · batch · 3 · W4 | 402.700 | 160/160 | 161/161 | 381.349 / 403.167 | 523.684 | 40/40 | 0 / 2.427 |
| asyncio · batch · 0 · W16 | 1649.667 | 34/56 | 35/57 | 1572.044 / 1674.158 | 2077.926 | 7/14 | 0 / 2.204 |
| asyncio · calls · 0 · W16 | 487.476 | 56/56 | 57/57 | 487.476 / 91.276 | 553.423 | 14/14 | 0 / 2.384 |

## First check

Git 0 in each run. Timestamps from scheduled zero, ordinals one-based.

| Case | Receipt no. | Permit no. | Receipt | Dispatch | Entry | Success |
| :--- | ---: | ---: | ---: | ---: | ---: | ---: |
| asyncio · batch · 1 · W4 | 1025 | 9 | 0.816 | 194.505 | 217.668 | 256.811 |
| SDK plain · batch · 1 · W4 | 1025 | 10 | 1.084 | 177.361 | 195.503 | 227.326 |
| SDK auto · batch · 1 · W4 | 1025 | 9 | 0.698 | 378.420 | 447.893 | 479.422 |
| SDK plain · calls · 1 · W4 | 1025 | 9 | 0.766 | 184.166 | 206.380 | 243.247 |
| asyncio · calls · 1 · W4 | 1025 | 10 | 0.560 | 154.780 | 172.130 | 203.670 |
| SDK plain · calls · 2 · W4 | 1025 | 10 | 0.774 | 165.893 | 184.966 | 216.239 |
| asyncio · calls · 2 · W4 | 1025 | 11 | 0.542 | 188.236 | 208.000 | 241.537 |
| asyncio · batch · 2 · W4 | 1025 | 10 | 0.548 | 157.579 | 175.085 | 206.120 |
| SDK plain · batch · 2 · W4 | 1025 | 10 | 0.697 | 165.124 | 183.969 | 213.590 |
| asyncio · calls · 3 · W4 | 1025 | 11 | 0.551 | 189.190 | 207.517 | 237.860 |
| SDK plain · batch · 3 · W4 | 1025 | 11 | 0.691 | 200.344 | 219.589 | 249.858 |
| SDK plain · calls · 3 · W4 | 1025 | 10 | 0.682 | 175.706 | 193.151 | 223.501 |
| asyncio · batch · 3 · W4 | 1025 | 9 | 0.546 | 153.422 | 171.781 | 203.517 |
| asyncio · batch · 0 · W16 | 129 | 20 | 0.164 | 347.356 | 364.414 | 395.659 |
| asyncio · calls · 0 · W16 | 129 | 35 | 0.178 | 646.971 | 668.075 | 698.894 |

## Repair cost

Seconds from zero for repair completion and oldest first entry. Maximum fix wait is from fix submission to command entry. Rate uses correct repairs over elapsed time to the last validated command, including any idle schedule tail.

| Case | Correct | Elapsed s | Repairs/s | Max first s | Max fix wait s | Completion s | Worst s |
| :--- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| asyncio · batch · pool | 3072 | 172.638 | 17.794 | 81.373 | 2.482 | 26.611 / 68.158 / 80.243 | 82.035 |
| asyncio · calls · pool | 3072 | 146.204 | 21.012 | 50.423 | 1.372 | 25.878 / 47.733 / 50.049 | 50.821 |
| SDK plain · batch · pool | 3072 | 143.079 | 21.471 | 49.850 | 1.358 | 25.001 / 45.227 / 48.817 | 50.589 |
| SDK plain · calls · pool | 3072 | 144.119 | 21.316 | 50.686 | 1.296 | 26.608 / 46.067 / 50.207 | 51.392 |
| asyncio · batch · 1 · W4 | 1024 | 82.035 | 12.482 | 81.373 | 2.482 | 37.546 / 79.134 / 81.459 | 82.035 |
| SDK plain · batch · 1 · W4 | 1024 | 50.589 | 20.242 | 49.850 | 1.358 | 25.983 / 47.467 / 49.823 | 50.589 |
| SDK auto · batch · 1 · W4 | 1024 | 115.154 | 8.892 | 114.584 | 2.254 | 61.029 / 110.863 / 114.609 | 115.154 |
| SDK plain · calls · 1 · W4 | 1024 | 51.392 | 19.925 | 50.686 | 1.296 | 30.159 / 49.400 / 50.877 | 51.392 |
| asyncio · calls · 1 · W4 | 1024 | 50.263 | 20.373 | 49.835 | 1.217 | 26.602 / 48.364 / 49.815 | 50.263 |
| SDK plain · calls · 2 · W4 | 1024 | 46.087 | 22.219 | 45.685 | 1.043 | 24.747 / 44.469 / 45.874 | 46.087 |
| asyncio · calls · 2 · W4 | 1024 | 50.821 | 20.149 | 50.423 | 1.372 | 27.332 / 49.127 / 50.614 | 50.821 |
| asyncio · batch · 2 · W4 | 1024 | 45.038 | 22.736 | 44.620 | 0.804 | 23.943 / 43.266 / 44.724 | 45.038 |
| SDK plain · batch · 2 · W4 | 1024 | 46.062 | 22.231 | 45.662 | 0.675 | 24.451 / 44.320 / 45.810 | 46.062 |
| asyncio · calls · 3 · W4 | 1024 | 45.121 | 22.695 | 44.645 | 1.056 | 23.987 / 43.513 / 44.914 | 45.121 |
| SDK plain · batch · 3 · W4 | 1024 | 46.428 | 22.055 | 46.019 | 0.871 | 24.672 / 44.705 / 46.215 | 46.428 |
| SDK plain · calls · 3 · W4 | 1024 | 46.640 | 21.955 | 46.172 | 0.848 | 24.908 / 44.776 / 46.278 | 46.640 |
| asyncio · batch · 3 · W4 | 1024 | 45.565 | 22.473 | 45.188 | 0.671 | 24.276 / 43.853 / 45.335 | 45.565 |
| asyncio · batch · 0 · W16 | 128 | 8.102 | 15.799 | 6.498 | 1.678 | 3.672 / 6.433 / 6.673 | 6.940 |
| asyncio · calls · 0 · W16 | 128 | 8.096 | 15.810 | 6.266 | 2.607 | 4.251 / 6.412 / 6.660 | 6.710 |

## Where the time went

Marginal busy Git p95s. Slot is the first SSE lease observation or local acquisition. It may arrive late or be absent. Off to done is a separate read metric.

| Case | Outer | Spec | POST | Ack to slot | Slot to entry | Payload | Exit to done | Missing / late slot | Read off to done | Missing stream |
| :--- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| asyncio · batch · pool | 513.043 | 0.000 | 0.000 | 0.613 | 32.553 | 45.761 | 4.046 | 0 / 0 | 48.392 | 0 |
| asyncio · calls · pool | 35.384 | 0.000 | 0.000 | 0.805 | 25.680 | 39.227 | 3.097 | 0 / 0 | 36.251 | 0 |
| SDK plain · batch · pool | 376.839 | 0.036 | 1.887 | 1.305 | 21.270 | 35.398 | 3.222 | 0 / 0 | 35.008 | 0 |
| SDK plain · calls · pool | 35.569 | 0.040 | 2.219 | 1.696 | 24.603 | 39.499 | 3.522 | 0 / 0 | 35.239 | 0 |
| asyncio · batch · 1 · W4 | 616.437 | 0.000 | 0.000 | 0.779 | 41.145 | 69.488 | 5.403 | 0 / 0 | 76.842 | 0 |
| SDK plain · batch · 1 · W4 | 415.601 | 0.040 | 2.132 | 1.090 | 23.343 | 37.881 | 3.638 | 0 / 0 | 37.023 | 0 |
| SDK auto · batch · 1 · W4 | 1071.141 | 0.033 | 2.088 | 0.863 | 74.934 | 30.536 | 3.984 | 0 / 0 | 92.492 | 0 |
| SDK plain · calls · 1 · W4 | 40.092 | 0.048 | 2.588 | 1.755 | 27.927 | 43.081 | 5.096 | 0 / 0 | 37.287 | 0 |
| asyncio · calls · 1 · W4 | 38.472 | 0.000 | 0.000 | 0.777 | 26.592 | 41.302 | 3.168 | 0 / 0 | 39.309 | 0 |
| SDK plain · calls · 2 · W4 | 33.336 | 0.036 | 1.910 | 1.569 | 18.934 | 30.897 | 2.575 | 0 / 0 | 34.168 | 0 |
| asyncio · calls · 2 · W4 | 37.543 | 0.000 | 0.000 | 0.735 | 26.237 | 40.407 | 3.520 | 0 / 0 | 36.714 | 0 |
| asyncio · batch · 2 · W4 | 366.239 | 0.000 | 0.000 | 0.552 | 19.549 | 29.754 | 2.156 | 0 / 0 | 34.038 | 0 |
| SDK plain · batch · 2 · W4 | 371.136 | 0.032 | 1.861 | 1.558 | 18.745 | 30.670 | 2.487 | 0 / 0 | 33.839 | 0 |
| asyncio · calls · 3 · W4 | 33.070 | 0.000 | 0.000 | 0.827 | 20.034 | 30.158 | 2.092 | 0 / 0 | 32.584 | 0 |
| SDK plain · batch · 3 · W4 | 343.340 | 0.034 | 1.771 | 0.834 | 18.729 | 30.672 | 2.501 | 0 / 0 | 34.684 | 0 |
| SDK plain · calls · 3 · W4 | 34.757 | 0.038 | 1.851 | 1.579 | 18.884 | 31.211 | 2.594 | 0 / 0 | 34.803 | 0 |
| asyncio · batch · 3 · W4 | 347.087 | 0.000 | 0.000 | 0.543 | 20.231 | 30.240 | 2.027 | 0 / 0 | 34.341 | 0 |
| asyncio · batch · 0 · W16 | 1600.527 | 0.000 | 0.000 | 0.389 | 20.867 | 30.125 | 2.391 | 0 / 0 | 32.067 | 0 |
| asyncio · calls · 0 · W16 | 436.814 | 0.000 | 0.000 | 0.466 | 20.163 | 30.277 | 2.095 | 0 / 0 | 33.001 | 0 |

## Public SDK observation

Busy Git p95s. Subscription overlaps execution. Notice lag uses the daemon's millisecond terminal wall timestamp. Other intervals use monotonic clocks.

| Case | Ack to watcher | Stream headers | First snapshot after headers | Exit to terminal | Notice lag | Close stream | Close to success |
| :--- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| SDK plain · batch · pool | 0.108 | 1.014 | 0.046 | 2.921 | 1.120 | 0.324 | 0.007 |
| SDK plain · calls · pool | 0.191 | 1.464 | 0.058 | 3.130 | 1.147 | 0.382 | 0.008 |
| SDK plain · batch · 1 · W4 | 0.097 | 1.002 | 0.067 | 3.306 | 1.115 | 0.376 | 0.008 |
| SDK auto · batch · 1 · W4 | 0.040 | 0.617 | 0.044 | 3.750 | 1.149 | 0.302 | 0.006 |
| SDK plain · calls · 1 · W4 | 0.205 | 1.549 | 0.074 | 4.782 | 1.189 | 0.441 | 0.010 |
| SDK plain · calls · 2 · W4 | 0.196 | 1.376 | 0.041 | 2.352 | 1.095 | 0.307 | 0.007 |
| SDK plain · batch · 2 · W4 | 0.177 | 1.327 | 0.039 | 2.233 | 1.110 | 0.298 | 0.007 |
| SDK plain · batch · 3 · W4 | 0.057 | 0.728 | 0.041 | 2.250 | 1.133 | 0.303 | 0.007 |
| SDK plain · calls · 3 · W4 | 0.183 | 1.333 | 0.041 | 2.345 | 1.128 | 0.292 | 0.006 |

## Resources and teardown

Repairs by last timed Git due time per source (min–max). Live is the exact outstanding peak. Waiting and RSS are sampled and exclude command descendants. Post includes verification, optional readback, stop and root removal.

| Case | By T | Zero sources | Live / waiting | Total / daemon MiB | Load | Min GiB free | Audit | Stop | Remove | Post |
| :--- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| asyncio · batch · 1 · W4 | 116–119 | 0 | 14 / 1023 | 38.19 / 0.00 | 5.92–18.93 | 12.85 | 280.244 | 0.024 | 932.339 | 1212.607 |
| SDK plain · batch · 1 · W4 | 171–173 | 0 | 17 / 1023 | 60.06 / 10.91 | 7.27–9.01 | 12.80 | 38.739 | 1.668 | 1089.836 | 1130.243 |
| SDK auto · batch · 1 · W4 | 63–64 | 0 | 10 / 1023 | 63.36 / 14.08 | 5.46–9.29 | 12.41 | 39.623 | 1.623 | 728.306 | 769.552 |
| SDK plain · calls · 1 · W4 | 148–150 | 0 | 16 / 1023 | 59.72 / 10.67 | 6.67–7.85 | 12.67 | 34.929 | 1.300 | 670.191 | 706.420 |
| asyncio · calls · 1 · W4 | 163–165 | 0 | 15 / 1023 | 39.38 / 0.00 | 6.51–7.02 | 12.85 | 27.536 | 0.016 | 526.732 | 554.284 |
| SDK plain · calls · 2 · W4 | 178–179 | 0 | 17 / 1023 | 60.02 / 10.86 | 5.67–6.81 | 13.00 | 32.695 | 1.313 | 655.090 | 689.098 |
| asyncio · calls · 2 · W4 | 155–157 | 0 | 17 / 1023 | 39.31 / 0.00 | 5.44–7.03 | 12.85 | 28.174 | 0.016 | 535.074 | 563.264 |
| asyncio · batch · 2 · W4 | 184–185 | 0 | 20 / 1023 | 39.20 / 0.00 | 5.77–6.41 | 13.02 | 28.673 | 0.015 | 521.806 | 550.494 |
| SDK plain · batch · 2 · W4 | 180–181 | 0 | 17 / 1023 | 59.66 / 10.69 | 5.47–6.04 | 12.99 | 30.950 | 1.285 | 686.251 | 718.486 |
| asyncio · calls · 3 · W4 | 183–184 | 0 | 17 / 1023 | 39.31 / 0.00 | 5.32–5.71 | 13.00 | 27.334 | 0.014 | 528.247 | 555.595 |
| SDK plain · batch · 3 · W4 | 176–180 | 0 | 19 / 1023 | 59.83 / 10.73 | 5.46–5.74 | 13.00 | 30.715 | 1.315 | 683.030 | 715.060 |
| SDK plain · calls · 3 · W4 | 177–178 | 0 | 16 / 1023 | 59.67 / 10.55 | 5.48–6.13 | 12.99 | 31.329 | 1.307 | 664.575 | 697.211 |
| asyncio · batch · 3 · W4 | 181–183 | 0 | 20 / 1023 | 39.33 / 0.00 | 5.58–6.13 | 13.01 | 28.098 | 0.013 | 518.492 | 546.603 |
| asyncio · batch · 0 · W16 | 8–8 | 0 | 22 / 127 | 36.30 / 0.00 | 5.36–5.69 | 13.03 | 22.820 | 0.011 | 79.021 | 101.852 |
| asyncio · calls · 0 · W16 | 8–8 | 0 | 28 / 127 | 36.20 / 0.00 | 5.25–5.36 | 13.03 | 22.372 | 0.014 | 76.010 | 98.396 |
