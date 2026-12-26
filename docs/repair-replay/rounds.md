# Offline repair replay by round

All Git timings are milliseconds. A dash marks an empty group. Pooled rows use raw observations. Each arm ran 1,024 repairs per round. See the [protocol](../../scripts/bench/repair/PROTOCOL.md).


## Busy Git probes

| Arm | Round | n | Start p50 | p95 | p99 | Finish p50 | p95 | p99 | Under 1 s |
|:---|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| Fixed | 1 | 160 | 239144.118 | 250751.972 | 251284.232 | 239174.788 | 250786.390 | 251311.410 | 0/160 |
| asyncio | 1 | 160 | 8029.667 | 19648.391 | 20171.470 | 8060.079 | 19677.968 | 20201.130 | 48/160 |
| Hocket | 1 | 160 | 25718.932 | 31762.662 | 32036.714 | 25758.022 | 31801.246 | 32074.080 | 0/160 |
| Fixed | 2 | 160 | 240234.005 | 251857.828 | 252368.746 | 240263.820 | 251888.181 | 252397.707 | 0/160 |
| asyncio | 2 | 160 | 24857.029 | 35602.846 | 36048.896 | 24915.030 | 35641.362 | 36090.301 | 0/160 |
| Hocket | 2 | 160 | 32742.855 | 33407.171 | 33762.879 | 32783.497 | 33445.231 | 33799.545 | 0/160 |
| Fixed | 3 | 160 | 229511.565 | 241154.713 | 241672.207 | 229542.338 | 241183.284 | 241699.846 | 0/160 |
| asyncio | 3 | 160 | 6735.073 | 18395.413 | 18952.522 | 6763.235 | 18426.482 | 18981.254 | 54/160 |
| Hocket | 3 | 160 | 19476.637 | 19822.686 | 19888.908 | 19505.388 | 19855.213 | 19919.576 | 0/160 |
| Fixed | pool | 480 | 236415.398 | 251042.392 | 252161.268 | 236448.386 | 251072.960 | 252190.999 | 0/480 |
| asyncio | pool | 480 | 13527.879 | 34523.866 | 35867.397 | 13556.235 | 34561.869 | 35910.718 | 102/480 |
| Hocket | pool | 480 | 25718.932 | 33197.012 | 33593.973 | 25758.022 | 33234.441 | 33637.780 | 0/480 |

Every scheduled probe arrived during the busy period. The busy and all-timed populations coincide. Git 0 is separate.

## Completion p95 by planned arrival

| Arm | Round | Burst | Paced | Common busy n | Common busy | Idle n | Idle |
|:---|---:|---:|---:|---:|---:|---:|---:|
| Fixed | 1 | 251238.033 | 246847.368 | 160 | 250786.390 | 0 | — |
| asyncio | 1 | 20135.114 | 15735.641 | 160 | 19677.968 | 0 | — |
| Hocket | 1 | 23020.959 | 31865.520 | 160 | 31801.246 | 0 | — |
| Fixed | 2 | 252343.743 | 247938.034 | 160 | 251888.181 | 0 | — |
| asyncio | 2 | 36041.106 | 32054.845 | 160 | 35641.362 | 0 | — |
| Hocket | 2 | 32863.220 | 33539.106 | 160 | 33445.231 | 0 | — |
| Fixed | 3 | 241643.606 | 237232.887 | 160 | 241183.284 | 0 | — |
| asyncio | 3 | 18883.705 | 14465.862 | 160 | 18426.482 | 0 | — |
| Hocket | 3 | 19711.404 | 19870.773 | 160 | 19855.213 | 0 | — |
| Fixed | pool | 252038.467 | 246844.863 | 480 | 251072.960 | 0 | — |
| asyncio | pool | 35776.374 | 29510.208 | 480 | 34561.869 | 0 | — |
| Hocket | pool | 32768.894 | 33320.244 | 480 | 33234.441 | 0 | — |

Burst covers Git 1–40 and paced covers Git 41–160. Common busy uses only IDs due while all arms in the round still had repairs.

## Arrival and admission delays for timed probes

