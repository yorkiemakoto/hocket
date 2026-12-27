# Keeping Git checks responsive during repairs

A short Git check can finish quickly even if the repair queue keeps
growing. To check both, we scheduled one repair per session every 2.5
seconds and counted what was still unfinished after each interval.

In one **64-session offline replay** with six CPU and six I/O slots,
all 64 sessions finished one repair in each of four intervals. The
[candidate build](#builds-and-workload) finished all **256 repairs and
25 short Git checks** by 10 seconds. One Git job crossed the 5-second
boundary. The other three boundaries had no unfinished work.

![On the candidate, increasing from 2 to 4 to 6 slot pairs gave steady Git p95 of 2579, 1264 and 123 ms. There were 119, 23 and zero jobs left at 10 seconds.](images/repair-sessions.svg)

## Where progress stalled

Each row is a single run of the candidate. One pair permits one stage
to hold a CPU and an I/O slot together. Backlog counts **all jobs due
but unfinished** at 2.5, 5, 7.5 and 10 seconds, including jobs waiting
in the client. The last column counts sessions that finished a repair
in **every** interval.

| Sessions | Pairs | Repair p95 | Steady Git p95 | Backlog by interval | Progress |
|---:|---:|---:|---:|---|---:|
| 8 | 2 | 0.588 s | 87 ms | 0 → 1 → 0 → 0 | 8/8 |
| 32 | 2 | 1.518 s | 752 ms | 0 → 1 → 0 → 0 | 32/32 |
| 64 | 2 | 7.576 s | 2,579 ms | 34 → 67 → 85 → 119 | 0/64 |
| 64 | 4 | 2.549 s | 1,264 ms | 1 → 6 → 8 → 23 | 43/64 |
| 64 | 6 | 1.484 s | 123 ms | 0 → 1 → 0 → 0 | 64/64 |

With two pairs and 64 sessions, **141 repairs** finished by 10 seconds.
Every session missed at least one interval. The remaining 115 repairs
and four Git checks needed another 5.87 seconds. With four pairs the
client still had 21 repairs and two Git checks left. All three runs
eventually passed the same independent checks.

The target required every job to pass, every session to advance in
each interval, and no increase in backlog from 2.5 to 10 seconds.
Drain had to take at most 2.5 seconds. Scheduled p95 had to stay below
2.5 seconds for repairs and one second for each Git group. The six-pair
run was the first at 64 sessions to meet all of these conditions.
A ten-second window cannot establish sustained capacity.

[Compare the two Git CLI controls and Hocket baseline](comparison.md#concurrent-repairs)
or inspect the [20 run summaries](repair-sessions.csv), including
timeouts, cleanup failures and both latency clocks.

## Choose a slot count

1. Start with the [quickstart](../README.md#quickstart). The daemon
   defaults to four CPU and two I/O slots. A command needs one of each,
   so the lower limit allows at most two concurrent command stages.
2. Try equal limits on a trusted local host. For example, after stopping
   the quickstart daemon, run the following from the repository root.

   ```sh
   umask 077
   ./target/debug/hocketd --cpu-slots 6 --io-slots 6
   ```

3. Use another terminal to inspect [daemon metrics](reference.md#metrics)
   while your own client submits work.

   ```sh
   ./target/debug/hocket metrics | jq '{queued_tasks, cpu_slots_used, io_slots_used, suspended_tasks}'
   ```

4. Record when your client planned each job and when it finished. Count
   late jobs in the client as well as queued tasks in the daemon. If the
   count grows while both slot pools are full, check CPU, memory pressure
   and disk activity before increasing concurrency. If slots are free,
   inspect client admission and model waits first.

These commands change only the daemon limits. The experiment also
limited client submissions and used an external model replay. For a
small working example, [run eight offline repairs](../sdk/python/README.md#repair-a-local-fixture-offline).
It uses a different workload.

## Builds and workload

- **Host.** One 12-logical-CPU, 32 GiB arm64 Mac running macOS 27.0,
  Python 3.12.16 and Git 2.54.0 on 27 December 2026. Each configuration
  ran once, serially, with seed 1. Host load varied between runs.
- **Builds.** Both paths through the SDK used the Python client from
  [`d9b36ed`](https://github.com/yorkiemakoto/hocket/tree/d9b36ed3cba13399e192acb524c06190207cb011/sdk/python).
  The baseline daemon used that revision. The candidate added only the
  [#39 worktree changes](https://github.com/yorkiemakoto/hocket/pull/39)
  to it. [#40](https://github.com/yorkiemakoto/hocket/pull/40) carries
  the same patch onto a later base. The measured SDK predates the
  [#36 client queues](https://github.com/yorkiemakoto/hocket/pull/36).
- **Work.** The driver staggered each interval's repairs across its
  first 400 ms. Each session kept its own edit history. One task read
  code and reproduced a Python boundary error. A second applied the
  scripted fix in a fresh worktree. An independent process checked
  hidden cases, other files and state. The final audit checked cleanup.
  The short jobs ran `git rev-parse --verify HEAD` in separate worktrees.
- **Model.** Each client allowed 16 concurrent simulated waits between
  tasks using [recorded intervals](deepseek-intervals.jsonl). Replies
  were fixed. No live model was called. These runs used neither the
  daemon's mock wait nor the [1,024-repair queue](repair-w4.md).
- **Clock.** The headline timer starts at scheduled arrival, before
  any client delay, and includes checkout and cleanup. The CSV also
  measures from actual receipt. Both use nearest-rank p95 over successful
  jobs. Six Git jobs arrived from 50 to 300 ms. Another 19 arrived every
  400 ms starting at 2.55 seconds. Each group's p95 is its maximum at
  these sample sizes.

## Check the numbers offline

The [six-pair candidate timings](repair-64.csv) contain only job IDs
and microsecond offsets from the start of the arrival window. Repair
IDs encode the session and turn. Git IDs run from `g0` through `g24`.
From the repository root, use Python 3 to recalculate the headline
latencies and backlog without launching a workload.

```sh
python3 - <<'PY'
import csv, math

with open("docs/repair-64.csv") as f:
    jobs = [(r["job"], int(r["due_us"]), int(r["done_us"]))
            for r in csv.DictReader(f)]

assert len(jobs) == len({job for job, _, _ in jobs}) == 281

def p95(prefix, start, end):
    times = sorted((done - due) / 1000 for job, due, done in jobs
                   if job.startswith(prefix) and start <= due < end)
    return times[math.ceil(0.95 * len(times)) - 1]

print(p95("s", 0, 10_000_000), p95("g", 0, 2_500_000), p95("g", 2_500_000, 10_000_000))
for t in range(2_500_000, 10_000_001, 2_500_000):
    sessions = {job.split("-")[0] for job, _, done in jobs
                if job.startswith("s") and t - 2_500_000 <= done < t}
    print(t / 1_000_000, sum(due < t <= done for _, due, done in jobs), len(sessions))
PY
```

Expect **1484.403**, **138.868** and **122.795** ms, then four rows
with unfinished counts **0, 1, 0, 0** and **64** sessions each.
The extract supports timing checks only. The original local driver,
full process logs and per-repair audit records are outside this repo.

## What the cost estimate covers

At 64 sessions, the candidate used 16.610, 11.700 and 10.790 machine
seconds with two, four and six pairs. That clock includes setup, waits,
the 25 Git jobs, failures, drain, audit and teardown. CPU seconds
accumulate across processes and are reported separately.

Assume a Mac that costs USD 1,200, depreciated over 36 months, plus
USD 6 a month for power and 730 hours per month. Divide the hourly
rate by 3,600, then multiply by `wall_s / repairs_approved`. For example,
the six-pair candidate cost per 10,000 repairs is
`(1200 / 36 + 6) / 730 / 3600 × 10.789944 / 256 × 10000` in USD.

| 64 sessions | Permits | Machine ms per verified repair | USD per 10,000 | Met all targets |
|---|---:|---:|---:|---|
| Hocket with #39 | 2 | 64.88 | 0.00971 | No |
| Hocket with #39 | 4 | 45.70 | 0.00684 | No |
| Hocket with #39 | 6 | 42.15 | 0.00631 | Yes |
| Hocket at `d9b36ed` | 6 | 66.28 | 0.00992 | No |
| asyncio, narrow lock | 6 | 92.88 | 0.01390 | No |
| asyncio, full lock | 6 | Cleanup failed | Unavailable | No |

Machine time per repair spreads the whole run over all verified repairs.
Individual repairs can take longer because their work overlaps. Moving
from two to six pairs reduced wall time but increased aggregate CPU time
from 29.18 to 35.54 seconds. The full-lock run failed cleanup and has
no eligible denominator.

These are illustrative host costs. Model spend was zero during replay.
Real model fees, cloud bills and performance at a common sustained
service level remain unmeasured.
