# Hocket

[![CI status on main](https://github.com/yorkiemakoto/hocket/actions/workflows/ci.yml/badge.svg?branch=main)](https://github.com/yorkiemakoto/hocket/actions/workflows/ci.yml)
[![Python SDK status on main](https://github.com/yorkiemakoto/hocket/actions/workflows/sdk-python.yml/badge.svg?branch=main)](https://github.com/yorkiemakoto/hocket/actions/workflows/sdk-python.yml)
[![Web SDK status on main](https://github.com/yorkiemakoto/hocket/actions/workflows/sdk-web.yml/badge.svg?branch=main)](https://github.com/yorkiemakoto/hocket/actions/workflows/sdk-web.yml)
[![Apache License 2.0](https://img.shields.io/badge/license-Apache%202.0-23607e)](LICENSE)

**Hocket runs tasks for trusted coding agents on one host.** It queues
shell commands, limits how many run at once and keeps logs after cleanup.
Each task gets its own Git worktree by default. Submit work from the CLI,
Python, a browser or HTTP.

[Website](https://yorkiemakoto.github.io/hocket/) · [Quickstart](#quickstart) · [Python](sdk/python/README.md) · [Web](sdk/web/README.md) · [HTTP API](docs/reference.md#http-api) · [CLI](docs/reference.md#cli) · [Session results](#short-git-checks-under-load) · [Compare runtimes](docs/comparison.md)

**Can a short Git check finish while agents are busy?** In a
[10-second offline replay](docs/repair-sessions.md) on one Mac, a
[candidate build](docs/repair-sessions.md#builds-and-workload) completed
**256 repairs across 64 simulated sessions** and **25 short Git checks**.
All 64 sessions finished a repair in every 2.5-second interval.
With six CPU and six I/O slots, steady Git checks finished in **123 ms
at p95**. Model answers and waits were replayed.

## Quickstart

> **Keep `hocketd` on loopback in one trust domain.** Anyone with access
> can run commands as the daemon user. There is no authentication, sandbox
> or enforced CPU or memory limit. See [operating limits](docs/limitations.md).

To run two tasks with one CPU slot and one I/O slot on Linux or macOS,
you need stable Rust with Cargo, a C compiler for bundled SQLite, Git, curl
and jq. No model credentials are needed.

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

## How it works

![The CLI and SDKs submit tasks and check status. Hocket runs commands in a Git worktree and optionally waits on a mock stream. Fetch logs over HTTP or through either SDK.](docs/images/architecture.svg)

*One daemon owns the scheduler. [Follow a task](docs/architecture.md)
from admission to cleanup.*

A running task holds one CPU slot and one I/O slot. A command that calls
a model holds both while it waits. To let other tasks run, split the work
into two submissions and wait for the model in your client. The quickstart
uses the daemon's built-in mock step to show the same slot handoff.

![A releases its CPU and I/O slots for a mock wait. B runs and finishes before A takes the slots back for cleanup.](docs/images/slot-reuse.svg)

- **Commands** start with a [minimal environment](docs/reference.md#command-environment)
  and a task-local `HOME`. Keep [worktrees and outputs](docs/reference.md#task-files)
  in separate directories.
- **Review across tasks.** [Persistent workspaces](docs/workspaces.md)
  let you save a fix, review its diff and test it after a restart.
  [Fork a revision](docs/workspaces.md#fork-a-retained-revision) to try
  two fixes independently. Both workspaces share a read-only base and
  release execution slots between tasks.
- **Restarts** discard in-memory history and retry keys by default.
  [`--database`](docs/reference.md#durable-tasks) retains them in SQLite.
  After a crash, Hocket requeues only unstarted tasks whose deadlines have
  not passed. Check interrupted work for external effects before retrying.

## How it compares

### Short Git checks under load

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
| Size execution slots and monitor backlog | [Tuning guide](docs/repair-sessions.md#choose-a-slot-count) · [Metrics](docs/reference.md#metrics) |
| Watch or cancel a task in the browser | [Web example](sdk/web/README.md#run-the-browser-example) |
| Check a commit from an async script | [Install and run the Python example](sdk/python/README.md) |
| Submit over HTTP or integrate a tool | [curl walkthrough](docs/reference.md#submit-and-follow-a-task) · [OpenAPI](openapi.json) · [MCP](docs/reference.md#mcp) |
| Operate a local daemon | [Flags](docs/reference.md#daemon-flags) · [Metrics](docs/reference.md#metrics) · [Recovery](docs/reference.md#durable-tasks) · [Limitations](docs/limitations.md) |
| Work on Hocket | [Architecture](docs/architecture.md) · [Contributing](CONTRIBUTING.md) |

## License

[Apache-2.0](LICENSE)
