# Installed client · pair-full

[Combination protocol](../../scripts/bench/repair/client/PAIRED.md) · [Run order](series.json)

Times in milliseconds unless marked s. Triples show p50 / p95 / p99. Labels give path, policy, seed and producer count. Pool uses all three N=1,024 rounds. Seed 0 is an eight-repair wiring check. A dash means unavailable.

Driver `d0807344491184d737fa8bb29a7efde44d7c1636` with separately supplied `hocketd 0.1.0`, declared source `951dd219bc64ea2e52caff4ff9a931ccc09cce4b`, SHA-256 `0846dc308338e841b0f1a82ab775571b63522a5116e7343435319d0737a892af`. Shared queue, simulated waits. Asyncio Git CLI has real detached checkouts. Other asyncio rows use empty directories.

## Rejected and unstarted plans

Counts include the entire plan. Missing successful completions enter quantiles at infinity. Timed excludes Git 0. The short command counts include Git 0 and digests. Last is the latest observation, not a shutdown timestamp. Unknown task outcomes remain unresolved.

| Case | Outcome | Repairs | No first entry | Failed states | No receipt / unfinished short | Late Git | Git 0 permit / success | Timed planned | Timed actual | <1 s planned / actual | Digest <1 s | Last s |
| :--- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| asyncio Git CLI · batch · 1 · W1 | ValueError | 179/1024 | 840 | 0 | 87 / 90 | 0 | 5 / 191.100 | 697.262 / ∞ / ∞ | 697.213 / ∞ / ∞ | 88/160 · 88/160 | 22/40 | 16.820 |
| SDK auto · batch · 1 · W1 | not-started | 0/1024 | 1024 | 0 | 201 / 201 | 0 | — / — | ∞ / ∞ / ∞ | ∞ / ∞ / ∞ | 0/160 · 0/160 | 0/40 | — |
| asyncio · batch · 1 · W1 | not-started | 0/1024 | 1024 | 0 | 201 / 201 | 0 | — / — | ∞ / ∞ / ∞ | ∞ / ∞ / ∞ | 0/160 · 0/160 | 0/40 | — |
| SDK auto · batch · 2 · W1 | not-started | 0/1024 | 1024 | 0 | 201 / 201 | 0 | — / — | ∞ / ∞ / ∞ | ∞ / ∞ / ∞ | 0/160 · 0/160 | 0/40 | — |
| asyncio · calls · 2 · W1 | not-started | 0/1024 | 1024 | 0 | 201 / 201 | 0 | — / — | ∞ / ∞ / ∞ | ∞ / ∞ / ∞ | 0/160 · 0/160 | 0/40 | — |
| asyncio · batch · 2 · W1 | not-started | 0/1024 | 1024 | 0 | 201 / 201 | 0 | — / — | ∞ / ∞ / ∞ | ∞ / ∞ / ∞ | 0/160 · 0/160 | 0/40 | — |
| asyncio Git CLI · calls · 2 · W1 | not-started | 0/1024 | 1024 | 0 | 201 / 201 | 0 | — / — | ∞ / ∞ / ∞ | ∞ / ∞ / ∞ | 0/160 · 0/160 | 0/40 | — |
| asyncio Git CLI · batch · 2 · W1 | not-started | 0/1024 | 1024 | 0 | 201 / 201 | 0 | — / — | ∞ / ∞ / ∞ | ∞ / ∞ / ∞ | 0/160 · 0/160 | 0/40 | — |
| SDK auto · calls · 2 · W1 | not-started | 0/1024 | 1024 | 0 | 201 / 201 | 0 | — / — | ∞ / ∞ / ∞ | ∞ / ∞ / ∞ | 0/160 · 0/160 | 0/40 | — |
| SDK auto · calls · 2 · W4 | not-started | 0/1024 | 1024 | 0 | 201 / 201 | 0 | — / — | ∞ / ∞ / ∞ | ∞ / ∞ / ∞ | 0/160 · 0/160 | 0/40 | — |
| asyncio Git CLI · batch · 2 · W4 | not-started | 0/1024 | 1024 | 0 | 201 / 201 | 0 | — / — | ∞ / ∞ / ∞ | ∞ / ∞ / ∞ | 0/160 · 0/160 | 0/40 | — |
| asyncio Git CLI · calls · 2 · W4 | not-started | 0/1024 | 1024 | 0 | 201 / 201 | 0 | — / — | ∞ / ∞ / ∞ | ∞ / ∞ / ∞ | 0/160 · 0/160 | 0/40 | — |
| asyncio · batch · 2 · W4 | not-started | 0/1024 | 1024 | 0 | 201 / 201 | 0 | — / — | ∞ / ∞ / ∞ | ∞ / ∞ / ∞ | 0/160 · 0/160 | 0/40 | — |
| asyncio · calls · 2 · W4 | not-started | 0/1024 | 1024 | 0 | 201 / 201 | 0 | — / — | ∞ / ∞ / ∞ | ∞ / ∞ / ∞ | 0/160 · 0/160 | 0/40 | — |
| SDK auto · batch · 2 · W4 | not-started | 0/1024 | 1024 | 0 | 201 / 201 | 0 | — / — | ∞ / ∞ / ∞ | ∞ / ∞ / ∞ | 0/160 · 0/160 | 0/40 | — |
| asyncio Git CLI · batch · 3 · W4 | not-started | 0/1024 | 1024 | 0 | 201 / 201 | 0 | — / — | ∞ / ∞ / ∞ | ∞ / ∞ / ∞ | 0/160 · 0/160 | 0/40 | — |
| asyncio Git CLI · calls · 3 · W4 | not-started | 0/1024 | 1024 | 0 | 201 / 201 | 0 | — / — | ∞ / ∞ / ∞ | ∞ / ∞ / ∞ | 0/160 · 0/160 | 0/40 | — |
| SDK auto · calls · 3 · W4 | not-started | 0/1024 | 1024 | 0 | 201 / 201 | 0 | — / — | ∞ / ∞ / ∞ | ∞ / ∞ / ∞ | 0/160 · 0/160 | 0/40 | — |
| SDK auto · batch · 3 · W4 | not-started | 0/1024 | 1024 | 0 | 201 / 201 | 0 | — / — | ∞ / ∞ / ∞ | ∞ / ∞ / ∞ | 0/160 · 0/160 | 0/40 | — |
| asyncio · batch · 3 · W4 | not-started | 0/1024 | 1024 | 0 | 201 / 201 | 0 | — / — | ∞ / ∞ / ∞ | ∞ / ∞ / ∞ | 0/160 · 0/160 | 0/40 | — |
| asyncio · calls · 3 · W4 | not-started | 0/1024 | 1024 | 0 | 201 / 201 | 0 | — / — | ∞ / ∞ / ∞ | ∞ / ∞ / ∞ | 0/160 · 0/160 | 0/40 | — |
| asyncio · calls · 3 · W1 | not-started | 0/1024 | 1024 | 0 | 201 / 201 | 0 | — / — | ∞ / ∞ / ∞ | ∞ / ∞ / ∞ | 0/160 · 0/160 | 0/40 | — |
| asyncio · batch · 3 · W1 | not-started | 0/1024 | 1024 | 0 | 201 / 201 | 0 | — / — | ∞ / ∞ / ∞ | ∞ / ∞ / ∞ | 0/160 · 0/160 | 0/40 | — |
| SDK auto · batch · 3 · W1 | not-started | 0/1024 | 1024 | 0 | 201 / 201 | 0 | — / — | ∞ / ∞ / ∞ | ∞ / ∞ / ∞ | 0/160 · 0/160 | 0/40 | — |
| SDK auto · calls · 3 · W1 | not-started | 0/1024 | 1024 | 0 | 201 / 201 | 0 | — / — | ∞ / ∞ / ∞ | ∞ / ∞ / ∞ | 0/160 · 0/160 | 0/40 | — |
| asyncio Git CLI · calls · 3 · W1 | not-started | 0/1024 | 1024 | 0 | 201 / 201 | 0 | — / — | ∞ / ∞ / ∞ | ∞ / ∞ / ∞ | 0/160 · 0/160 | 0/40 | — |
| asyncio Git CLI · batch · 3 · W1 | not-started | 0/1024 | 1024 | 0 | 201 / 201 | 0 | — / — | ∞ / ∞ / ∞ | ∞ / ∞ / ∞ | 0/160 · 0/160 | 0/40 | — |

