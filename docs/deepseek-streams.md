# Testing higher DeepSeek stream limits

**No live calls above 16 streams were made.** This follow-up used only
loopback HTTP. The test host had no dedicated provider injection. There
is no new live throughput, concurrency peak or charge to report.

## What limited the earlier run

In the [earlier API series](deepseek-live.md), the test allowed at most
16 provider streams. Every Release arm reached that limit. In the three
Release runs with 1,024 workflows, 16 provider calls overlapped for
93.4–94.0% of each batch. Only 3.9–9.5% of each batch had 16 simultaneous
HTTP requests from flush to response EOF. These percentages use
`at_peak_us / elapsed_us` and `http.eof_peak_us / elapsed_us` from each
[arm record](deepseek-live.jsonl). Provider calls include connection
setup and validation. The client uses a fresh connection for
each request. Raising the cap permits more calls to start, but two CPU
and two I/O slots still limit command dispatch. The server's capacity
and the next bottleneck remain unknown.

Git was submission 1,025 in both arms. At submission Hold still had 1,022
tasks waiting for first dispatch and Release had 900–971. The insertion
rule fixed submission order. The pending queue lengths differed.

## Offline checks

From the repository root, run the [regressions](../tests/deepseek/expanded.rs)
without a credential or a live feature flag.

```sh
cargo test --locked -p hocket-tests --test deepseek_scale expanded:: -- --nocapture --test-threads=1
```

The [recorded loopback pair](deepseek-high-loopback.jsonl) used a local
server, 32 workflows per arm, 32 streams, real commands, two CPU and two
I/O slots. The server held the first replies until Git submission. Release
ran first. Both arms passed 32/32 workflows, Git and all 65 terminal
events. Each ended with zero outstanding leases or task worktrees. Each
saw only **two** simultaneous HTTP requests at peak. This one pair checks
the measurement path and cannot estimate remote performance.

| Arm | HTTP peak | Total ms at peak | Git start ms | Git finish ms | Batch ms | p50 ms | p95 ms |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| Release | 2 | 1.441 | 91.356 | 106.936 | 296.361 | 199.526 | 296.002 |
| Hold | 2 | 0.528 | 436.350 | 452.471 | 701.567 | 629.468 | 701.328 |

Separate local tests from the same invocation exercised the following
conditions. None contributed observations to the pair above.

- A fixture waited for all 32 requests before replying. The client
  measured a peak of 32 for 1.931 ms by construction. No live call uses
  this gate.
- With 1,024 workflows and a cap of 1,024, a simulated 429 after Git
  submission stopped the run. Two requests had flushed, both with
  unknown usage. The observer saw all 1,025 terminal events. Two failed
  worktrees remained for diagnosis before removal of the temporary root.
  This checks the upper boundary without opening 1,024 connections.
- Cancellation during an active call, missing usage and an invalid answer
  all stopped admission. No workflow advanced to A2 or left a lease.
  Unreported usage remained unknown. The serialized reports excluded
  the injected response text, authorization data and private budgets.
- A separate child with a soft descriptor limit of at most 80 rejected a
  32-stream pair before the server received any requests. Synthetic plans
  also check memory pressure, arithmetic, all five sizes, missing settings,
  and invalid or overcommitted limits.

## Auditing future pairs

Run the [offline audit](../tests/deepseek/audit_pair.py) and its
[regressions](../tests/deepseek/test_audit_pair.py) from the repository
root with Python 3. Neither command starts the scheduler or makes requests.

```sh
python3 tests/deepseek/audit_pair.py docs/deepseek-high-loopback.jsonl
python3 tests/deepseek/test_audit_pair.py -v
```

For a new pair, pass a file containing its two reviewed arm records,
one JSON object per line, with the runner prefixes removed. The command
requires one Hold and one Release arm with the same workload size, stream
cap and source. It returns zero only for a complete, consistent pair.

Each new `workflows` record and each `http.calls` record carries a local
`index`. Within each arm, each list must contain every integer from 0
through N − 1 exactly once. The audit checks the two lists independently.
No calculation joins them by position, index or timestamp.

