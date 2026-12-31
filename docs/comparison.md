# Comparison

[Workspace storage](#workspace-storage) · [Saved revisions](#saving-fixes-across-tasks) · [Concurrent repairs](#concurrent-repairs) · [Single-command startup](#measured-on-this-host) · [Waiting for a model](benchmarks.md#waiting-for-a-model)

Choose the trust boundary first. Hocket executes host commands with
the daemon user's privileges. A separate checkout protects
against accidental edits to another checkout, but a command can still
access files and the network as that user.

## Workspace storage

How much space does it take to keep several fixes available for review?
A linked Git worktree shares the object store with the source repository
and keeps a full working directory. A Hocket workspace shares a read-only
base and stores saved revisions. Each task gets a private checkout that
Hocket removes after use. A later task pays to materialize the files again.

In all four repositories, 16 idle Hocket workspaces used less space than
four idle Git worktrees. The closest pair was Django at 225.9 vs 244.4 MiB.
These are measured batch sizes. The comparison says nothing about how many
agents can run at once.

![Idle space in MiB after verification. Four Git worktrees vs sixteen Hocket workspaces. VS Code 555.7 vs 213.5, Kubernetes 1,221.3 vs 491.7, Django 244.4 vs 225.9, Tokio 1,132.8 vs 230.1.](images/workspace-storage.svg)

### Equal numbers of workspaces

Both sides started in fresh directories. Each cell shows **Git / Hocket**
for the same repository and count. With one copy, Git took less space
in three repositories and less time through removal in all four.
At 4, 8, 16 and 32 copies, Hocket took less idle space in every pair.

| 32 copies | Idle MiB | Four active MiB | Results back (s) | Temp cleanup done (s) | All removed (s) |
| --- | ---: | ---: | ---: | ---: | ---: |
| VS Code | 4,445.5 / 222.9 | 4,445.5 / 776.5 | 24.7 / 24.9 | 24.7 / 29.5 | 41.7 / 30.4 |
| Kubernetes | 9,379.5 / 497.3 | 9,379.5 / 1,661.7 | 70.0 / 72.9 | 70.0 / 85.9 | 126.3 / 88.8 |
| Django | 1,927.6 / 346.7 | 1,927.6 / 572.9 | 23.3 / 33.6 | 23.3 / 34.6 | 38.0 / 35.7 |
| Tokio | 9,065.0 / 240.9 | 9,065.0 / 269.5 | 75.0 / 60.0 | 75.0 / 60.2 | 80.3 / 60.6 |

- **Idle** includes retained revisions, logs, metadata and local build
  outputs after verification and task cleanup. Git retains its worktrees.
  **Four active** adds a separate probe holding four checkouts open for
  reads. This snapshot cannot measure peak build space.
- **Results back** starts at batch creation and ends when the final
  verification returns. **Temp cleanup done** adds any remaining wait for
  private checkouts to disappear and the daemon to acknowledge cleanup.
  **All removed** then adds serial removal of all workspaces or worktrees.
  Task history, output and tool caches may remain (see `remaining_mib`).
- The intervals exclude external measurements, patch checks, the read
  probe and daemon startup and shutdown. For a workflow that keeps its
  worktrees, compare time to results. Django took **44.1% longer** with
  Hocket before removal. Git then spent 14.7 s removing the trees while
  Hocket spent 1.1 s deleting the workspaces.

[Explore all five sizes](https://yorkiemakoto.github.io/hocket/git-worktree/) ·
[40 completed batch summaries](workspace-storage.csv) ·
[Try persistent workspaces locally](workspaces.md#try-it-locally)

### Workload and limits

One 12-core Apple M6 Mac with 32 GiB RAM, macOS 27, APFS and Git 2.54.0
ran [fd618a4](https://github.com/yorkiemakoto/hocket/commit/fd618a499fffce1cf5f7baa39776c0308f3e7dd0)
from [#59](https://github.com/yorkiemakoto/hocket/pull/59). It has the same
file tree as [275c4af](https://github.com/yorkiemakoto/hocket/commit/275c4af67ee51cddb111f4d9cca40289f28db293).

| Pinned source | File changed in every copy | Check per copy |
| --- | --- | --- |
| [VS Code 1.100.0](https://github.com/microsoft/vscode/tree/19e0f9e681ecb8e5c09d8784acaa601316ca4571) | `src/vs/base/common/strings.ts` | 45 Strings tests with Node 26.13.1, tsx and Mocha |
| [Kubernetes v1.32.0](https://github.com/kubernetes/kubernetes/tree/70d3cc986aa8221cd1dfb1121852688902d3bf53) | `pkg/util/slice/slice.go` | Go 1.23.4, `go test -count=1 ./pkg/util/slice` |
| [Django 4.2.20](https://github.com/django/django/tree/35c58a7924aa07e87e925f6eea978c278f143f36) | `django/utils/text.py` | 16 tests in `utils_tests.test_text` with Python 3.9 |
| [Tokio 1.48.0](https://github.com/tokio-rs/tokio/tree/556820ff84030b37e74e11b86b7733f5795770ea) | `tokio/src/task/yield_now.rs` | Rust 1.100.0, offline `cargo build` without sccache |

1. For each repository and size, alternate which side runs first. Create
   all copies serially with `git worktree add --detach` or import the
   commit once and fork the first Hocket workspace for each additional copy.
2. Use up to four concurrent tasks. Add a distinct one-line declaration
   to each copy. Save the Hocket edits, wait for cleanup and check the
   patches. Run each check in the existing Git tree or a new checkout of
   the saved Hocket revision. The 20 completed pairs covered 244 matched
   edits and 488 checks or builds. No model calls or full test suites.
3. Measure allocated file space with `du -sk`, converting KiB to MiB.
   Include Git worktree administrative files or the Hocket store, database,
   logs and caches. Exclude the common input clone, preinstalled tools,
   external dependencies and measurement files. APFS may count shared
   blocks more than once. These readings cannot predict physical bytes freed.

Both sides preserved five tracked links in Kubernetes and four in Django.
The edit tasks and extra read probes checked the link text and resolved
targets 585 times per side. [Trees with links](workspaces.md#tracked-symbolic-links)
skip Hocket compiler reuse. Tokio recorded five compiler restores at
32 copies, reducing Cargo compilation events from 1,184 to 1,024.

One completed pair per size and repository limits timing conclusions.
Host load and filesystem caches varied. On the first single-copy VS Code
attempt, Hocket still detected a process group after command exit and
stopped verification. Both sides reran unchanged in fresh directories.
The CSV excludes the interrupted pair and retry time. It contains batch
summaries only. The driver and per-task logs are outside this repository.

### Check the storage figures offline

From the repository root, use Python 3 to calculate both comparisons.
`G` means Git and `H` means Hocket. `batch_result_s`, `through_s` and
`total_s` correspond to the three cumulative time columns above.

```python
import csv

with open("docs/workspace-storage.csv", newline="") as f:
    rows = list(csv.DictReader(f))
data = {(r["repo"], int(r["n"]), r["arm"]): r for r in rows}
assert len(data) == len(rows) == 40
for repo in sorted({r["repo"] for r in rows}):
    assert float(data[repo, 16, "H"]["idle_mib"]) < float(data[repo, 4, "G"]["idle_mib"])
    for column in ("idle_mib", "active_mib", "batch_result_s", "total_s"):
        git, hocket = (float(data[repo, 32, arm][column]) for arm in "GH")
        print(repo, column, f"{git:.1f} / {hocket:.1f}", f"{hocket/git - 1:+.1%}")
```

## Saving fixes across tasks

Should the client carry a patch into the next task, or should the daemon
keep a revision? Both paths below use Hocket. The client path writes the
edited file, calls `fsync` and sends its contents to the next checkout.
The workspace path saves a revision and retrieves its diff. A separate
task verifies each fix in a fresh checkout.

Two sessions shared one CPU slot and one I/O slot. They edited a small
Python file in a full Go 1.23.4 tree. The driver interleaved both builds
and both paths. Each path ran 40 verified fixes per build. Times include
startup, preparation and cleanup through daemon exit. The percentage
compares a workspace to the client **on the same build**.

| Runner | Build | Client ms/fix | Workspace ms/fix | Relative time |
| --- | --- | ---: | ---: | ---: |
| [ext4](https://github.com/yorkiemakoto/hocket/actions/runs/52589050792) | Previous main · `fafbebd` | 518.8 | 532.0 | +2.53% |
| ext4 | PR #47 · `5809d60` | 509.7 | 367.6 | −27.87% |
| [OverlayFS](https://github.com/yorkiemakoto/hocket/actions/runs/52589060008) | Before checkout update · `e232d35` | 1,098.4 | 1,059.8 | −3.51% |
| OverlayFS | PR #47 · `5809d60` | 1,098.4 | 1,023.2 | −6.85% |

The ext4 job measures the whole [Workspace Fork PR](https://github.com/yorkiemakoto/hocket/pull/47).
The OverlayFS job isolates its last change on a different runner. Each
host met the +5% target in [both blocks](workspaces.md#go-source-tree)
on `5809d60`. The runs exclude model calls and Go compilation. Use the
[separate fork timings](workspaces.md#fork-cost-on-linux) to estimate the
cost of branching from a reviewed version.

### Where the time went on OverlayFS

The next comparison holds the workspace path fixed and changes the
daemon build. Writers split the checkout into smaller batches using
cached file sizes. They also account for a cleanup helper finishing its
current subtree. Time per verified fix fell **3.46%**.

![OverlayFS p95 in ms, e232d35 to 5809d60. Writes 494.5 to 373.9, checkout 514.0 to 399.9, first read 1,108.0 to 1,035.0, exit to diff 300.0 to 266.6, removal 1,395.8 to 940.9, save 194.4 to 241.5, sync 119.9 to 176.4.](images/workspace-latency.svg)

*First read includes queueing. Diff ready spans command exit through
retrieval. Sync is part of saving. Directory removal can overlap later
tasks. Each row has its own p95, so the rows cannot be added.*

- **Checkout improved at the tail.** Write p95 fell in both blocks, while
  the median barely changed (307.2 to 305.9 ms). Median time to first
  read rose from 680.3 to 694.0 ms. Both builds peaked at two pending
  removals and drained at shutdown.
- **The slowest saves are still a risk.** Sync p95 rose from 126.2 to
  178.9 ms in the first block and fell from 38.9 to 32.8 ms in the second.
  The three longest syncs on the new build all occurred in leg 3. The
  number of edits waiting over 1 ms for a maintenance permit fell from
  three to zero. The data gives no direct measure of device contention.

[Check the numbers offline](workspaces.md#check-the-linux-results-offline)
· [Timing data](workspace-linux.jsonl)
· [Repeat the OverlayFS run](workspaces.md#run-on-overlayfs)

## Concurrent repairs

How many jobs are still waiting or running when submissions stop?
One Mac replayed four turns for each of 64 simulated sessions. Each run
scheduled 256 repairs and 25 short Git checks over ten seconds. All
paths used six execution permits and 16 simulated model streams.

![Unfinished jobs at 2.5, 5, 7.5 and 10 seconds. The candidate had 0, 1, 0 and 0. Baseline Hocket had 46, 69, 82 and 122. Narrow-lock asyncio had 52, 69, 96 and 134.](images/session-backlog.svg)

*One run per path. The chart shows the three runs that passed cleanup.
The table includes the failed control. Backlog includes both kinds of jobs.*

| Path | Repairs complete by 10 s | Jobs left at 10 s | Drain | Steady Git p95 | Host busy |
|---|---:|---:|---:|---:|---:|
| Hocket with #39 | 256/256 | 0 | 0.001 s | 123 ms | 44.8% |
| Hocket at `d9b36ed` | 138/256 | 122 | 6.184 s | 2,503 ms | 63.6% |
| asyncio, narrow lock | 128/256 | 134 | 12.905 s | 2,725 ms | 70.5% |
| asyncio, full lock | Audit failed | 140 | 17.920 s | Unavailable | 69.3% |

The first three paths eventually passed every repair and Git check.
Only the candidate finished all four turns per session by the cutoff.
The full-lock control had 61 timeouts and one child exit with code 128.
Its worktree cleanup check failed, so the run earned no credit for
successful tasks. The private directory was removed and processes reaped.

**What differed.** The Python SDK paths included HTTP, task events and
result lookup. Both ran with the default `auto` backend in an environment
without a configured Git committer. The baseline logged 537 fallbacks
during worktree creation. The candidate logged none. A warning count
alone cannot identify the backend used for every successful checkout.

The asyncio paths used Git CLI directly. Both serialized removals.
The full lock covered each entire `git worktree add`. The narrow lock
could be released once registration was visible, allowing checkout to
overlap other work. Neither lock covered the repair command itself.

**How to interpret the gap.** The controls ran serially and overall
machine load varied. The narrow-lock control did better with four
permits, leaving 108 jobs at cutoff. With just eight sessions and two
permits, all four paths met the targets. These runs show where backlog
appeared in this workload. They cannot rank asyncio implementations or
establish a general speedup.

[Inspect the builds and timers](repair-sessions.md#builds-and-workload)
· [Check the candidate timings](repair-sessions.md#check-the-numbers-offline)
· [All 20 runs](repair-sessions.csv)

## Measured on this host

The following startup measurements use a separate Linux experiment.
Section 7 of [Benchmark 51965956543](https://github.com/yorkiemakoto/hocket/actions/runs/51965956543)
ran the following tools on the [same Ubuntu runner](benchmarks.md#reproduce) at
[`50f42da`](https://github.com/yorkiemakoto/hocket/blob/50f42da93dfe88230637317a42fd439bd118e1c0/crates/hocket-bench/src/main.rs#L1484-L1634).
Both charts show p50 times in milliseconds. Each tick to the right
represents ten times as long. The groups show what each timer includes.
These timings cannot tell you how strongly a runtime isolates code.

### Setup and one command

![Setup plus one command, p50 in milliseconds. Hocket gix 7.1, plain 3.1, python3 10.0. OSS Monty open pool 0.12, idle 0.47, new 1.7. Podman 116, Pyodide 1379, WASI 26.9.](images/runtime-start.svg)

*The report calls this “new workspace”. Hocket creates and removes a
workspace. Monty can reuse a pool. Podman uses a local image, Pyodide
loads into a new Node process and WASI starts from precompiled code.*

### Ten commands

![Ten-command p50 in milliseconds. Hocket gix 31 and plain 27 include a new task. Monty 0.67, Podman 1122 and Pyodide 7.8 reuse a session or container. WASI took 257 with ten instances. The python3 estimate is unplotted.](images/runtime-commands.svg)

*Each dot summarizes three rounds. Hocket provisions a workspace once
per round. Monty and Pyodide use an existing interpreter. Podman uses an
already running container. WASI starts a fresh instance for each command.*

### Reported values

| option | new workspace | ten commands | suspend + resume | per waiting worker |
| --- | --- | --- | --- | --- |
| OSS Monty 1.7.0, pool open, back to back | 0.12 ms | 0.67 ms | 0.09 ms | 1 worker, 18.6 MiB RSS |
| OSS Monty 1.7.0, pool idle 1 s | 0.47 ms | 0.67 ms | 0.09 ms | 1 worker, 18.6 MiB RSS |
| OSS Monty 1.7.0, new pool | 1.7 ms | 0.67 ms | 0.09 ms | 1 worker, 18.6 MiB RSS |
| Hocket, plain workspace | 3.1 ms | 27 ms | 0.2 µs | 1.4 KiB RSS, 1 worktree dir |
| Hocket, gix worktree | 7.1 ms | 31 ms | 0.2 µs | 1.4 KiB RSS, 1 worktree dir |
| python3 subprocess, no isolation | 10.0 ms | 100 ms (10 × p50) | N/A | 1 process |
| WASI, wasmtime 48.0.0, CPython 3.15.3 on WASI | 26.9 ms | 257 ms | N/A | none: 1 instance per command |
| podman 5.7.0 (alpine:latest) | 116 ms | 1122 ms | not measured | 1 container per sandbox |
| Pyodide 0.28.2 on Node v24.24.0 | 1379 ms | 7.8 ms | N/A | 1 Node process, 166 MiB RSS |

Timings are p50. The `python3` ten-command figure is an estimate.
`N/A` indicates a path without a suspend operation in this harness.
The suite did not time Podman suspension. All optional toolchains produced
rows in this run. If a tool is unavailable locally, treat its missing or
skipped result as unknown.

### What the timers include

The suite sorts each set of samples and takes the value at zero-based
index [`round((n - 1) × 0.5)`](https://github.com/yorkiemakoto/hocket/blob/50f42da93dfe88230637317a42fd439bd118e1c0/crates/hocket-bench/src/main.rs#L1208-L1219)
for p50. The counts below are for new workspaces.

- **Hocket** runs `true` once per task, 16 times per backend. The ten-command
  case runs `true` ten times in one task. Both use one CPU and one I/O slot.
  The clock runs from just before submission through observed completion,
  including setup, output capture and cleanup. The harness requests a
  0.2 ms sleep between completion checks.
  These are fresh measurements, separate from the 24-sample
  [worktree scenario](benchmarks.md#worktree-latency).
- **[Monty](../scripts/bench/monty_latency.py)** checks out a session,
  evaluates `1 + 1` and returns the session. It times 16 back-to-back
  checkouts after a warmup, three after one second idle and five new
  pools. The idle second falls outside the timer. The new-pool timer
  includes construction and ends before pool teardown. The ten commands
  share a session.
  All three rows reuse the same ten-command and suspend results.
- **Python** times `python3 -c 'print(1 + 1)'` from process launch through
  exit and output collection, 16 times after one warmup.
- **[WASI](../scripts/bench/wasi_latency.py)** uses precompiled CPython and
  a fresh instance per command, with ten samples. The timer includes
  deserialization, instantiation and execution. Teardown is excluded.
- **Podman** times ten `run --rm` invocations of `/bin/true` after one
  warmup. Each ten-command round sums ten `exec` calls. Both cases time
  the Podman CLI through exit and output collection.
- **[Pyodide](../scripts/bench/pyodide_latency.mjs)** times six Node child
  processes from spawn through loading, evaluation and exit. The ten
  evaluations use fresh globals in an already loaded runtime.

## What each option isolates and what it costs

Hocket worktrees separate files by task. They share the host's access
rights. A plain directory in the suite is a test backend without a Git
checkout. Read the [operating limits](limitations.md) before using either.

Hocket times 2,000 lease cycles without serializing a process or
interpreter. Its two rows share the same cycle measurement and the same
RSS estimate, taken from 256 parked tasks in plain directories. The
1.4 KiB figure divides the change in process RSS by 256. The independent
[footprint sample](benchmarks.md#other-scenarios) gave 2.9 KiB.

Monty times a session dump and restore across three rounds (1,024 bytes of
interpreter state). Monty and Pyodide report whole-process RSS, including
shared pages. The Hocket delta cannot be used to rank memory use against
those numbers. None of these timings measures the strength of an isolation
boundary.

## Reproduce the comparison

From the repository root, run the release build with the `compare` scenario.

```sh
cargo run -p hocket-bench --release --locked -- --only compare
```

For Monty, WASI and Pyodide, run [`scripts/bench-tools.sh`](../scripts/bench-tools.sh)
first. It installs the optional toolchains under `target/bench-tools/`.
Before extraction it checks each archive, including any reused download,
against [pinned SHA-256 values](../scripts/bench/archives.sha256). Pip
[checks wheel hashes](../scripts/bench/requirements.txt) for Monty,
Wasmtime and their dependencies. Already installed tools are reused.
Run `scripts/bench-tools.sh --force` to rebuild them from verified downloads.

When updating the pins, use the release asset digests for CPython and WASI
and the PyPI wheel digests for CPython 3.13 on macOS and glibc Linux
(arm64 and x86-64). Verify the Pyodide tarball against npm's
`dist.integrity` before recording its SHA-256.

Provide Node on `PATH` for Pyodide. `HOCKET_BENCH_TOOLS`,
`HOCKET_BENCH_SCRIPTS` and `HOCKET_BENCH_NODE` override the tool, driver
and Node paths. The harness looks for a local Podman or Docker image and
never pulls one. Set `HOCKET_BENCH_IMAGE` to select a local image.
The [workflow](../.github/workflows/benchmark.yml) prepared
`docker.io/library/alpine:latest` separately.

## Published by others

The report also quotes published sandbox measurements. Those use other
machines, runtime versions and definitions of startup. For example, a
hosted cold start can include a remote create request and the return of
the first command result. A local lease transition has neither cost.
The measured table above excludes these external numbers.

## Sources

- Pydantic Monty, [Comparison to Alternatives](https://github.com/pydantic/monty/blob/main/docs/alternatives.md), for interpreter, container and hosted sandbox methods.
- Lizard, [Sandbox Cold Start Benchmark](https://lizard.build/blog/e2b-vs-daytona-vs-modal), for a competing vendor's hosted measurements and raw CSV.
- Agentic AI Wiki, [E2B vs Daytona vs Modal vs Northflank](https://menuagentic.com/blogs/e2b-vs-daytona-vs-modal-vs-northflank-sandboxes), for burst creation and billing context.

Back to [Benchmarks](benchmarks.md) or the [README](../README.md).
