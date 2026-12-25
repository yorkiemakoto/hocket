# Comparison

`hocket-bench --only compare` puts Hocket next to the other ways of running
agent code. Hocket is a task kernel, not a code sandbox: it runs commands with
the privileges of the daemon user on the host filesystem, so these rows compare
start latency, agent-run latency, suspend cost and density, not containment.

## Measured on this host

| Option | New workspace | Ten commands | Suspend + resume | Per waiting worker |
| --- | --- | --- | --- | --- |
| OSS Monty 1.7.0, pool open, back to back | 0.04 ms | 1.6 ms | 0.09 ms | 1 worker, 6.3 MiB RSS |
| OSS Monty 1.7.0, pool idle 1 s | 0.52 ms | 1.6 ms | 0.09 ms | 1 worker, 6.3 MiB RSS |
| Hocket, plain workspace | 3.0 ms | 20 ms | 0.1 µs | 1 worktree dir, RSS in noise |
| OSS Monty 1.7.0, new pool | 3.5 ms | 1.6 ms | 0.09 ms | 1 worker, 6.3 MiB RSS |
| Hocket, gix worktree | 5.9 ms | 23 ms | 0.1 µs | 1 worktree dir, RSS in noise |
| WASI, wasmtime 48.0.0, CPython 3.15.3 on WASI | 11.4 ms | 115 ms | n/a | none: 1 instance per command |
| `python3` subprocess, no isolation | 16.2 ms | 162 ms (10 x p50) | n/a | 1 process |
| podman 6.2.1 (`nginx:alpine`) | 156 ms | 857 ms | not measured | 1 container per sandbox |
| Pyodide 0.28.2 on Node v26.13.1 | 581 ms | 2.5 ms | n/a | 1 Node process, 200 MiB RSS |

A Hocket workspace is one task with a single trivial command, and ten commands is
one task that keeps its workspace. Hocket's rows now land in the same tier as
Monty's new pool row: both pay for one process spawn, and Hocket adds a worktree
and persisted output on top. The container row is `podman run --rm <image>
/bin/true` plus ten `podman exec` calls against a running container, on an
applehv VM: the same shape as Monty's Docker row, and it lands in the same range
(156 ms here against their 195 ms).

Rows are ordered by new-workspace latency, cheapest first. The competitor rows
follow Monty's definitions, so they can be read against the published table
below: new workspace is one fresh sandbox plus one trivial command, and ten
commands is ten commands against a sandbox that already exists. Hocket's own ten
commands includes creating its workspace, so it is not the same shape. Their
resident figures are whole-process RSS, shared pages included, which is not
comparable with Hocket's process delta.

How the competitor rows were measured:

- **OSS Monty** (all three rows): `pool.checkout()` plus `feed_run('1 + 1')`; the
  idle row sleeps one second before each checkout and the new pool row creates
  `Monty()` first; ten commands is ten `feed_run` calls on one session; suspend
  plus resume is `session.dump()` plus `load_session()` on a fresh session
  (0.05 ms dump + 0.05 ms restore, 1024 B state).
- **WASI / wasmtime**: `python.wasm` precompiled to `.cwasm`, then one instance
  per command: deserialize 1.0 ms, instantiate 0.1 ms, run 10.4 ms, teardown
  31.7 ms (not counted).
- **Pyodide**: one child process per new sandbox, timed from spawn to exit, which
  loads Pyodide and evaluates `1 + 1`; ten commands is ten evaluations with a
  fresh dict per evaluation. Monty's published row drives Pyodide under Deno
  through `mcp-run-python`, which is a heavier harness.

`scripts/bench-tools.sh` installs everything those three rows need; without it
the suite reports what it could not measure instead of guessing.

## Published by others

Monty's own comparison page, measured 2026-09-03 on an Apple M3 Max unless a row
says otherwise:

| Option | New sandbox | Agent run | Combined |
| --- | --- | --- | --- |
| OSS Monty, pool already open | 0.8 ms | 0.4 ms | 1.2 ms |
| OSS Monty, new pool | 5 ms | 0.4 ms | 5 ms |
| Agent Sandboxes (Logfire), pre-warmed pool | 24 ms | 125 ms | 150 ms |
| WASI / wasmtime, precompiled CPython | 16 ms | 180 ms | 200 ms |
| Docker, running container, `docker exec` | 195 ms | 700 ms | 900 ms |
| Sandboxing service, existing Daytona sandbox | 1500 ms | 400 ms | 1900 ms |
| Pyodide, running Deno sandbox | 2700 ms | 35 ms | 2700 ms |

OSS Monty, WASI / wasmtime and Pyodide are measured on this host as well. The
numbers differ because the versions, the harness and the hardware differ.

Hosted sandbox cold starts, median from the create call to the first command
result over 1,200 starts per provider, measured by Lizard, a competing vendor:
E2B 264 ms, Daytona v0 819 ms, Modal 929 ms, Lizard 228 ms.

## What each option isolates and what it costs

| Option | Isolation boundary | Filesystem and network | Pause and resume | Cost of a waiting worker |
| --- | --- | --- | --- | --- |
| OSS Monty | interpreter sandbox in a worker subprocess | none unless passed in | interpreter dump, kilobytes | about 2 MB per worker |
| Agent Sandboxes (Logfire) | the same sandbox, hosted | hosted volumes | interpreter dump, kilobytes | 20 MiB memory cap per session |
| Docker | kernel namespaces and cgroups, escapes exist | bind mounts, volumes, network policies | CRIU, experimental | one container per sandbox |
| WASI / wasmtime | WebAssembly plus WASI capabilities | preopened directories only | none | one module instance per command |
| Pyodide | browser WASM, not built for server isolation | virtual filesystem | none | one JavaScript runtime process |
| Sandboxing service (Daytona, E2B, Modal) | container or microVM run by the provider | upload and download over the API | microVM memory image, hundreds of MB and ms | provider fleet, billed per execution or compute |
| YOLO Python | none | full host access | none | one process |
| Hocket | none by default, cgroup skeleton only | full host filesystem and network | none: leases are dropped, the worktree stays on disk | one worktree directory and a few KiB of process state |

Read this as a trade, not a ranking. Hocket and YOLO Python are the only rows
that do not contain the code they run, and they are the only rows that start in
about one process spawn. Everything that isolates pays for it in start latency,
in memory per waiting worker, or in both.

## Sources

- Pydantic Monty, [Comparison to Alternatives](https://github.com/pydantic/monty/blob/main/docs/alternatives.md): the vendor's own numbers and methodology.
- Lizard, [Sandbox Cold Start Benchmark: E2B, Daytona, Modal](https://lizard.build/blog/e2b-vs-daytona-vs-modal): measured by a competing vendor, raw CSV published.
- Agentic AI Wiki, [E2B vs Daytona vs Modal vs Northflank](https://menuagentic.com/blogs/e2b-vs-daytona-vs-modal-vs-northflank-sandboxes): burst creation of 0.67 s to 5.06 s, and what the meter does while nothing executes.

All accessed 2026-12-25. Only the first table was measured by this project; the
rest is quoted, on other hardware, with each source's own definitions.

The suite behind the Hocket rows is described in [Benchmarks](benchmarks.md).

Back to the [README](../README.md).