No retry. The cause of a failure is unknown unless a category is recorded.

## Incomplete paired cells

Busy Git from plan and receipt. Missing endpoints count at infinity. Delivery counts cover all stages, including conditional fixes. A confirmed request may lack a terminal observation. A terminal observation may lack a confirmed stream exit.

| Case | Entry planned | Entry actual | Success planned | Success actual | Failed / cancelled / invalid completed | No send / sent without ACK | ACK without terminal / missing close | Repairs/s |
| :--- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| asyncio Git CLI · batch · 1 · W1 | 643.728 / ∞ / ∞ | 643.310 / ∞ / ∞ | 697.262 / ∞ / ∞ | 697.213 / ∞ / ∞ | 0 / 0 / 0 | 1773 / 0 | — | — |
| SDK auto · batch · 1 · W1 | ∞ / ∞ / ∞ | ∞ / ∞ / ∞ | ∞ / ∞ / ∞ | ∞ / ∞ / ∞ | 0 / 0 / 0 | 2249 / 0 | 0 / 0 | — |
| asyncio · batch · 1 · W1 | ∞ / ∞ / ∞ | ∞ / ∞ / ∞ | ∞ / ∞ / ∞ | ∞ / ∞ / ∞ | 0 / 0 / 0 | 2249 / 0 | — | — |
| SDK auto · batch · 2 · W1 | ∞ / ∞ / ∞ | ∞ / ∞ / ∞ | ∞ / ∞ / ∞ | ∞ / ∞ / ∞ | 0 / 0 / 0 | 2249 / 0 | 0 / 0 | — |
| asyncio · calls · 2 · W1 | ∞ / ∞ / ∞ | ∞ / ∞ / ∞ | ∞ / ∞ / ∞ | ∞ / ∞ / ∞ | 0 / 0 / 0 | 2249 / 0 | — | — |
| asyncio · batch · 2 · W1 | ∞ / ∞ / ∞ | ∞ / ∞ / ∞ | ∞ / ∞ / ∞ | ∞ / ∞ / ∞ | 0 / 0 / 0 | 2249 / 0 | — | — |
| asyncio Git CLI · calls · 2 · W1 | ∞ / ∞ / ∞ | ∞ / ∞ / ∞ | ∞ / ∞ / ∞ | ∞ / ∞ / ∞ | 0 / 0 / 0 | 2249 / 0 | — | — |
| asyncio Git CLI · batch · 2 · W1 | ∞ / ∞ / ∞ | ∞ / ∞ / ∞ | ∞ / ∞ / ∞ | ∞ / ∞ / ∞ | 0 / 0 / 0 | 2249 / 0 | — | — |
| SDK auto · calls · 2 · W1 | ∞ / ∞ / ∞ | ∞ / ∞ / ∞ | ∞ / ∞ / ∞ | ∞ / ∞ / ∞ | 0 / 0 / 0 | 2249 / 0 | 0 / 0 | — |
| SDK auto · calls · 2 · W4 | ∞ / ∞ / ∞ | ∞ / ∞ / ∞ | ∞ / ∞ / ∞ | ∞ / ∞ / ∞ | 0 / 0 / 0 | 2249 / 0 | 0 / 0 | — |
| asyncio Git CLI · batch · 2 · W4 | ∞ / ∞ / ∞ | ∞ / ∞ / ∞ | ∞ / ∞ / ∞ | ∞ / ∞ / ∞ | 0 / 0 / 0 | 2249 / 0 | — | — |
| asyncio Git CLI · calls · 2 · W4 | ∞ / ∞ / ∞ | ∞ / ∞ / ∞ | ∞ / ∞ / ∞ | ∞ / ∞ / ∞ | 0 / 0 / 0 | 2249 / 0 | — | — |
| asyncio · batch · 2 · W4 | ∞ / ∞ / ∞ | ∞ / ∞ / ∞ | ∞ / ∞ / ∞ | ∞ / ∞ / ∞ | 0 / 0 / 0 | 2249 / 0 | — | — |
| asyncio · calls · 2 · W4 | ∞ / ∞ / ∞ | ∞ / ∞ / ∞ | ∞ / ∞ / ∞ | ∞ / ∞ / ∞ | 0 / 0 / 0 | 2249 / 0 | — | — |
| SDK auto · batch · 2 · W4 | ∞ / ∞ / ∞ | ∞ / ∞ / ∞ | ∞ / ∞ / ∞ | ∞ / ∞ / ∞ | 0 / 0 / 0 | 2249 / 0 | 0 / 0 | — |
| asyncio Git CLI · batch · 3 · W4 | ∞ / ∞ / ∞ | ∞ / ∞ / ∞ | ∞ / ∞ / ∞ | ∞ / ∞ / ∞ | 0 / 0 / 0 | 2249 / 0 | — | — |
| asyncio Git CLI · calls · 3 · W4 | ∞ / ∞ / ∞ | ∞ / ∞ / ∞ | ∞ / ∞ / ∞ | ∞ / ∞ / ∞ | 0 / 0 / 0 | 2249 / 0 | — | — |
| SDK auto · calls · 3 · W4 | ∞ / ∞ / ∞ | ∞ / ∞ / ∞ | ∞ / ∞ / ∞ | ∞ / ∞ / ∞ | 0 / 0 / 0 | 2249 / 0 | 0 / 0 | — |
| SDK auto · batch · 3 · W4 | ∞ / ∞ / ∞ | ∞ / ∞ / ∞ | ∞ / ∞ / ∞ | ∞ / ∞ / ∞ | 0 / 0 / 0 | 2249 / 0 | 0 / 0 | — |
| asyncio · batch · 3 · W4 | ∞ / ∞ / ∞ | ∞ / ∞ / ∞ | ∞ / ∞ / ∞ | ∞ / ∞ / ∞ | 0 / 0 / 0 | 2249 / 0 | — | — |
| asyncio · calls · 3 · W4 | ∞ / ∞ / ∞ | ∞ / ∞ / ∞ | ∞ / ∞ / ∞ | ∞ / ∞ / ∞ | 0 / 0 / 0 | 2249 / 0 | — | — |
| asyncio · calls · 3 · W1 | ∞ / ∞ / ∞ | ∞ / ∞ / ∞ | ∞ / ∞ / ∞ | ∞ / ∞ / ∞ | 0 / 0 / 0 | 2249 / 0 | — | — |
| asyncio · batch · 3 · W1 | ∞ / ∞ / ∞ | ∞ / ∞ / ∞ | ∞ / ∞ / ∞ | ∞ / ∞ / ∞ | 0 / 0 / 0 | 2249 / 0 | — | — |
| SDK auto · batch · 3 · W1 | ∞ / ∞ / ∞ | ∞ / ∞ / ∞ | ∞ / ∞ / ∞ | ∞ / ∞ / ∞ | 0 / 0 / 0 | 2249 / 0 | 0 / 0 | — |
| SDK auto · calls · 3 · W1 | ∞ / ∞ / ∞ | ∞ / ∞ / ∞ | ∞ / ∞ / ∞ | ∞ / ∞ / ∞ | 0 / 0 / 0 | 2249 / 0 | 0 / 0 | — |
| asyncio Git CLI · calls · 3 · W1 | ∞ / ∞ / ∞ | ∞ / ∞ / ∞ | ∞ / ∞ / ∞ | ∞ / ∞ / ∞ | 0 / 0 / 0 | 2249 / 0 | — | — |
| asyncio Git CLI · batch · 3 · W1 | ∞ / ∞ / ∞ | ∞ / ∞ / ∞ | ∞ / ∞ / ∞ | ∞ / ∞ / ∞ | 0 / 0 / 0 | 2249 / 0 | — | — |