The [original loopback pair](deepseek-high-loopback.jsonl) predates these
indices. For this sample only, the [ordinal lookup](../tests/deepseek/loopback_ordinals.json)
lists the original `submitted_us` values for workflows and `entered_us`
values for calls, separately for each arm, in their respective recorded
orders at [`89f57ba`](https://github.com/yorkiemakoto/hocket/blob/89f57ba6f2f7e79470318812fe5757b869faf794/docs/deepseek-high-loopback.jsonl).
Each timestamp is unique within its original list. The audit maps those
values back to local positions even if the input lists are shuffled.
These positions cannot establish which call belongs to a workflow.
Other pairs require explicit indices. The original file is unchanged.

Each successful call needs a 200 response and valid integer usage. Input
must be 1–512 tokens, output 1–32, and nonnegative cache hits and misses
must sum to input. The checker recomputes all four token totals and the
usage count. Missing usage on a possibly sent request leaves its cost
unknown. A row without a write or response and without usage counts as
unsent. Both disqualify the pair. A failed call can still carry known
usage. No failure qualifies for the comparison.

The regressions use temporary copies. Replacing Release workflow 3
with workflow 2 without changing the length and separately deleting
`http.calls[2].usage` both passed the earlier audit. Both now exit with
status 1. Independently permuting the lists still passes.

All timestamps use the arm's monotonic microsecond clock. A workflow's
`submitted_us` precedes its A1 submission. Its `completed_us` marks receipt
of successful A2 termination during measurement. A failed, cancelled or
unfinished workflow has a non-`ok` result and a null completion time.
Completion during shutdown is excluded. `latency_samples` counts measured
successes. The nearest-rank percentile at p uses element
`ceil(p × latency_samples / 100)` of the sorted latencies, counting from
one. Both percentiles are null with no samples.

The HTTP calculation sums disjoint spans at the maximum overlap of
half-open intervals. It excludes queueing, connection setup and the
remaining workflow steps. The [original API records](deepseek-live.jsonl)
retain p50 and p95 summaries, token counts and separate
[HTTP intervals](deepseek-intervals.jsonl). They contain no individual
workflow latencies. Their end-to-end percentiles cannot be independently
recomputed. No timestamps were reconstructed or paid calls repeated.

## Optional higher limits

Build the [ignored test](../tests/deepseek_scale.rs) without credentials
as described in [Optional paid tests](deepseek.md#optional-paid-tests).
The standard `pair` path still rejects more than 16 streams. The timer
benchmark remains at 16. To authorize a single higher-cap comparison,
use the same `SCALE_BINARY --ignored --exact live_pair --nocapture` entry
point with **all** existing pair settings except for these changes.

| Setting | Required value |
| --- | --- |
| `HOCKET_DEEPSEEK_OPT_IN` | `high-stream-pair` |
| `HOCKET_APPROVED_STREAMS` | Explicit authorized concurrency ceiling, at most 1,024 |
| `HOCKET_STREAMS` | 17 through the smaller of N and the approved ceiling, strictly below `HOCKET_FREE_STREAMS` |
| `HOCKET_PROJECT_MICRO_CNY` | Total approved project spend in micro-CNY |
| `HOCKET_PRIOR_MICRO_CNY` | All previous spend at upper rates, rounded up to micro-CNY, including any outstanding reservations |
| `HOCKET_BUDGET_MICRO_CNY` | Positive invocation allowance at most project total minus prior spend |

The [preflight](../tests/deepseek/limits.rs) reserves the full 2N calls
at 512 input and 32 output tokens each before either arm runs. Both Git
fixtures must pass. Before each high-cap arm, the host must have at least
one free descriptor per stream plus 64 spare and peak RSS below 256 MiB.
The runner checks memory again at provider entry and after the arm.
These are sampled safeguards. Resource availability may change during
execution. No host limits are raised.

Preflight output shows the request count and stream cap. The HTTP
report retains token estimates but omits the private spending limit
and pair reservation. No credential, raw response or task ID belongs
in an evidence file.

The host operator must maintain one cumulative ledger across invocations.
The executable cannot discover previous runs, verify approval or look up
shared headroom. If the account has exactly N spare streams, selecting N
is rejected. Only use a verified lower value. Never infer available
capacity from a published quota. Check the [account-wide concurrency
rules](https://api-docs.deepseek.com/zh-cn/quick_start/rate_limit/).

Run at most one pair at a time. Consider 32, 128, 256, 512 and 1,024
workflows in that order. Keep the cap identical in both arms. Review each
pair before starting another. Stop on any failure, 429, unknown cost,
incomplete timing, pressure, insufficient budget or uncertain headroom.
Stop increasing limits after two consecutive increases without a higher
Release HTTP peak. Keep every attempt separate from the earlier series.
The runner never increases limits or starts another pair automatically.

## Rate reference

We checked the [official pricing](https://api-docs.deepseek.com/zh-cn/quick_start/pricing/)
and account rules on 27 December 2026 at 03:27:40–03:27:43 UTC+8.
This is a follow-up lookup. The original run did not preserve a dated
rate snapshot. These prices for `deepseek-flash` are in CNY per million
tokens and can change.

| Period | Cached input | Uncached input | Output |
| --- | ---: | ---: | ---: |
| Peak | 0.04 | 2 | 8 |
| Off-peak | 0.02 | 1 | 4 |

The peak periods were 09:00–12:00 and 14:00–18:00 Beijing time on weekdays
outside Chinese statutory holidays. All other times, including weekends,
were off-peak. The earlier series ran on Sunday. To check its usage offline
and estimate either rate, run the following from the repository root.
This estimates token charges only. The provider's bill was not queried.

```python
import json
from decimal import Decimal
from pathlib import Path

single, *arms = map(json.loads, Path("docs/deepseek-live.jsonl").read_text().splitlines())
usage = single["usage"]
hits = usage["prompt_cache_hit_tokens"] + sum(a["http"]["cache_hit"] for a in arms)
misses = usage["prompt_cache_miss_tokens"] + sum(a["http"]["cache_miss"] for a in arms)
output = usage["completion_tokens"] + sum(a["http"]["output"] for a in arms)
assert (hits, misses, output) == (0, 597363, 58567)
for cached, uncached, generated in [("0.04", 2, 8), ("0.02", 1, 4)]:
    print((hits * Decimal(cached) + misses * uncached + output * generated) / 1_000_000)
```

For a future reservation recheck current upper prices, including earlier
usage in the same project. Convert CNY per million tokens to nano-CNY
per token by multiplying by 1,000. Save the rate source, lookup time,
applicable period and token counts with each new series. Keep private
approval details and account limits out of published evidence.
