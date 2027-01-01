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
| `sdk/` | [Web client and browser example](sdk/web/README.md) and [Python client and agent script](sdk/python/README.md) |
| `plugins/dsh/` | [DeepSeek Harness bundle](plugins/dsh/README.md) for local workspace trials |
| `scripts/` | `bench-tools.sh` and the three measurement drivers behind [Comparison](docs/comparison.md) |
| `openapi.json` | the OpenAPI 3.1 contract the daemon serves at `/openapi.json` |
| `site/` | [Website](#website) templates, local assets and static build |
| `docs/` | the documents linked from the [README](README.md) |
| `.github/workflows/` | the workflows described in [CI](#ci) |

## Build and run

Building requires Rust 1.95 or later (edition 2021), a C compiler for
bundled SQLite and `git` on `PATH`. CI checks all targets and features
with the locked dependency graph on Rust 1.95.0. Use current stable Rust
for formatting, Clippy and tests.

```bash
cargo build --workspace --locked
```

The [quickstart](README.md#quickstart) uses curl and jq to inspect two tasks
sharing one CPU and one I/O slot.

## Release packages

[Release packages](.github/workflows/release.yml) builds `hocket` and
`hocketd` natively on macOS and Linux for ARM64 and x86-64. CLI and packaging
pull requests and manual runs produce a downloadable `hocket-release`
artifact. They have read-only repository access. Each runner extracts its
archive outside the checkout and runs both version checks and `hocket demo`.
The assembly job checks the complete set and tests the generated Homebrew
formula against the local archive on Apple Silicon.

For a local package, build with `cargo build --release --locked -p hocket-cli -p hocketd`
and run `python3 scripts/release.py package --target "$(rustc -vV | sed -n 's/^host: //p')"`.
To regenerate the release metadata, place all four native archives in `dist/`
and run `python3 scripts/release.py assemble` from the same commit.

1. Review a dry run on the intended commit. Confirm the version of both
   packages in the workspace and the locked dependency graph.
2. When ready to publish, push a stable `vMAJOR.MINOR.PATCH` tag matching
   that version. Only a tag push can publish the checked archives,
   `SHA256SUMS` and `hocket.rb`. The release job requires contents write
   access and an existing tag. Never replace a published tag.
3. To promote the stable tap, download `hocket.rb` from that release,
   compare its four digests with `SHA256SUMS` and submit the file as
   `Formula/hocket.rb` in a follow-up PR. Use the published checksums,
   since rebuilding can change the archive. The workflow never writes
   directly to `main`. After merging, test the [stable install](docs/install.md#homebrew)
   from a fresh tap and check the version of both executables.

## Testing

```bash
cargo fmt --all --check
cargo clippy --all-targets --locked -- -D warnings
cargo clippy --all-targets --locked --all-features -- -D warnings
git --version
cargo build --locked -p hocketd -p hocket-cli
python3 tests/mcp_trials.py
cargo test --all --locked
cargo test --workspace --all-features --locked
cargo doc --workspace --all-features --no-deps --locked
```

CI runs these checks on Linux for pull requests and pushes to `main`.
The all-feature tests check how the cgroup backend handles a missing mount
and exercise the cgroup v2 file protocol in a temporary directory. Testing
real process tracking requires a writable cgroup v2 hierarchy on Linux.
The backend [does not enforce resource limits](docs/limitations.md).
The `http-llm` test checks for an `Unsupported` error. It contacts no provider.

The integration tests live in `tests/`.

| Test | Asserts |
| --- | --- |
| `durable_tasks` | Unix process tests for SQLite restart, crash recovery, concurrent HTTP and MCP retries, exclusive ownership and failed writes. This target belongs to `hocketd` for access to its binary |
| `task_lifecycle` | shutdown, cancellation of running processes, deadlines, worktree cleanup, HTTP rejection and terminal SSE events |
| `suspend_releases_cpu_slot` | `cpu_used == 0` and one LLM stream while `SuspendedLlm`; `cpu_used > 0` after resume |
| `llm_quota_queue` | `max_streams = 2` with three tasks: the third queues, then enters after one release |
| `llm_step_leases` | a hanging client times out and frees the stream, a client error frees every lease, no lease is held while `llm.txt` is written, and no snapshot disagrees with its lease summary |
| `deepseek_workflow` | two commands exchange checked data through a loopback provider, a second task runs during the wait, and faults stop the continuation. The [single paid request](docs/deepseek.md#optional-paid-tests) is feature-gated and ignored |
| `deepseek_scale` | checks paired loopback requests, spend limits and overlap accounting. The [timer benchmark](docs/deepseek.md#offline-results) and [opt-in paid pair](docs/deepseek.md#one-paid-pair) are ignored by default |
| `worktree_isolation` | gix and git CLI validate Git sources, isolate task files, recover stale registrations, preserve locks and replacement checkouts, and roll back failed adds before fallback |
| `command_output_persisted` | output is readable through `/v1/tasks/{id}/logs/{stdout,stderr}` and missing logs return a 404 problem |
| `singleflight_dedup` | two tasks with the same (command, cwd) execute once, hits increase |
| `metrics_exposes_suspended_count` | `/metrics` reports `suspended_tasks > 0` |
| `http_api` | v1 submission validation, query/list, problem details, concurrent retries, idempotency replay/conflict, OpenAPI and metrics |
| `api_v1` | list pagination/filtering, SSE events, cancel of a suspended task releases leases |
| `mcp_api` | MCP disabled by default; enabled endpoint handles initialize, tools/list, tools/call and errors |
| `mcp_trials.py` | Two independent MCP sessions, overlapping checks, tracked edits during execution, restart and interactive approval. Requires Python 3, Git 2.38+ and the default-feature binaries |
| `smoke` | the core state machine is reachable and rejects illegal transitions |

Tests that initialize real repositories skip their Git checks when the
`git` binary is unavailable. CI checks for Git on `PATH` before running
either suite. Tests use local processes and temporary directories. The
suite needs no network access or elevated privileges.

## Documentation checks

```sh
(
  set -e
  for file in README.md CONTRIBUTING.md docs/*.md sdk/*/README.md plugins/*/README.md; do
    python3 scripts/check_readme_links.py "$file"
  done
)
```

Check headings in other files when linking to a section. The link checker
verifies the file and checks fragments within the current document.

The [diagrams](docs/images/) are standalone SVGs. Edit the text and shapes
directly. For a new [benchmark run](docs/benchmarks.md#reproduce), update
the source link, workload, tables, image descriptions and alt text together.
Use the scale in each SVG comment to check bar widths and dot positions
against the corresponding table. The [runtime charts](docs/comparison.md#measured-on-this-host)
use a logarithmic axis. Check the rendered pages at desktop and phone
widths on light and dark backgrounds.

## Website

From the repository root, build and preview the [Hocket website](https://yorkiemakoto.github.io/hocket/)
with Python 3.9 or newer. The build uses the standard library.

```sh
python3 site/build.py
python3 -m http.server 8000 --bind 127.0.0.1 --directory _site
```

Open [the local preview](http://127.0.0.1:8000/) and check the affected pages at
desktop and phone widths. Edit the HTML in `site/` and shared files under
`site/assets/`. The Geist Latin variable font comes from
[`@fontsource-variable/geist` 6.0.1](https://www.npmjs.com/package/@fontsource-variable/geist/v/6.0.1)
under the [SIL Open Font License](site/assets/geist-license.txt).
The roman and italic Libre Caslon Text faces come from
[`@fontsource/libre-caslon-text` 6.0.0](https://www.npmjs.com/package/@fontsource/libre-caslon-text/v/6.0.0)
under the [same license](site/assets/caslon-license.txt).

Keep the benchmark text, [replay](docs/repair-sessions.md) and
[workspace](docs/comparison.md#workspace-storage) sources, timing CSVs and
`site/llms.txt` aligned. The build reads the run summaries, checks links
and writes HTML, structured data and a sitemap to the ignored `_site/`.
After updating the workspace measurements, run `python3 site/storage.py`
to regenerate the README chart and check the claims against the new CSV.
The canonical project URL lives in `site/build.py`. Use GitHub Actions as
the repository's Pages source. Only the generated site is uploaded.
Each push to `main` starts a build. The deployment job checks the current
branch tip to skip superseded builds. To retry, dispatch Pages on `main`.

## CI

All workflows in `.github/workflows/` also support manual runs.

| Workflow | Automatic triggers | What it runs |
| --- | --- | --- |
| `ci.yml` | push to `main`, pull requests | MSRV check, rustfmt, Clippy and workspace tests (default and all features), and Rust docs (all features). See [Testing](#testing) |
| `pages.yml` | pull requests, push to `main`, manual on `main` | build and check the [website](#website), deploy from `main` only |
| `benchmark.yml` | weekly | `hocket-bench` with available competitor toolchains, with the report saved as a step summary and an artifact |
| `audit.yml` | push to `main`, pull requests, weekly | `cargo audit` against the RustSec advisory database |
| `checks.yml` | push to `main`, pull requests | `shellcheck` on `scripts/bench-tools.sh`, Python and Node syntax checks, and `scripts/check_readme_links.py` on the Markdown docs |
| `sdk-python.yml` | matching paths on push to `main` and pull requests | build and install the local wheel, test the Python SDK and agent example against `hocketd`, and check README links |
| `sdk-web.yml` | matching paths on push to `main` and pull requests | Web SDK unit tests, TypeScript checks, integration tests against `hocketd` and the browser example |
| `dsh.yml` | matching paths on push to `main` and pull requests | [DSH plugin tests](plugins/dsh/README.md#test-locally), including a temporary DSH profile and local daemon |

Benchmarks never gate a change: a slow machine, or a toolchain that fails to
download, changes the numbers rather than the exit code.

## Guidelines

Run the checks in [Testing](#testing) before opening a pull request. [CI](#ci)
runs them again, plus `cargo audit` and the script and doc checks. Keep OS side
effects behind the existing traits so tests stay hermetic, and prefer a small
focused change over a refactor. New behaviour comes with a test: a unit test in
`hocket-core` for kernel logic, an integration test in `tests/` for anything that
crosses the scheduler or the HTTP surface.