## Completed cells

The remaining tables cover only fully verified cells, with zero timeouts, retries, discards or residual task directories.

## Busy Git

Successful completion from planned arrival and actual outer receipt. Both include admission. Only complete three-round pools receive a verdict.

| Case | Planned | Actual | Planned <1 s | Actual <1 s | Gate |
| :--- | ---: | ---: | ---: | ---: | ---: |
| asyncio · batch · 1 · W4 | 273.214 / 376.793 / 444.635 | 272.506 / 375.738 / 442.918 | 160/160 | 160/160 | — |
| SDK auto · batch · 1 · W4 | 714.505 / 1324.597 / 1399.884 | 713.163 / 1322.530 / 1397.841 | 124/160 | 124/160 | — |
| asyncio Git CLI · batch · 1 · W4 | 490.907 / 794.280 / 917.640 | 489.896 / 793.169 / 917.367 | 160/160 | 160/160 | — |
| asyncio · calls · 1 · W4 | 62.426 / 83.465 / 126.926 | 61.144 / 82.776 / 126.636 | 160/160 | 160/160 | — |
| SDK auto · calls · 1 · W4 | 168.559 / 1488.177 / 1893.437 | 166.501 / 1487.799 / 1892.924 | 134/160 | 135/160 | — |
| asyncio Git CLI · calls · 1 · W4 | 118.032 / 359.152 / 462.005 | 117.817 / 358.159 / 461.220 | 160/160 | 160/160 | — |
| asyncio Git CLI · calls · 1 · W1 | 115.106 / 354.605 / 396.996 | 114.785 / 353.768 / 396.819 | 160/160 | 160/160 | — |
| SDK auto · calls · 1 · W1 | 168.140 / 1381.926 / 1652.732 | 166.614 / 1379.860 / 1650.648 | 134/160 | 134/160 | — |
| asyncio · calls · 1 · W1 | 62.811 / 80.689 / 93.630 | 61.368 / 79.718 / 92.179 | 160/160 | 160/160 | — |

