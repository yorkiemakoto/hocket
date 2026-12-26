# Repair scheduling under a burst of 1,024 workflows

**All three schedulers missed the one-second busy Git p95 target.** Each
completed 3,072 repairs and 483 Git checks across three matched rounds.
Hocket had a lower pooled p95 than Python 3.9.6 asyncio, but took longer in two
of the three rounds and had a higher paced-phase p95 in all three.
Only the asyncio subprocess launcher was selected by warm-up.
No Hocket probe finished in under a second. The workload
uses real local commands and deterministic offline model waits.

| Scheduler | Round 1 p95 | Round 2 p95 | Round 3 p95 | Pooled p95 | Under 1 s | Repairs/s |
|---|---:|---:|---:|---:|---:|---:|
| Fixed | 250.786 s | 251.888 s | 241.183 s | 251.073 s | 0/480 | 4.056 |
| asyncio 3.9.6 | 19.678 s | 35.641 s | 18.426 s | 34.562 s | 102/480 | 16.639 |
| Hocket | 31.801 s | 33.445 s | 19.855 s | 33.234 s | 0/480 | 18.192 |

Every scheduled probe arrived while repairs were outstanding. The three
position-1,025 checks per arm are separate. None finished in under a second.
Including those checks, asyncio had 102/483 under one second and both other
arms had 0/483. There were no idle probes, failures, timeouts, retries or
unfinished jobs. The sampled stream peaks were 2, 16 and 16 respectively.
All runs passed the export, lease and cleanup checks.

![Busy Git completion p95, subsecond success counts and repair throughput](repair-replay/busy.svg)

*Original FIFO replay on a shared host. Points pool 480 timed probes per arm.
Lines span three round p95s. All arms missed. Git 0 is separate.
Asyncio used Python 3.9.6 with one of two launchers chosen in warm-up.*

[Every round and metric](repair-replay/rounds.md) ·
[Raw records and exports](repair-replay/) ·
[Frozen protocol](../scripts/bench/repair/PROTOCOL.md) ·
[Source latency data](deepseek-intervals.jsonl)

## Quick start

The verifier uses Python 3.9+ and the standard library. From the repository root,
check the published run, including source data, stage coverage, replay delays,
exports, hashes, tables and charts. This costs no provider tokens.

```sh
python3 -B scripts/bench/repair/audit.py docs/repair-replay --check
python3 -B scripts/bench/repair/test_audit.py
```

To run the workload, use a Unix host with a private loopback interface, named
pipes, Python 3.9+, Git at `/usr/bin/git`, Rust and cached locked dependencies.
Use a checkout path with only letters, digits, slash, dot, underscore or hyphen.
The script builds a release daemon with Cargo's frozen mode. On a clean machine,
prepare the Cargo cache with `cargo fetch --locked` before going offline.
Choose a new directory on every run.

```sh
# Small execution check with 16 repairs per arm
scripts/bench/repair/bench.sh /tmp/repair-smoke

# Three serial matched rounds with six separate warm runs
scripts/bench/repair/bench.sh /tmp/repair-full --full
python3 -B scripts/bench/repair/audit.py /tmp/repair-full --check
```

Use a quiet machine, at least 1,200 open file descriptors for the full run,
and over 4 GiB free on the temporary volume. Allow up to 600 seconds **per arm**.
A workload or integrity error stops the run. Keep any `incomplete.json` separate.
A valid run can miss the performance target. The audit prints each decision
and exits nonzero for invalid evidence. Smoke runs have no performance gate.
No API key, model service or database is involved.

## What ran

