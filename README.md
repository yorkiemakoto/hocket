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

[Try the eight-repair SDK example](sdk/python/README.md#repair-a-local-fixture-offline)
to reproduce a failing check, replay a bounded answer and export a tested
patch offline. Development and tests need no benchmark archive.

[In four matched rounds of 1,024 repairs](docs/repair-w4.md), four producers
shared one optional Python `CallQueue`. Without a Git committer, busy Git
p95 from planned arrival to verified completion was **2,269 ms** on the
original #37 build, **98 ms** on the separate #39 candidate and
**469 ms** on guarded asyncio Git CLI. Some repairs still waited **52 s**
to start on #39. This single-host replay used different transports and
lock scopes. See the [earlier failures,
long waits and offline verification instructions](docs/repair-w4.md#historical-evidence).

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