## Busy Git entry

Command entry from planned arrival and receipt. Start times include Git checkout when the backend creates one.

| Case | Planned | Actual | Planned <1 s | Actual <1 s |
| :--- | ---: | ---: | ---: | ---: |
| asyncio · batch · 1 · W4 | 243.908 / 346.380 / 414.899 | 243.084 / 345.925 / 413.182 | 160/160 | 160/160 |
| SDK auto · batch · 1 · W4 | 683.793 / 1293.788 / 1367.389 | 682.412 / 1291.721 / 1365.346 | 127/160 | 127/160 |
| asyncio Git CLI · batch · 1 · W4 | 450.954 / 752.293 / 876.372 | 449.943 / 751.920 / 876.099 | 160/160 | 160/160 |
| asyncio · calls · 1 · W4 | 30.996 / 52.716 / 96.744 | 29.769 / 52.028 / 96.454 | 160/160 | 160/160 |
| SDK auto · calls · 1 · W4 | 136.092 / 1456.504 / 1861.748 | 134.043 / 1456.126 / 1861.235 | 136/160 | 136/160 |
| asyncio Git CLI · calls · 1 · W4 | 75.437 / 314.799 / 418.744 | 74.151 / 313.806 / 417.959 | 160/160 | 160/160 |
| asyncio Git CLI · calls · 1 · W1 | 73.527 / 312.630 / 354.733 | 73.206 / 311.857 / 354.559 | 160/160 | 160/160 |
| SDK auto · calls · 1 · W1 | 135.539 / 1349.948 / 1619.901 | 133.607 / 1347.882 / 1617.817 | 134/160 | 134/160 |
| asyncio · calls · 1 · W1 | 31.643 / 49.134 / 62.493 | 30.168 / 48.163 / 61.042 | 160/160 | 160/160 |