The [measurement revision](https://github.com/yorkiemakoto/hocket/commit/f00e44b9c478b3ec216b68c2c6b635405860dd06)
froze the executable protocol before the full run. Hocket is the unmodified
release build from [0c7ae8a0](https://github.com/yorkiemakoto/hocket/commit/0c7ae8a0f3f1527fc58ee8dac30dc1bff55ad510).
This comparison includes three rounds on a single Apple M6 host with 12 logical
CPUs, 32 GiB RAM, macOS 27.0 arm64, Python 3.9.6, Apple Git 2.54.0 and
Rust 1.100.0. The measured daemon executable had SHA-256
`6a197b78c20e55b34c9d778c7ae7aefd02650a90fd4d7a134c5716de2194e1da`.
Local builds can differ. Arms ran one at a time, rotating which ran first. The host was
shared, with no CPU affinity or physical memory partition. Background activity
and process launch costs could change between arms. Three rounds show variation
and do not establish a general ranking.

Each driver creates the same [small Git repository](../scripts/bench/repair/fixture/)
at fixture commit `e3c4ceb37443ef7e7e76d4eaef21a3246ebc4bc5`. Every workflow runs
two real commands in separate disposable directories.

1. Read the actual fee function and run boundary and neighboring cases. Require
   exactly one failure. Save the source, failing input, expected and observed
   fees and a request to choose a strict or inclusive comparison.
2. Simulate a resource-limited wait. The common adapter compares the request
   with the expected fixture and writes a bounded literal JSON answer. The
   two cases alternate. Each arm receives identical data and requested delays
   by round and workflow ID.
3. Read the answer as bytes, match one of two exact literals and select a local
   edit. Rerun the three cases on the edited module and export the diff and test
   report before removing the directory. No model output is run or interpolated
   into commands, code or paths.

The timing source consists of 3,072 historical client flush-to-EOF intervals
from the 16-stream release runs at N=1,024 in [the earlier measurement](deepseek.md).
Each interval is used once per arm across the full rounds. Seeds 1–3 select
disjoint slices of a SHA-256 permutation. Preheating uses separate workloads
and permutations on seeds 101–103, drawing from the same latency population.
The original prompts were tiny arithmetic problems. This run uses timers and
two canned decisions. It measures scheduling and local command execution.
It cannot measure a coding agent's quality, network concurrency, token costs
or real model latency on these repair prompts.

## Boundaries and fairness

- **Fixed** runs two FIFO workers. Each keeps a CPU and I/O slot through the
  timer and continues directly into the fix. It can use two of the 16 streams.
- **asyncio** runs two workers on a ready queue, with a compute semaphore and
  a separate 16-stream semaphore. No compute slot is held while waiting for a
  stream or timer. After waiting, a coroutine reacquires compute to remove the
  old directory. It then enqueues the fix. Separate warm trials chose threaded
  Popen over native asyncio subprocesses by summed Git completion p95. Both
  Python arms used the selected launcher. The warm-up compared only those
  launchers on Python 3.9.6. It did not vary the queue or event loop.
- **Hocket** runs the stock daemon on loopback with two CPU and two I/O slots,
  two Tokio workers, the plain backend and 16 mock streams. The driver uses
  [v1 tasks, task events and metrics](reference.md#http-api). The scheduler
  runs the read command, releases compute during `llm_wait_ms`, invokes its
  mock provider, reacquires compute and cleans up. The harness supplies the
  fixture answer after terminal observation and submits the fix as a second
  task. Hocket's internal mock output is unused. Local HTTP,
  task bookkeeping, mock-output writes and SSE observation are included.
  The [executor](../crates/hocket-core/src/exec.rs) first attempts direct
  execution for these simple arguments. Shell fallbacks were unmeasured. Python
  invokes the same payload directly. This compares whole paths through these
  adapters and cannot isolate scheduler overhead.

Plain directories hold private copies of the files touched by each command.
Git probes read a shared committed index with optional locks disabled, and
compare the private copy to HEAD with real `git diff --quiet`. The harness checks
each exported patch and report and verifies a clean tracked fixture. Its
artifact directory outlives both stages. The archive keeps one copy of each
identical result per case. This exercises neither linked Git worktrees, hostile
code containment nor artifact retrieval after daemon restart.

## Probe schedule and interpretation

Git 0 is submitted immediately after the 1,024 reads, before yielding to
workers. Its common client position is 1,025. It has its own table. Another
160 probes use the same queue, ordinary command and cleanup path. Their
scheduled times are independent of completions. The burst has 40 probes
through 4 seconds. The paced phase has 120 more through 34 seconds. The
second phase is a steady **arrival rate** while the backlog changes.

The primary population uses planned arrival before the last repair terminal
in that arm. The target requires at least 100 busy probes per arm per round
and p95 strictly below one second every round and pooled. Measure elapsed
time from insertion in the common client FIFO to successful terminal
observation, including any wait for Hocket admission. Retain scheduled
arrival to submission lag and scheduled arrival to completion as separate
metrics. Count every failure or timeout against the one-second fraction and
reject incomplete comparisons. Use the one-based nearest rank
`ceil(p × n / 100)` over raw observations, including when pooling.

![Median probe latency at each planned arrival for all three arms](repair-replay/arrivals.svg)

*Each point is the median of three matched submit-to-finish times.
The panels have different scales. Asyncio used the warm-selected threaded
launcher on Python 3.9.6.*

## Where time went

1. **Waiting to start dominated.** Hocket's pooled start p95 was 33.197 s.
   The p95 from command entry to completion was 51.742 ms. Timed probes saw
   only 1.154 ms p95 arrival lag and 0.984 ms p95 submission-to-acknowledgement.
   Position 1,025 took 19.627–32.164 s to finish. With two execution slots,
   the initial 1,024 reads made even an early short command wait for many
   command launches. This archive lacks dispatch, lease acquisition, process
   launch and command exit markers. Pure queueing, startup, command execution
   and cleanup times cannot be recovered separately.
2. **The order of returning work mattered.** Hocket submitted its first
   fix within 450 ms in all three rounds. At the 24 s probe it had submitted
   1,009, 720 and 1,020 fixes. The first asyncio fix submissions came at
   23.152, 42.089 and 21.678 s. At that probe it had submitted 36, 0 and 102.
   On this Python 3.9.6 build, ready workers can immediately reacquire a
   semaphore before awakened cleanup coroutines run. The measured p95 delay
   from timer expiry to read completion was 36–84 s for asyncio. That defers
   fix submissions and lets many probes run ahead of them. The pattern could
   differ with another event loop or Python version.
3. **Pooling hides a reversal.** The median round p95 was 31.801 s on
   Hocket and 19.678 s on asyncio. Round 2 was particularly slow for asyncio
   with a 93.452 s batch against 47.117 and 44.055 s in the other rounds.
   Hocket batches took 57.885, 66.573 and 44.408 s. At the long end, 202
   Hocket repairs exceeded 60 s compared with 674 on asyncio. The shared
   host and different execution paths limit attribution. Pairing by probe ID,
   Hocket was faster for 0/160, 43/160 and 0/160 observations, all its wins
   coming from IDs 1–43 in round 2. In the paced phase, Hocket's three p95s
   were 31.866, 33.539 and 19.871 s versus 15.736, 32.055 and 14.466 s on
   asyncio (pooled 33.320 vs 29.510 s). The 480 probes share three backlogs.

**Next experiment.** Keep the existing FIFO comparison. Test the same bounded
admission policy on both releasing arms, alternating the oldest ready item
with a recent one while guaranteeing progress for older work. Apply it to
all jobs using arrival order alone. Measure cleanup reacquisition separately
and include a fair semaphore variant in the independent asyncio warm runs.
Preserve the open-loop arrivals and reject gains that strand long repairs.
Repeat on a quiet host before scaling up.

## Audit the raw rows

Each gzip file contains one JSON object. File names give the seed, arm and
launcher. A numbered seed from 101 to 103 denotes a warm run. In each file,
zip `keys` with each array in `rows` and `sample_keys` with each array in
`samples`. Times are microseconds since injection began unless marked otherwise.

| Field | Meaning |
|---|---|
| `kind`, `id` | Read and fix share one local workflow ID. Git has its own ID sequence. |
| `due`, `submit` | Planned arrival and actual driver submission. A fix becomes due at read completion. |
| `send`, `ack` | Daemon control POST start and acknowledgement. Both equal submit in Python. |
| `start`, `done` | Entry marker in the common command after interpreter startup, then driver observation of terminal cleanup. Git entry includes copying the file before exec. |
| `on`, `off`, `delay_ms` | Read-stage simulated stream observations and requested timer duration. Python stamps its timer. Hocket stamps lease snapshots on SSE receipt. Timing jitter can shift either boundary. |
| `export`, `ok` | Checked artifact case for each fix, plus stage success. `null` marks inapplicable fields. |
| `pending`, `active`, `queued` | Client waiting for POST, unfinished stages including queued, and server-admitted or Python ready work. The daemon metrics exclude pending POSTs. |
| `cpu`, `io`, `streams`, `stream_queue` | Sampled slot and simulated stream occupancy and stream waiters. |
| `rss_kib` | Driver plus daemon resident memory at the last resource check, excluding command processes. |

Long latency spans read submission through fix completion. Batch time includes
the last probe or repair to finish and excludes setup, final teardown and
archive generation. Throughput counts only successful repairs. Command timeout
is 10 seconds with no retries. The driver samples activity roughly every
200 ms and RSS and disk about every second. The stop guard is 512 MiB for
the sampled processes or 4 GiB free disk. Peaks are sampled lower bounds.
The terminal checks cover failed commands, missing entries, export mismatches,
remaining work directories, leases and temporary roots. The offline audit
verifies the recorded checks and deduplicated outputs. It cannot replay past
filesystem state.

## Smallest future live check

Keep the replay separate. A later authorized check could use one matched
triplet with one synthetic workflow in each arm, sequentially, one stream
and no retries. A host-side provider adapter would need to verify the exact
public fixture, validate the strict response before applying any edit, and
record real request boundaries and per-call usage. Limit the entire triplet
to three requests, at most 512 total billed input tokens per request including
framing and 32 output tokens each, with thinking disabled. That is at most
1,536 input and 96 output tokens if those caps are enforceable. Reserve the
full amount at verified upper rates, treating every input as a cache miss.

Require explicit approval to transmit this fixture, dedicated managed host
credentials, confirmed shared stream headroom and the existing cumulative
spend ledger before any call. Stop on missing limits, unknown usage, errors
or pressure. This is a proposed correctness check only. The current runner
has no live mode and makes no external model requests.
