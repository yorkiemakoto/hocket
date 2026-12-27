# Hocket

[![CI status on main](https://github.com/yorkiemakoto/hocket/actions/workflows/ci.yml/badge.svg?branch=main)](https://github.com/yorkiemakoto/hocket/actions/workflows/ci.yml)
[![Python SDK status on main](https://github.com/yorkiemakoto/hocket/actions/workflows/sdk-python.yml/badge.svg?branch=main)](https://github.com/yorkiemakoto/hocket/actions/workflows/sdk-python.yml)
[![Web SDK status on main](https://github.com/yorkiemakoto/hocket/actions/workflows/sdk-web.yml/badge.svg?branch=main)](https://github.com/yorkiemakoto/hocket/actions/workflows/sdk-web.yml)
[![Apache License 2.0](https://img.shields.io/badge/license-Apache%202.0-23607e)](LICENSE)

**A single-host execution kernel for trusted coding agents.** Run repository
checks in separate Git worktrees, follow each task and read its logs after
the checkout is gone.

[Quickstart](#quickstart) · [HTTP API](docs/reference.md#http-api) · [CLI](docs/reference.md#cli) · [Web SDK](sdk/web/README.md) · [Python SDK](sdk/python/README.md) · [Benchmarks](docs/benchmarks.md) · [Compare runtimes](#one-command-across-runtimes)

Commands hold one CPU slot and one I/O slot, even when they call a model.
After the commands finish, Hocket can simulate a model wait. During this
step the task keeps its worktree, releases both slots and uses a separate
stream quota per provider.

![Illustration of one CPU and I/O pair passing from A to B during A’s mock model wait, then back to A for cleanup.](docs/images/slot-reuse.svg)

*One CPU slot and one I/O slot. Task B can finish while A waits for the
mock model.*

## Quickstart

> **Keep `hocketd` on loopback in one trust domain.** Anyone with access
> can run commands as the daemon user. There is no authentication, sandbox
> or enforced CPU or memory limit. See [operating limits](docs/limitations.md).

To try the example above on Linux or macOS, you need stable Rust with
Cargo, a C compiler for bundled SQLite, Git, curl and jq. No model
credentials are needed.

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

## How it works

![The CLI and SDKs submit tasks and check status. Hocket runs commands in a Git worktree and optionally waits on a mock stream. Fetch logs over HTTP or through either SDK.](docs/images/architecture.svg)

*One daemon owns the scheduler. [Follow a task](docs/architecture.md)
from admission to cleanup.*

- **Commands** start with a [minimal environment](docs/reference.md#command-environment)
  and a task-local `HOME`. Keep [worktrees and outputs](docs/reference.md#task-files)
  in separate directories.
- **Restarts** discard in-memory history and retry keys by default.
  [`--database`](docs/reference.md#durable-tasks) retains them in SQLite.
  After a crash, Hocket requeues only unstarted tasks whose deadlines have
  not passed. Check interrupted work for external effects before retrying.

## How it compares

### Waiting for a model

In one synthetic batch of 32 tasks, releasing slots let all 32 waits
overlap. The batch finished in **207 ms**. Holding slots took **3274 ms**.

![Batch wall time in milliseconds, mock wait versus a sleep command. For 8 tasks, 205 versus 819. For 32 tasks, 207 versus 3274.](docs/images/wait-batches.svg)

*[One GitHub Actions run](https://github.com/yorkiemakoto/hocket/actions/runs/51965956543)
with two CPU and two I/O slots, a 200 ms wait per task and enough streams
for every task. Release uses the mock model. Hold runs `sleep` and includes
process overhead. Timings apply to this workload only.*

[Measurements and reproduction](docs/benchmarks.md)

[In the original offline 1,024-repair comparison](docs/repair-replay.md)
the fixed pool, Python 3.9.6 asyncio and Hocket all missed the one-second
busy Git p95 target. The asyncio warm-up selected between two subprocess launchers.

[With the same opt-in client queue on all three paths](docs/repair-fair.md),
planned-to-completion p95 was **448 ms** for fixed workers, **97 ms** for
asyncio and **95 ms** for Hocket. The batch and periodic checks came from
separate simulated producers. Submission 1,025 received the second permit.
All 60 timed checks in the smaller merged-source control took over a
second. The daemon's default scheduling is unchanged.

[With four producers each submitting bulk and one-off work](docs/repair-scale.md),
the shared [Python client queue](sdk/python/README.md#rotate-through-calls-from-the-same-producer)
rotated between calls. At **10,000 repairs**, busy Git p95 was **447 ms**
on asyncio and **496 ms** on Hocket. Maximum first waits for repairs
were **462 s** and **506 s**. Fixed workers measured **3,273 ms** in one
limited window, with 8,849 repairs still queued. These offline replay
timings include the client queue. The SDK example uses a different transport.

[Run the installed SDK repair example](sdk/python/README.md#repair-a-local-fixture-offline)
to check a failing test, replay a bounded answer, apply a fix in a
private directory and export a tested patch. In the
[1,024-repair SDK study](docs/repair-client.md), the default Git backend
missed the target at **1,174 ms** and a later run stopped on a worktree
failure. With the explicit `plain` backend and optional `CallQueue`,
busy Git p95 fell from **435 to 101 ms**. Native asyncio measured
**98 ms** with the same queue. The 10,000-repair numbers above used
the earlier benchmark driver.

[The paired Git worktree follow-up](docs/repair-paired.md) combined the
installed SDK with a separately built daemon. In one four-source CallQueue
round, busy Git p95 was **1,488 ms** on SDK auto and **359 ms** on native
asyncio with Git CLI worktrees. A later single-source Git CLI control
stopped with an error in cell 10 of 36. No group completed three rounds.
[Separate 128-repair diagnostics](docs/repair-diagnosis.md) found that
the temporary fixture’s Git identity affected auto fallback. They also
recorded a concurrent Git CLI failure and tested a per-fixture gate.

[Four matched 1,024-repair blocks](docs/repair-identity.md) kept that
gate on native asyncio and used the installed SDK with the separate
daemon build. Without a Git committer, scheduled busy Git p95 was
**2,163 ms** on SDK auto and **495 ms** on asyncio. With a synthetic
identity local to the fixture it was **96 ms** and **430 ms**. The SDK
missed the one-second target in every anonymous block. This is a
fixture configuration effect with different Git lock scopes.

[A fresh four-block runtime comparison](docs/repair-w4.md) held the
installed SDK and shared four-source CallQueue fixed. Without a fixture
committer, busy Git p95 from planned arrival to verified completion was
**2,269 ms** on the original #37 build, **98 ms** on #39 and **469 ms**
on native asyncio with guarded Git CLI worktrees. Both #39 and asyncio
finished 640/640 timed requests under one second. On #39 some repairs
still waited **52 s** to start. These are separate release builds on a
local replay with different Git lock scopes and transport costs.

### One command across runtimes

On the same runner, a Hocket task took **7.1 ms** at p50 with a gix
worktree and **3.1 ms** without Git. Both include setup, running `true`,
capturing output and cleanup.

![Setup plus one command, p50 in milliseconds. Hocket gix 7.1, plain 3.1, python3 10.0. OSS Monty open pool 0.12, idle 0.47, new 1.7. Podman 116, Pyodide 1379, WASI 26.9.](docs/images/runtime-start.svg)

*OSS Monty took 0.12 ms with an open pool and 1.7 ms with a new one.
The other timers include starting a Python process, a Podman container,
a Node process for Pyodide or a precompiled WASI instance. Isolation
differs. [See timing boundaries and ten-command results](docs/comparison.md#measured-on-this-host).*

## Documentation

| I want to… | Start here |
| --- | --- |
| Watch or cancel a task in the browser | [Web example](sdk/web/README.md#run-the-browser-example) |
| Check a commit from an async script | [Install and run the Python example](sdk/python/README.md) |
| Submit over HTTP or integrate a tool | [curl walkthrough](docs/reference.md#submit-and-follow-a-task) · [OpenAPI](openapi.json) · [MCP](docs/reference.md#mcp) |
| Operate a local daemon | [Flags](docs/reference.md#daemon-flags) · [Metrics](docs/reference.md#metrics) · [Recovery](docs/reference.md#durable-tasks) · [Limitations](docs/limitations.md) |
| Work on Hocket | [Architecture](docs/architecture.md) · [Contributing](CONTRIBUTING.md) |

## License

[Apache-2.0](LICENSE)
