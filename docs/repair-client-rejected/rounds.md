# Installed client · example

[Methods and limits](../repair-client.md) · [Run order](series.json)

Times in milliseconds unless marked s. Triples show p50 / p95 / p99. Labels give path, policy, seed and producer count. Pool uses all three N=1,024 rounds. Seed 0 uses N=128 except in the eight-repair example. A dash means unavailable.

## Rejected and unstarted plans

Counts include the entire plan. Missing successful completions enter quantiles at infinity. Timed excludes Git 0. The short command counts include Git 0 and digests. Last is the latest observation, not a shutdown timestamp. Unknown task outcomes remain unresolved.

| Case | Outcome | Repairs | No first entry | Failed states | Unsent / unfinished short | Late Git | Git 0 permit / success | Timed planned | Timed actual | <1 s planned / actual | Digest <1 s | Last s |
| :--- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| SDK auto · batch · 0 · W4 | ValueError | 8/8 | 0 | 0 | 0 / 0 | 0 | 10 / 519.463 | 743.284 / 1208.256 / 1208.256 | 742.228 / 1208.227 / 1208.227 | 9/12 · 9/12 | 1/3 | 1.637 |

No retry. The cause of a failure is unknown unless a category is recorded.