## Full schedule

Timed includes idle Git arrivals. Inclusive adds the N+1 check. Digest is separate. Lag >10 ms is counted from the original due time.

| Case | Timed p95 | Timed <1 s | Inclusive <1 s | Burst / paced p95 | Digest p95 | Digest <1 s | Late / max lag |
| :--- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| asyncio · batch · 1 · W4 | 376.793 | 160/160 | 161/161 | 376.793 / 372.402 | 437.738 | 40/40 | 0 / 2.378 |
| SDK auto · batch · 1 · W4 | 1324.597 | 124/160 | 125/161 | 1351.395 / 1010.686 | 1256.395 | 25/40 | 0 / 2.217 |
| asyncio Git CLI · batch · 1 · W4 | 794.280 | 160/160 | 161/161 | 827.201 / 681.040 | 898.825 | 39/40 | 0 / 3.057 |
| asyncio · calls · 1 · W4 | 83.465 | 160/160 | 161/161 | 84.418 / 82.441 | 67.354 | 40/40 | 0 / 2.100 |
| SDK auto · calls · 1 · W4 | 1488.177 | 134/160 | 135/161 | 1589.880 / 763.850 | 1344.672 | 33/40 | 0 / 2.165 |
| asyncio Git CLI · calls · 1 · W4 | 359.152 | 160/160 | 161/161 | 419.175 / 144.418 | 375.347 | 40/40 | 0 / 2.446 |
| asyncio Git CLI · calls · 1 · W1 | 354.605 | 160/160 | 161/161 | 394.030 / 141.250 | 367.775 | 40/40 | 0 / 2.112 |
| SDK auto · calls · 1 · W1 | 1381.926 | 134/160 | 135/161 | 1571.835 / 800.294 | 1320.530 | 33/40 | 0 / 2.094 |
| asyncio · calls · 1 · W1 | 80.689 | 160/160 | 161/161 | 82.432 / 75.493 | 63.345 | 40/40 | 0 / 2.082 |