| Arm | Round | Lag p95 | Max lag | Submit to ack p95 | Due to finish p95 | Entry to finish p95 |
|:---|---:|---:|---:|---:|---:|---:|
| Fixed | 1 | 1.193 | 4.166 | 0.000 | 250787.465 | 34.315 |
| asyncio | 1 | 1.289 | 3.643 | 0.000 | 19679.016 | 32.814 |
| Hocket | 1 | 1.100 | 5.939 | 0.846 | 31801.980 | 60.625 |
| Fixed | 2 | 1.241 | 5.366 | 0.000 | 251889.392 | 31.950 |
| asyncio | 2 | 4.664 | 35.502 | 0.000 | 35642.543 | 55.884 |
| Hocket | 2 | 1.494 | 8.241 | 2.134 | 33445.755 | 49.653 |
| Fixed | 3 | 1.226 | 7.283 | 0.000 | 241184.397 | 31.915 |
| asyncio | 3 | 2.134 | 4.258 | 0.000 | 18427.476 | 30.861 |
| Hocket | 3 | 1.060 | 3.055 | 0.458 | 19855.412 | 31.783 |
| Fixed | pool | 1.224 | 7.283 | 0.000 | 251074.063 | 32.786 |
| asyncio | pool | 2.805 | 35.502 | 0.000 | 34562.712 | 49.774 |
| Hocket | pool | 1.154 | 8.241 | 0.984 | 33235.648 | 51.742 |

## Git 0 at position 1,025

| Arm | Round | Submitted at | Submit to ack | To start | To finish |
|:---|---:|---:|---:|---:|---:|
| Fixed | 1 | 0.953 | 0.000 | 251387.171 | 251418.590 |
| asyncio | 1 | 1.111 | 0.000 | 20324.367 | 20352.796 |
| Hocket | 1 | 1.021 | 110.571 | 21290.976 | 21321.416 |
| Fixed | 2 | 1.586 | 0.000 | 252477.302 | 252504.846 |
| asyncio | 2 | 1.636 | 0.000 | 36176.115 | 36222.259 |
| Hocket | 2 | 1.650 | 197.829 | 32119.391 | 32164.027 |
| Fixed | 3 | 0.992 | 0.000 | 241827.497 | 241855.011 |
| asyncio | 3 | 1.048 | 0.000 | 19106.978 | 19136.441 |
| Hocket | 3 | 0.997 | 107.820 | 19596.241 | 19627.017 |

## Repairs and batch duration in seconds

| Arm | Round | Correct | Batch | Repairs per s | Last fix | Max start | p50 | p95 | p99 | Max | Over 60 s |
|:---|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| Fixed | 1 | 1024/1024 | 255.302 | 4.011 | 251.493 | 251.072 | 128.574 | 239.544 | 249.144 | 251.492 | 788 |
| asyncio | 1 | 1024/1024 | 47.117 | 21.733 | 47.117 | 20.323 | 35.240 | 45.998 | 46.901 | 47.117 | 0 |
| Hocket | 1 | 1024/1024 | 57.885 | 17.690 | 56.608 | 21.251 | 38.151 | 54.923 | 56.244 | 56.607 | 0 |
| Fixed | 2 | 1024/1024 | 256.424 | 3.993 | 252.642 | 252.247 | 133.225 | 240.636 | 250.517 | 252.640 | 797 |
| asyncio | 2 | 1024/1024 | 93.452 | 10.958 | 93.452 | 36.176 | 70.973 | 91.857 | 93.144 | 93.450 | 674 |
| Hocket | 2 | 1024/1024 | 66.573 | 15.382 | 66.383 | 32.106 | 49.298 | 64.630 | 66.055 | 66.382 | 202 |
| Fixed | 3 | 1024/1024 | 245.683 | 4.168 | 241.850 | 241.403 | 120.101 | 229.767 | 239.636 | 241.849 | 767 |
| asyncio | 3 | 1024/1024 | 44.055 | 23.244 | 44.055 | 19.070 | 33.243 | 42.965 | 43.843 | 44.054 | 0 |
| Hocket | 3 | 1024/1024 | 44.408 | 23.059 | 43.456 | 19.559 | 31.844 | 42.286 | 43.208 | 43.455 | 0 |
| Fixed | pool | 3072/3072 | 757.408 | 4.056 | 745.985 | 252.247 | 127.399 | 236.739 | 248.873 | 252.640 | 2352 |
| asyncio | pool | 3072/3072 | 184.624 | 16.639 | 184.624 | 36.176 | 39.828 | 88.393 | 92.517 | 93.450 | 674 |
| Hocket | pool | 3072/3072 | 168.865 | 18.192 | 166.448 | 32.106 | 38.782 | 61.450 | 65.368 | 66.382 | 202 |

