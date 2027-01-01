# Hocket

[![CI status on main](https://github.com/yorkiemakoto/hocket/actions/workflows/ci.yml/badge.svg?branch=main)](https://github.com/yorkiemakoto/hocket/actions/workflows/ci.yml)
[![DSH plugin status on main](https://github.com/yorkiemakoto/hocket/actions/workflows/dsh.yml/badge.svg?branch=main)](https://github.com/yorkiemakoto/hocket/actions/workflows/dsh.yml)
[![Python SDK status on main](https://github.com/yorkiemakoto/hocket/actions/workflows/sdk-python.yml/badge.svg?branch=main)](https://github.com/yorkiemakoto/hocket/actions/workflows/sdk-python.yml)
[![Web SDK status on main](https://github.com/yorkiemakoto/hocket/actions/workflows/sdk-web.yml/badge.svg?branch=main)](https://github.com/yorkiemakoto/hocket/actions/workflows/sdk-web.yml)
[![Apache License 2.0](https://img.shields.io/badge/license-Apache%202.0-23607e)](LICENSE)

**Hocket runs tasks for trusted coding agents on one host.** Keep several
fixes for review without keeping a full checkout for each one. The Rust
daemon gives each task a private directory, limits concurrent work and
keeps the logs after cleanup.

[Website](https://yorkiemakoto.github.io/hocket/) · [Quickstart](#quickstart) · [DSH plugin](#deepseek-harness-plugin) · [Workspace Merge](#workspace-merge) · [Fork](#fork-a-reviewed-fix) · [Python](sdk/python/README.md) · [Web](sdk/web/README.md) · [HTTP API](docs/reference.md#http-api) · [CLI](docs/reference.md#cli) · [Benchmarks](#how-it-compares)

## Hocket workspaces vs. Git worktrees

**16 idle Hocket workspaces used less space than 4 Git worktrees** in
each of four repositories on one Mac. A Git worktree keeps its files
ready to edit. A [persistent workspace](docs/workspaces.md#try-it-locally)
keeps a saved revision and checks out its files when a task needs them.

![Idle MiB after verification, 4 Git worktrees vs 16 Hocket workspaces. VS Code 555.7 vs 213.5, Kubernetes 1,221.3 vs 491.7, Django 244.4 vs 225.9, Tokio 1,132.8 vs 230.1.](docs/images/workspace-storage.svg)

At **32 copies on each side**, Hocket used **82.0–97.3% less** space
at rest and **70.3–97.0% less** with four checkouts in use. These are
`du -sk` readings on APFS. Shared blocks can count more than once.
Checkout takes time again on each task. For Django, the final test result
arrived in 33.6 seconds with Hocket and 23.3 seconds with Git.

[Explore 1–32 workspaces](https://yorkiemakoto.github.io/hocket/git-worktree/) · [Compare timings](#workspace-storage-and-latency) · [Method and data](docs/comparison.md#workspace-storage)

## Try it locally

[Install Hocket](docs/install.md) with Homebrew on macOS or Linux.
Homebrew downloads both binaries for your machine. The demo runs offline
with Git and `du`. It starts no server and needs no model key.

```sh
brew tap yorkiemakoto/hocket https://github.com/yorkiemakoto/hocket.git
brew install yorkiemakoto/hocket/hocket
hocket demo
```

The demo creates a sample Git repository. To compare four copies of your
own trusted repository's committed `HEAD`, run this at its root.

```sh
hocket demo --repo . --copies 4
```

Hocket saves a different edit in each workspace, reopens it to
verify the change and measures idle space against Git worktrees. All copies
live in a temporary directory. Allow room for the full checkouts.

From this checkout, run `cargo run --locked -p hocket-cli -- demo`.
See also [release archives and checksums](docs/install.md#release-archives).

Ordinary tasks use a fresh Git worktree by default.
To save and revisit edits, [run the workspace example](docs/workspaces.md#try-it-locally)
without a model key. Or start two fixes in [DeepSeek Harness](#deepseek-harness-plugin)
and [test one with your latest changes](#workspace-merge). You can also
[share a snapshot between Codex and DSH in Orca](docs/mcp-trials.md).

## Quickstart

> **Keep `hocketd` on loopback in one trust domain.** Anyone with access
> can run commands as the daemon user. Enable [bearer authentication,
> repository restrictions and command limits](docs/reference.md#daemon-access)
> as needed. They are optional and provide [no sandbox](docs/limitations.md).

To run two tasks with one CPU slot and one I/O slot, you need Git, curl
and jq. If you installed the binaries, skip the Cargo build and use
`hocketd` and `hocket` in place of the `./target/debug/` paths below.
Building from source also requires Rust 1.95 or later with Cargo and a
C compiler for bundled SQLite. No model credentials are needed.

**Terminal 1** — build from source and leave the daemon running.

```sh
git clone https://github.com/yorkiemakoto/hocket.git
cd hocket
cargo build --locked -p hocketd -p hocket-cli
umask 077
RUST_LOG=info ./target/debug/hocketd --cpu-slots 1 --io-slots 1
```

**Terminal 2** — once you see `hocketd listening`, open the same `hocket`
directory. Paste the block together so you can inspect A during its wait.

```sh
base=http://127.0.0.1:8787
id=$(./target/debug/hocket submit --repo . --command 'echo hello from A' \
  --llm-wait-ms 5000 | jq -er .id)
./target/debug/hocket submit --repo . --command 'echo hello from B' --wait
./target/debug/hocket status "$id" | jq '.status | {state, leases}'
curl -fsS "$base/v1/tasks/$id/logs/stdout"
```

B skips the mock step by default (`--llm-wait-ms 0`). It should print
`"state": "completed"` while A still shows `suspended_llm`, `cpu: false`,
`io: false` and one `mock` stream. A's log ends with `hello from A`.
If both finished, increase the wait and try again.

After five seconds, run `./target/debug/hocket status "$id"` again to see
A complete. Stop the daemon with Ctrl-C.

[Try a repair in Python](sdk/python/README.md#repair-a-local-fixture-offline)
to see a failing check, a replayed response and a verified patch. This
eight-repair example runs locally without a benchmark archive.

## DeepSeek Harness plugin

[Install from source](plugins/dsh/README.md#install-from-source) · [简体中文](plugins/dsh/README.zh-CN.md) · [Try the queue example](https://yorkiemakoto.github.io/hocket/dsh/#project)

A full queue still accepts jobs. Compare a one-line fix with a refactor
in the same DSH conversation, each in its own workspace.

> **Commands run outside the DSH sandbox** as the daemon user. Use a trusted
> host and review the proposed code and test command before each approval.
> The plugin can send code excerpts to your model in up to two additional
> requests. Your provider may charge for them.

Stop the quickstart daemon and [enable workspaces](https://yorkiemakoto.github.io/hocket/dsh/#install).
Run `dsh web` at your project's Git root with workspace writes and approval
prompts enabled. Start two trials from one snapshot of the tracked files,
including unstaged edits.

```text
/hocket start minimal refactor
```

Ask the agent to work in those trials.

> Read `queue_limit.py` with `hocket_run` in `minimal`. Use `hocket_parallel`
> to fix the boundary check in `minimal` and extract a helper in `refactor`.
> Run `python3 -m unittest` on both. Leave my checkout alone.

Both approaches run in parallel by default. With [`strategy: "adaptive"`](plugins/dsh/README.md#stop-when-one-fix-passes)
and excerpts from just one file, DSH tries the first approach and skips
the second if the check passes. A failed check can trigger the alternative.
[Compare the two strategies on 20 issues](https://yorkiemakoto.github.io/hocket/dsh/#strategy).

Run `/hocket diff minimal` and `/hocket diff refactor` separately in DSH.
If your checkout is unchanged, review the patch and run the full
`/hocket apply` line printed by the diff you choose. If you kept editing,
merge first.

## Workspace Merge

Suppose you added a test locally while `minimal` fixed the queue. Hocket
uses the starting snapshot as the common ancestor for a three-way merge.
The daemon needs Git 2.38+. Stage any new test file so Git tracks it,
then run this in DSH.

```text
/hocket merge minimal checked
```

![From the same tracked snapshot, you add a test and the agent fixes the queue in minimal. A clean merge creates checked with both edits. The checkout and minimal stay intact.](docs/images/workspace-merge.svg)

The new trial `checked` contains both edits. Its diff shows only the fix
because your checkout already has the test. On conflict, Hocket lists the
affected paths, keeps both inputs intact and creates no merged trial.

1. Ask DSH to run `hocket_run` on `checked` with `verify=true` and
   `command="python3 -m unittest"`. Approve the check and confirm the new
   test ran. Earlier tests on `minimal` cannot verify the combined files.
2. After the check passes, run `/hocket diff checked` yourself. Inspect the
   patch. To accept it, run the printed `/hocket apply checked REVISION`
   command with the exact revision ID. Your Git index stays intact.
3. Check `git diff` and `git status`. Once finished, remove the session's
   trials with `/hocket drop all`.

If HEAD or tracked files changed again, apply stops. Merge under a fresh
name and repeat verification and review before applying.

[Walk through a conflict](https://yorkiemakoto.github.io/hocket/workspaces/#conflicts) · [Merge via HTTP or Python](docs/workspaces.md#merge-a-fork) · [Run locally without a model key](https://yorkiemakoto.github.io/hocket/workspaces/#python)

## Fork a reviewed fix

Suppose a reviewer approved revision `r1` and the original agent has already
saved `r2`. A test can still read `r1`. To try another fix, fork `r1` and
save in the child. The original workspace stays at `r2`.

![The parent advances from the reviewed r1 to r2. A fork of r1 starts a separate history with the same files at f0, then saves f1. Both use one read-only base.](docs/images/workspace-fork.svg)

With the [Python SDK](sdk/python/README.md) and a
[workspace-enabled daemon](docs/workspaces.md#try-it-locally), keep the
revision ID from the completed save alongside the review.

```python
reviewed = task["workspace"]["saved"]["revision"]
patch = await client.get_workspace_diff(parent_id, reviewed)
# After review, use the same ID even if the parent has moved.
child = await client.fork_workspace(parent_id, reviewed)
```

Use `child["id"]` and `child["head"]` for the next task. A fork shares the
read-only Git base and keeps a private history. The next command gets its
own checkout. Forks preserve files only, so your client keeps the conversation.

Hocket [shares identical Git objects across commits](docs/workspaces.md#cross-commit-storage).
Compatible builds can also [reuse verified compiler files](docs/workspaces.md#shared-build-cache).
Keep running `cargo build` as usual. Each task writes to a private directory.

Forking a reviewed edit in the 13,244-file Go repository took
[9.41 ms median on Linux ext4](docs/workspaces.md#fork-cost-on-linux)
over 20 calls, before checkout.

[Run the complete example](docs/workspaces.md#try-it-locally) · [Choose a revision](docs/workspaces.md#fork-a-retained-revision) · [Merge a fork](docs/workspaces.md#merge-a-fork) · [Upgrade an existing store](docs/workspaces.md#upgrades-and-recovery)

## How it works

![The CLI and SDKs submit tasks and check status. Hocket runs commands in a Git worktree and optionally waits on a mock stream. Fetch logs over HTTP or through either SDK.](docs/images/architecture.svg)

*One daemon owns the scheduler. [Follow a task](docs/architecture.md)
from admission to cleanup.*

A command holds one CPU slot and one I/O slot. A command that calls
a model holds both while it waits. To let other tasks run, split the work
into two submissions and wait for the model in your client. The quickstart
uses the daemon's built-in mock step to show the same slot handoff.

![A releases its CPU and I/O slots for a mock wait. B runs and finishes before A takes the slots back to resume.](docs/images/slot-reuse.svg)

- **Commands** start with a [minimal environment](docs/reference.md#command-environment)
  and a task-local `HOME`. Keep [worktrees and outputs](docs/reference.md#task-files)
  in separate directories.
- **Overload** returns `429` at 4,096 unfinished tasks by default.
  [Set admission, disk and retention limits](docs/reference.md#task-limits-and-retention)
  for your host. Ordinary tasks release both slots before deleting their checkout.
- **Restarts** discard in-memory history and retry keys by default.
  [`--database`](docs/reference.md#durable-tasks) retains them in SQLite.
  After a crash, Hocket requeues only unstarted tasks whose deadlines have
  not passed. Check interrupted work for external effects before retrying.

## How it compares

### Workspace storage and latency

Each side started fresh, made 32 distinct one-line edits and ran a check
or build for each edit, up to four tasks at a time. Times start at creation.
The last column includes cleanup and removal of all 32 workspaces.

| Repository | Idle MiB, Git / Hocket | Results back, Git / Hocket | Including removal, Git / Hocket |
| --- | ---: | ---: | ---: |
| VS Code | 4,445.5 / 222.9 | 24.7 / 24.9 s | 41.7 / 30.4 s |
| Kubernetes | 9,379.5 / 497.3 | 70.0 / 72.9 s | 126.3 / 88.8 s |
| Django | 1,927.6 / 346.7 | 23.3 / 33.6 s | 38.0 / 35.7 s |
| Tokio | 9,065.0 / 240.9 | 75.0 / 60.0 s | 80.3 / 60.6 s |

Use **Results back** if you plan to keep working. Only Tokio
returned results sooner with Hocket, with five compiler cache restores.
All four batches took longer with Hocket at a count of one, including
removal. [See the full comparison, retry and limits](docs/comparison.md#workspace-storage)
or [download the 40 batch summaries](docs/workspace-storage.csv).

### Saving a fix across tasks

Two sessions edited a small Python file in a full Go 1.23.4 checkout.
Each fix had to pass a test in a fresh task. The client either saved the
file and sent it back or asked Hocket to retain a revision.

| Linux runner | Client ms/fix | Workspace ms/fix | Change |
| --- | ---: | ---: | ---: |
| [ext4](https://github.com/yorkiemakoto/hocket/actions/runs/52589050792) | 509.7 | 367.6 | −27.87% |
| [OverlayFS](https://github.com/yorkiemakoto/hocket/actions/runs/52589060008) | 1,098.4 | 1,023.2 | −6.85% |

Times are means over 40 verified fixes per path and include startup, import
and shutdown. Compare within a row. The runners differed and neither workload
compiled Go or called a model.

In a separate comparison with the previous build on OverlayFS, checkout
p95 fell 22.2% while disk sync p95 rose 47.1%.
[See the latency chart, trade-offs and data](docs/comparison.md#saving-fixes-across-tasks).

### Short Git checks under load

In a ten-second Mac replay, 64 simulated sessions completed **256 repairs**
and **25 Git checks** with six slot pairs. Steady Git p95 was **123 ms**.
Each simulated session tried to fix a small Python boundary error every
2.5 seconds. A separate stream of short Git jobs used the same execution
slots. Each task needs a CPU and an I/O slot together. With two pairs the
candidate ended the arrival window with 119 jobs unfinished. With six,
**no jobs remained at 10 seconds**.

![64-session replay on the candidate build. With 2, 4 and 6 slot pairs, steady Git p95 was 2579, 1264 and 123 ms. Unfinished jobs at 10 seconds fell from 119 to 23 to zero.](docs/images/repair-sessions.svg)

*Each bar represents one run on a Mac with the [#39 worktree change](https://github.com/yorkiemakoto/hocket/pull/39).
The timer includes queueing, checkout, checking HEAD and cleanup.
Host load varied. [See the build, cost assumptions and failures](docs/repair-sessions.md)
or [compare with asyncio and Git CLI](docs/comparison.md#concurrent-repairs).*

A [separate 1,024-repair replay](docs/repair-w4.md) measured **98 ms**
busy Git p95 on the #39 build. Some repairs waited **52 seconds** to
start. Check both short-job latency and progress on longer work when
choosing limits.

### Waiting for a model

With two CPU and two I/O slots, 32 tasks finished in **207 ms** when
their 200 ms mock waits could overlap. Running `sleep` inside commands
held the slots and took **3,274 ms** including process overhead.
[See the synthetic batch results and reproduction steps](docs/benchmarks.md#waiting-for-a-model).
The separate [0.2 µs median](docs/benchmarks.md#other-scenarios) covers
only uncontended lease operations. It excludes scheduling, model latency
and task execution.

### One command across runtimes

On [one Ubuntu runner](https://github.com/yorkiemakoto/hocket/actions/runs/51965956543),
a Hocket task took **7.1 ms** at p50 with a gix worktree and **3.1 ms**
with a plain directory. Both include setup, running `true`, capturing
output and cleanup.

![Setup plus one command, p50 in milliseconds. Hocket gix 7.1, plain 3.1, python3 10.0. OSS Monty open pool 0.12, idle 0.47, new 1.7. Podman 116, Pyodide 1379, WASI 26.9.](docs/images/runtime-start.svg)

*OSS Monty took 0.12 ms with an open pool and 1.7 ms with a new one.
The other timers include starting a Python process, a Podman container,
a Node process for Pyodide or a precompiled WASI instance. Isolation
differs. [See timing boundaries and ten-command results](docs/comparison.md#measured-on-this-host).*

## Documentation

| I want to… | Start here |
| --- | --- |
| Try two fixes in DeepSeek Harness | [DSH plugin](plugins/dsh/README.md) · [简体中文](plugins/dsh/README.zh-CN.md) · [Parallel and adaptive trials](https://yorkiemakoto.github.io/hocket/dsh/#strategy) |
| Give two agents the same uncommitted files | [MCP trials in Orca](docs/mcp-trials.md) · [Two-client test](tests/mcp_trials.py) |
| Bring a fix into a checkout I kept editing | [Workspace Merge](https://yorkiemakoto.github.io/hocket/workspaces/) · [DSH commands](plugins/dsh/README.md#merge-with-your-latest-edits) · [Flask case study](https://yorkiemakoto.github.io/hocket/workspaces/#flask) |
| Save, test or fork a reviewed change | [Workspace guide](docs/workspaces.md) · [Python example](sdk/python/examples/workspace.py) · [Storage limits](docs/workspaces.md#storage-limits) |
| Size execution slots and monitor backlog | [Tuning guide](docs/repair-sessions.md#choose-a-slot-count) · [Metrics](docs/reference.md#metrics) |
| Watch or cancel a task in the browser | [Web example](sdk/web/README.md#run-the-browser-example) |
| Check a commit from an async script | [Install and run the Python example](sdk/python/README.md) |
| Submit over HTTP or integrate a tool | [curl walkthrough](docs/reference.md#submit-and-follow-a-task) · [OpenAPI](openapi.json) · [MCP](docs/reference.md#mcp) |
| Operate a local daemon | [Flags](docs/reference.md#daemon-flags) · [Metrics](docs/reference.md#metrics) · [Recovery](docs/reference.md#durable-tasks) · [Limitations](docs/limitations.md) |
| Work on Hocket | [Architecture](docs/architecture.md) · [Contributing](CONTRIBUTING.md) |

## License

[Apache-2.0](LICENSE)