## First check

Git 0 in each run. Timestamps from scheduled zero, ordinals one-based.

| Case | Receipt no. | Permit no. | Receipt | Dispatch | Entry | Success |
| :--- | ---: | ---: | ---: | ---: | ---: | ---: |
| asyncio · batch · 1 · W4 | 1025 | 9 | 0.524 | 149.368 | 167.133 | 196.275 |
| SDK auto · batch · 1 · W4 | 1025 | 9 | 0.531 | 380.789 | 468.292 | 500.180 |
| asyncio Git CLI · batch · 1 · W4 | 1025 | 8 | 0.545 | 166.362 | 202.578 | 243.780 |
| asyncio · calls · 1 · W4 | 1025 | 9 | 0.561 | 153.973 | 172.749 | 201.994 |
| SDK auto · calls · 1 · W4 | 1025 | 8 | 0.524 | 297.217 | 370.265 | 401.443 |
| asyncio Git CLI · calls · 1 · W4 | 1025 | 9 | 0.559 | 224.509 | 263.764 | 306.303 |
| asyncio Git CLI · calls · 1 · W1 | 1025 | 8 | 0.562 | 169.134 | 203.837 | 245.951 |
| SDK auto · calls · 1 · W1 | 1025 | 9 | 0.530 | 373.928 | 451.878 | 484.341 |
| asyncio · calls · 1 · W1 | 1025 | 8 | 0.556 | 119.364 | 136.367 | 167.377 |

## Repair cost

Seconds from zero for repair completion and oldest first entry. Maximum fix wait is from fix submission to command entry. Rate uses correct repairs over elapsed time to the last validated command, including any idle schedule tail.

| Case | Correct | Elapsed s | Repairs/s | Max first s | Max fix wait s | Completion s | Worst s |
| :--- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| asyncio · batch · 1 · W4 | 1024 | 44.184 | 23.176 | 43.587 | 0.749 | 23.257 / 42.342 / 43.767 | 44.184 |
| SDK auto · batch · 1 · W4 | 1024 | 108.784 | 9.413 | 108.149 | 1.343 | 59.918 / 104.393 / 108.284 | 108.784 |
| asyncio Git CLI · batch · 1 · W4 | 1024 | 78.332 | 13.072 | 77.917 | 1.153 | 43.303 / 75.279 / 77.934 | 78.332 |
| asyncio · calls · 1 · W4 | 1024 | 45.549 | 22.482 | 44.903 | 0.704 | 24.144 / 43.646 / 45.132 | 45.549 |
| SDK auto · calls · 1 · W4 | 1024 | 109.802 | 9.326 | 109.197 | 2.494 | 60.602 / 105.589 / 109.313 | 109.802 |
| asyncio Git CLI · calls · 1 · W4 | 1024 | 78.865 | 12.984 | 78.316 | 1.773 | 43.514 / 75.718 / 78.496 | 78.865 |
| asyncio Git CLI · calls · 1 · W1 | 1024 | 78.830 | 12.990 | 78.203 | 1.039 | 43.446 / 75.464 / 78.327 | 78.830 |
| SDK auto · calls · 1 · W1 | 1024 | 110.607 | 9.258 | 109.992 | 1.578 | 61.163 / 106.036 / 110.029 | 110.607 |
| asyncio · calls · 1 · W1 | 1024 | 46.199 | 22.165 | 45.558 | 0.512 | 24.482 / 44.137 / 45.702 | 46.199 |

## Where the time went

Marginal busy Git p95s. Slot is the first SSE lease observation or local acquisition. It may arrive late or be absent. Off to done is a separate read metric.