Pooled batch and last-fix columns sum durations across serial runs. Max start measures read submission to command entry. All validated rounds had zero errors, retries, timeouts, unfinished jobs, outstanding leases and leftover run directories.

## When repairs reenter the queue

| Arm | Round | First fix submitted at s | First fix entered at s | Off to read terminal p95 ms | Fixes before Git 40 | Before Git 100 | Before Git 120 |
|:---|---:|---:|---:|---:|---:|---:|---:|
| Fixed | 1 | 0.353 | 0.404 | 1.435 | 17 | 81 | 103 |
| asyncio | 1 | 23.152 | 23.171 | 39731.023 | 0 | 0 | 36 |
| Hocket | 1 | 0.401 | 21.388 | 102.196 | 154 | 804 | 1009 |
| Fixed | 2 | 0.388 | 0.435 | 1.370 | 16 | 80 | 101 |
| asyncio | 2 | 42.089 | 42.118 | 83529.429 | 0 | 0 | 0 |
| Hocket | 2 | 0.445 | 32.301 | 148.332 | 123 | 575 | 720 |
| Fixed | 3 | 0.356 | 0.407 | 1.599 | 15 | 81 | 101 |
| asyncio | 3 | 21.678 | 21.695 | 36378.285 | 0 | 0 | 102 |
| Hocket | 3 | 0.389 | 19.696 | 94.408 | 154 | 807 | 1020 |

Git 40, 100 and 120 are due at 4, 19 and 24 seconds. Counts are fix submissions before the probe submission. Fixed continues inline. Off is timer expiry as observed in Python or stream release as received via SSE. This diagnostic includes compute reacquisition and cleanup.

## Sampled maxima

| Arm | Round | Samples | Client pending | Active | Queued | CPU | IO | Streams | Waiters | RSS MiB |
|:---|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| Fixed | 1 | 1256 | 0 | 1049 | 1047 | 2 | 2 | 2 | 0 | 30.88 |
| asyncio | 1 | 234 | 0 | 1129 | 1023 | 2 | 2 | 16 | 145 | 32.94 |
| Hocket | 1 | 278 | 772 | 1133 | 1039 | 2 | 2 | 16 | 105 | 50.45 |
| Fixed | 2 | 1266 | 0 | 1050 | 1048 | 2 | 2 | 2 | 0 | 29.83 |
| asyncio | 2 | 456 | 0 | 1185 | 1023 | 2 | 2 | 16 | 2 | 33.81 |
| Hocket | 2 | 319 | 839 | 1176 | 1164 | 2 | 2 | 16 | 1 | 42.31 |
| Fixed | 3 | 1211 | 0 | 1050 | 1048 | 2 | 2 | 2 | 0 | 31.62 |
| asyncio | 3 | 218 | 0 | 1125 | 1023 | 2 | 2 | 16 | 194 | 32.84 |
| Hocket | 3 | 215 | 756 | 1126 | 1015 | 2 | 2 | 16 | 174 | 52.05 |
| Fixed | pool | 3733 | 0 | 1050 | 1048 | 2 | 2 | 2 | 0 | 31.62 |
| asyncio | pool | 908 | 0 | 1185 | 1023 | 2 | 2 | 16 | 194 | 33.81 |
| Hocket | pool | 812 | 839 | 1176 | 1164 | 2 | 2 | 16 | 174 | 52.05 |

Maxima need not coincide. Active includes queued stages. Client pending counts Hocket submissions awaiting POST. RSS covers driver and daemon only. All streams are simulated.

## Warm runs only

| Seed | Arm or launcher | Git completion p95 | Batch seconds |
|:---|---:|---:|---:|
| 101 | native | 1146.233 | 2.922 |
| 101 | thread | 1105.404 | 2.905 |
| 102 | thread | 1121.495 | 2.909 |
| 102 | native | 1114.964 | 2.912 |
| 103 | fixed | 11652.590 | 12.148 |
| 103 | hocket | 985.023 | 2.422 |

Selected **thread** for both Python arms. All six warm runs are excluded from the matched series.
