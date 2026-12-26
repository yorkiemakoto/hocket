# Contributing

Issues and pull requests are welcome. This page covers how the workspace is laid
out, how to build and test it, and what CI runs on a change.

## Project structure

| Path | Contents |
| --- | --- |
| `crates/hocket-core` | domain model, state machine, ledger, scheduler, worktree, exec, llm, singleflight, metrics, error |
| `crates/hocketd` | axum daemon (library plus binary) |
| `crates/hocket-cli` | the `hocket` binary |
| `crates/hocket-bench` | the benchmark suite behind [Benchmarks](docs/benchmarks.md) |
| `crates/hocket-tests` | harness package that owns the integration test targets |
| `tests/` | integration tests, wired into `hocket-tests` |
| `scripts/` | `bench-tools.sh` and the three measurement drivers behind [Comparison](docs/comparison.md) |
| `openapi.json` | the OpenAPI 3.1 contract the daemon serves at `/openapi.json` |
| `docs/` | the documents linked from the [README](README.md) |
| `.github/workflows/` | the four CI workflows described in [CI](#ci) |

## Build and run

Requirements: Rust stable (edition 2021; developed against 1.100) and `git` on
`PATH`.
```bash
cargo build --workspace
```
The [Quickstart](README.md#quickstart) starts a daemon, submits a task and
reads it back.

## Testing

```bash
cargo fmt --check
cargo clippy --all-targets -- -D warnings
cargo clippy --all-targets --all-features -- -D warnings
cargo test --all
```

CI runs the same four gates on every push and pull request, on Linux; see
[CI](#ci).

The integration tests live in `tests/`.

| Test | Asserts |
| --- | --- |
| `task_lifecycle` | shutdown, cancellation of running processes, deadlines, worktree cleanup, HTTP rejection and terminal SSE events |
| `suspend_releases_cpu_slot` | `cpu_used == 0` and one LLM stream while `SuspendedLlm`; `cpu_used > 0` after resume |
| `llm_quota_queue` | `max_streams = 2` with three tasks: the third queues, then enters after one release |
| `llm_step_leases` | a hanging client times out and frees the stream, a client error frees every lease, no lease is held while `llm.txt` is written, and no snapshot disagrees with its lease summary |
| `worktree_isolation` | gix and git CLI validate Git sources, isolate task files, recover stale registrations, preserve locks and replacement checkouts, and roll back failed adds before fallback |
| `command_output_persisted` | output is readable through `/v1/tasks/{id}/logs/{stdout,stderr}` and missing logs return a 404 problem |
| `singleflight_dedup` | two tasks with the same (command, cwd) execute once, hits increase |
| `metrics_exposes_suspended_count` | `/metrics` reports `suspended_tasks > 0` |
| `http_api` | v1 submission validation, query/list, problem details, concurrent retries, idempotency replay/conflict, OpenAPI and metrics |
| `api_v1` | list pagination/filtering, SSE events, cancel of a suspended task releases leases |
| `mcp_api` | MCP disabled by default; enabled endpoint handles initialize, tools/list, tools/call and errors |
| `smoke` | the core state machine is reachable and rejects illegal transitions |

Tests that initialize real repositories skip their Git checks when the
`git` binary is unavailable. Run with Git on `PATH` to exercise all three
Git backends. Tests use local processes and temporary directories. The
suite needs no network access or elevated privileges.

## CI

Four workflows live in `.github/workflows/`:

| Workflow | Trigger | What it runs |
| --- | --- | --- |
| `ci.yml` | push to `main`, pull requests | `cargo fmt --all --check`, `cargo clippy --all-targets` with and without `--all-features` under `-D warnings`, and `cargo test --all` on Linux |
| `benchmark.yml` | weekly, manual | `hocket-bench` with the competitor toolchains when they install; the report becomes a step summary and an artifact |
| `audit.yml` | push to `main`, pull requests, weekly | `cargo audit` against the RustSec advisory database |
| `checks.yml` | push to `main`, pull requests | `shellcheck` on `scripts/bench-tools.sh`, Python and Node syntax checks, and `scripts/check_readme_links.py` on the Markdown docs |

Benchmarks never gate a change: a slow machine, or a toolchain that fails to
download, changes the numbers rather than the exit code.

## Guidelines

Run the four gates in [Testing](#testing) before opening a pull request; [CI](#ci)
runs them again, plus `cargo audit` and the script and doc checks. Keep OS side
effects behind the existing traits so tests stay hermetic, and prefer a small
focused change over a refactor. New behaviour comes with a test: a unit test in
`hocket-core` for kernel logic, an integration test in `tests/` for anything that
crosses the scheduler or the HTTP surface.