| Case | Outer | Spec | POST | Ack to slot | Slot to entry | Payload | Exit to done | Missing / late slot | Read off to done | Missing stream |
| :--- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| asyncio · batch · 1 · W4 | 328.912 | 0.000 | 0.000 | 0.547 | 19.464 | 29.249 | 1.962 | 0 / 0 | 33.404 | 0 |
| SDK auto · batch · 1 · W4 | 1217.703 | 0.042 | 2.239 | 2.021 | 78.993 | 29.552 | 4.998 | 0 / 0 | 79.584 | 0 |
| asyncio Git CLI · batch · 1 · W4 | 715.729 | 0.000 | 0.000 | 16.319 | 39.430 | 30.348 | 15.857 | 0 / 0 | 66.843 | 0 |
| asyncio · calls · 1 · W4 | 32.940 | 0.000 | 0.000 | 0.604 | 19.906 | 30.086 | 2.004 | 0 / 0 | 33.600 | 0 |
| SDK auto · calls · 1 · W4 | 1373.387 | 0.037 | 2.374 | 2.075 | 77.378 | 30.069 | 5.568 | 0 / 0 | 82.034 | 0 |
| asyncio Git CLI · calls · 1 · W4 | 276.486 | 0.000 | 0.000 | 17.397 | 38.391 | 30.151 | 15.197 | 0 / 0 | 67.481 | 0 |
| asyncio Git CLI · calls · 1 · W1 | 277.515 | 0.000 | 0.000 | 13.809 | 39.244 | 29.560 | 14.999 | 0 / 0 | 69.740 | 0 |
| SDK auto · calls · 1 · W1 | 1276.163 | 0.057 | 2.334 | 1.387 | 76.773 | 30.247 | 5.053 | 0 / 0 | 84.875 | 0 |
| asyncio · calls · 1 · W1 | 28.743 | 0.000 | 0.000 | 0.614 | 20.399 | 30.396 | 2.021 | 0 / 0 | 34.510 | 0 |

## Public SDK observation

Busy Git p95s. Subscription overlaps execution. Notice lag uses the daemon's millisecond terminal wall timestamp. Other intervals use monotonic clocks.

| Case | Ack to watcher | Stream headers | First snapshot after headers | Exit to terminal | Notice lag | Close stream | Close to success |
| :--- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| SDK auto · batch · 1 · W4 | 0.038 | 0.849 | 0.049 | 4.839 | 1.142 | 0.370 | 0.007 |
| SDK auto · calls · 1 · W4 | 0.040 | 0.822 | 0.051 | 5.344 | 1.159 | 0.334 | 0.006 |
| SDK auto · calls · 1 · W1 | 0.089 | 0.849 | 0.051 | 4.900 | 1.140 | 0.328 | 0.007 |

## Resources and teardown

Repairs by last timed Git due time per source (min–max). Live is the exact outstanding peak. Waiting and RSS are sampled and exclude command descendants. Post includes verification, optional readback, stop and root removal.

| Case | By T | Zero sources | Live / waiting | Total / daemon MiB | Load | Min GiB free | Audit | Stop | Remove | Post |
| :--- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| asyncio · batch · 1 · W4 | 189–190 | 0 | 21 / 1023 | 40.73 / 0.00 | 3.22–3.98 | 13.35 | 29.151 | 0.016 | 528.558 | 557.725 |
| SDK auto · batch · 1 · W4 | 60–62 | 0 | 10 / 1024 | 64.12 / 13.81 | 3.90–6.23 | 13.34 | 32.244 | 1.489 | 680.250 | 713.983 |
| asyncio Git CLI · batch · 1 · W4 | 93–98 | 0 | 12 / 1023 | 40.73 / 0.00 | 5.86–6.26 | 13.39 | 25.453 | 0.010 | 514.227 | 539.690 |
| asyncio · calls · 1 · W4 | 182–183 | 0 | 16 / 1023 | 40.64 / 0.00 | 4.96–5.97 | 13.39 | 28.474 | 0.012 | 513.683 | 542.169 |
| SDK auto · calls · 1 · W4 | 59–60 | 0 | 10 / 1025 | 64.53 / 13.94 | 4.80–5.88 | 13.37 | 30.960 | 1.436 | 640.925 | 673.321 |
| asyncio Git CLI · calls · 1 · W4 | 93–95 | 0 | 12 / 1023 | 40.70 / 0.00 | 4.65–5.51 | 13.38 | 25.100 | 0.010 | 514.378 | 539.488 |
| asyncio Git CLI · calls · 1 · W1 | 377–377 | 0 | 13 / 1023 | 40.69 / 0.00 | 4.78–5.80 | 13.38 | 25.700 | 0.011 | 495.920 | 521.631 |
| SDK auto · calls · 1 · W1 | 238–238 | 0 | 11 / 1025 | 64.23 / 13.84 | 4.96–5.70 | 13.34 | 31.200 | 1.398 | 678.723 | 711.321 |
| asyncio · calls · 1 · W1 | 721–721 | 0 | 15 / 1023 | 40.47 / 0.00 | 5.40–5.86 | 13.36 | 28.983 | 0.012 | 516.064 | 545.059 |
