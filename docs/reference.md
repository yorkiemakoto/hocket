# Reference

[HTTP API](#http-api) · [Command environment](#command-environment) ·
[MCP](#mcp) · [Metrics](#metrics) · [CLI](#cli) · [Durable tasks](#durable-tasks) · [Task limits](#task-limits-and-retention) · [Daemon flags](#daemon-flags)

## Submit and follow a task

With the [quickstart daemon](../README.md#quickstart) running, open a
shell in the checkout. This example uses jq to encode the repository path
and read the task ID. The repository must exist on the daemon host.

```sh
base=http://127.0.0.1:8787
curl -fsS "$base/v1/healthz" | jq .
spec=$(jq -n --arg repo "$PWD" '{
  repo: $repo, base_ref: "HEAD", commands: ["echo hello"],
  llm_provider: "mock", llm_wait_ms: 1000, keep_worktree: false
}')
id=$(curl -fsS "$base/v1/tasks" -H 'Content-Type: application/json' \
  -H 'Idempotency-Key: hello-1' -d "$spec" | jq -er .id)
curl -fsSN "$base/v1/tasks/$id/events"
curl -fsS "$base/v1/tasks/$id/logs/stdout"
curl -fsS "$base/v1/tasks/$id/logs/llm" -w '\n'
```

The server sends the current snapshot and then `task` events until the
task reaches `completed`, `failed` or `cancelled`. Lease changes can repeat
a state. Reconnecting starts from the current snapshot without replay.
On success the command log ends in `hello` and the model log begins with
`mock completion`. The same request with `hello-1` returns the same ID
while the key exists. Change the key to run a new task.

Find [task files](#task-files) on disk or [follow a task through the scheduler](architecture.md#task-lifecycle).
For typed clients, see the [Web SDK](../sdk/web/README.md) and [Python SDK](../sdk/python/README.md).

## HTTP API

[Try the curl walkthrough](#submit-and-follow-a-task) or read the v1
[OpenAPI 3.1 contract](../openapi.json), served at `GET /openapi.json`.

| Method | Path | Result |
| --- | --- | --- |
| `POST` | `/v1/tasks` | `202` with `Location` header and `{"id", "state"}`; `400` for an invalid spec; `409` on a key conflict, `429` at a task limit, `503` on disk pressure, shutdown or a storage failure |
| `GET` | `/v1/tasks` | `200` with `{"items": [TaskResource], "next_cursor": ...}`; `state`, `limit` (1-200, default 50) and `cursor` query parameters |
| `GET` | `/v1/tasks/{id}` | `200` with the task resource; `404` when unknown |
| `POST` | `/v1/tasks/{id}/cancel` | `200` with the cancelled task resource; `409` when terminal; `404` when unknown; `503` if cancellation cannot be persisted |
| `POST` | `/v1/tasks/{id}/resume` | reserved: `501` for `SuspendedTool`, `409` for other states, `404` when unknown |
| `GET` | `/v1/tasks/{id}/events` | `200` `text/event-stream` of `event: task` snapshots ending at the terminal state |
| `GET` | `/v1/tasks/{id}/logs/{stream}` | `200` `text/plain` for `stdout`, `stderr` or `llm`; `404` when not available |
| `GET` | `/v1/healthz` | `200` with `{"status": "ok"}` |
| `GET` | `/metrics` | `200` with the metrics snapshot |
| `GET` | `/openapi.json` | `200` with this OpenAPI document |
| `POST` | `/mcp` | stateless MCP JSON-RPC endpoint when `--enable-mcp` is set |

With `--database` and `--workspaces-root`, the [workspace API](workspaces.md#client-contract)
also accepts submissions at `POST /v1/workspaces/{id}/tasks`. Use the usual
task ID for cancellation, events and logs. A workspace task resource adds
a `workspace` field with its pinned input and any saved result.
Use `POST /v1/workspaces/{id}/fork` to start an independent workspace
from a [retained revision](workspaces.md#fork-a-retained-revision).
Pass `{"revision":"<saved revision ID>"}`. A successful `201` response
contains the child's `id` and `head`. To [merge selected revisions](workspaces.md#merge-a-fork),
send `revision`, `onto_id`, `onto_revision` and optionally `base_revision`
to `POST /v1/workspaces/{id}/merge`. A clean result returns `201` with
`workspace` and `tree`. Conflicts return `409` and preserve both inputs.
Create, fork and merge requests have no retry key. Each success creates a
new workspace.

For task submission retries, send the optional `Idempotency-Key` header with a nonempty
ASCII value of up to 255 bytes.
The daemon trims surrounding whitespace. A matching key and decoded spec
return the original task ID and **current** state without revalidating
the repository. Every field must match, including the exact spelling of
`repo`. Changing the spec returns `409 idempotency_conflict`. Rejection
before admission leaves the key available. See [durable tasks](#durable-tasks)
for retries after a crash or a lost response.

Send a JSON object with exactly the fields in the OpenAPI `TaskSpec` schema.
Malformed or truncated JSON returns `400 invalid_json`. In a complete JSON
document, arrays, duplicate or unknown fields, and missing or mistyped
fields return `400 invalid_spec`.

The `auto`, `gix` and `git-cli` backends require the readable root of a Git
working tree, linked worktree or bare repository. The daemon checks the
canonical path and resolves `base_ref` to one commit. A subdirectory,
unreadable repository (including inaccessible Git metadata), exclusion or
invalid revision returns `400 invalid_spec` before a task is created. Corrupt
Git data encountered during validation and failures to start Git return
`500 worktree_error`. The `plain` test backend skips Git checks. Provider quotas
are checked when `llm_wait_ms > 0`.

For commit-message searches such as `:/fix.*bug` and `HEAD^{/fix.*bug}`,
use Git's extended regular expression syntax. The pattern sees the subject
and body together, so `.` can match a newline. Both search forms preserve
regex escapes. For example, `HEAD^{/A\{2\}}` matches the literal `A{2}`.
Double each backslash when writing the pattern in a JSON string.

The gix backend uses the system POSIX matcher where the Rust libc bindings
provide it. With thread-local locale support, the matcher reads the
daemon's character locale from `LC_ALL`, `LC_CTYPE` or `LANG`,
in that order. For example, `.` matches one character in a UTF-8 locale
and one byte in the C locale. Platforms without POSIX regex bindings,
including illumos, use a Rust regex fallback. Its syntax and handling of
multibyte characters can differ from the system Git.

Errors are RFC 9457 problem details with
`content-type: application/problem+json`:

```json
{
  "type": "https://hocket.dev/problems/unknown_provider",
  "title": "Bad Request",
  "status": 400,
  "detail": "no llm stream quota configured for provider nope",
  "instance": "/v1/tasks",
  "code": "unknown_provider"
}
```

`UnknownTask` maps to `404`, `Conflict` and `NotCancellable` to `409`,
`UnknownProvider`, `InvalidSpec` and `Policy` to `400`, `Unsupported` to `501`,
and worktree/internal errors to `500`. Malformed JSON returns `400 invalid_json`
and invalid UTF-8 in path parameters returns `400 invalid_path`. Invalid query
strings, oversized bodies (`413`), unsupported content types (`415`), unknown
routes and wrong methods also return problem details.

A task resource pairs the original `spec` with a mutable `status`. The
repository path appears in `spec`. The worktree and output directories
are omitted. Use the logs endpoint to read outputs.

```json
{
  "id": "0f0c...",
  "spec": { "repo": "/path/to/repo", "base_ref": "HEAD", "commands": ["echo hello"],
            "llm_provider": "mock", "llm_wait_ms": 500, "keep_worktree": false },
  "status": {
    "state": "suspended_llm",
    "leases": { "cpu": false, "io": false, "llm_streams": ["mock"] },
    "created_at": "2026-12-25T13:24:53.844Z",
    "updated_at": "2026-12-25T13:24:54.001Z",
    "error": null
  }
}
```

## Task files

Keep `--worktrees-root` and `--outputs-root` in separate directories.
Under the defaults, `.hocket/worktrees/<id>/` holds the checkout. Success
and cancellation normally remove it, including any changes. Request
`keep_worktree: true` to keep it. Inspect failed checkouts manually.

Persistent [workspace builds](workspaces.md#shared-build-cache) can use
`.hocket/worktrees/build-<uuid>/repo/`. The daemon can reuse that path
after cleaning up the previous task. Identify tasks by ID and read logs
from their output directories.

The daemon retains `.hocket/outputs/<id>/` independently of the checkout.

| Path | Contents | HTTP log stream |
| --- | --- | --- |
| `stdout.log` | Standard output with a header per command, exit status and duration | `stdout` |
| `stderr.log` | Standard error with the same headers | `stderr` |
| `llm.txt` | Reply from a successful model step | `llm` |
| `home/` | Task-local `HOME` for commands | None |

A wait of zero skips the model step entirely. A missing log returns `404`.
Without [SQLite](#durable-tasks), restarting the daemon loses the task
index even when the files are still on disk.

## Daemon access

Keep Hocket on loopback under a dedicated user. Authentication is off by
default. To require a token, give the daemon and each CLI invocation the
path to the same private file outside the repository. For example, from
the repository root in one terminal, create a fresh private directory and
start a daemon.

```bash
umask 077
config=$(mktemp -d "$HOME/.hocket-access.XXXXXXXX")
openssl rand -hex 32 > "$config/token"
printf 'Token file at %s/token\n' "$config"
./target/debug/hocketd --token-file "$config/token" \
  --allow-repo-root "$PWD" --rlimit-nofile 256 --rlimit-fsize 67108864
```

Use the printed **path** in another terminal. Run the command from the
same repository.

```bash
./target/debug/hocket --token-file /path/to/token submit \
  --repo . --command 'git status --short' --wait
```

The daemon reads one [bearer value](https://www.rfc-editor.org/rfc/rfc6750#section-2.1)
of up to 4,096 ASCII bytes at startup. A final LF or CRLF is optional.
Restart it to rotate the token. Send exactly one
`Authorization: Bearer <token>` header per request, including MCP, SSE,
health, metrics and the OpenAPI document. Missing or invalid authentication
returns `401 unauthorized` and a bearer challenge before body parsing.
Keep tokens out of URLs, commands, prompts and client bundles. The CLI
disables proxies and redirects when using a token.

A token grants full access to this daemon. Commands still run as its user
and may read any file that user can access. Use only trusted repositories
and clients. The server speaks plaintext HTTP and warns on non-loopback
binds. Keep remote access behind a protected tunnel.

### Repository roots

Repeat `--allow-repo-root DIR` for each directory tree that may supply
tasks, workspace imports or tracked trial snapshots. Roots must exist
and are resolved at startup. Linked worktrees need their Git administrative
and common directories inside allowed trees too. The daemon checks the
canonical path at submission and again before checkout, including recovered
work. Recapturing the checkout for a trial merge uses the current policy.
Out-of-scope input returns `403 repository_denied` over HTTP or a tool
error in MCP. An accepted task that later loses access fails before checkout.

The original path spelling still participates in retry-key matching.
A replay returns the existing task without opening its source. Copies
already retained in the private workspace store have their own lifetime.
This policy controls source selection only. It cannot confine programs,
restrict Git configuration or object alternates, or protect against a
concurrent writer changing files during a filesystem operation.

### Command limits

The four optional rlimits apply to direct programs, shells and their
children, including workspace commands. Both soft and hard limits are
lowered before exec. A stricter inherited limit stays in effect. The
daemon and its checkout helpers keep their own limits. If a limit cannot
be installed, the command fails to start.

- `--rlimit-nofile` caps file descriptors per process.
- `--rlimit-fsize` caps individual regular files in bytes. Use filesystem
  quotas to bound total disk use.
- `--rlimit-nproc` counts processes across the real user ID. Linux counts
  threads and exempts certain privileged callers. Choose headroom for
  other processes under that account.
- `--rlimit-as` caps address space per process in bytes on Linux. On macOS
  this flag is rejected at startup. This does not bound a task's total RAM.

See [Linux setrlimit(2)](https://man7.org/linux/man-pages/man2/setrlimit.2.html)
and [Apple's setrlimit(2)](https://developer.apple.com/library/archive/documentation/System/Conceptual/ManPages_iPhoneOS/man2/setrlimit.2.html)
for platform semantics.

## Command environment

The default executor clears the inherited environment for every command,
including direct argv execution, `/bin/sh -c` and the shell fallback after a
failed direct spawn. It sets three variables before starting the child.

| Variable | Value |
| --- | --- |
| `PATH` | `/usr/bin:/bin` |
| `HOME` | Absolute path to `<outputs-root>/<task-id>/home`, outside the checkout |
| `LANG` | `C` |

Commands in one task share files in this home directory. Hocket retains
it with the logs even after worktree removal. Shells can add variables such
as `PWD`. Assignments such as `MODE=ci ./check` still work for that command.
The next command starts with the defaults again.

Scripts that relied on the daemon's custom tool paths, proxy settings, locale
or user configuration may need updating. Use an absolute executable path or
set a specific path in the command, for example `PATH=/opt/tools/bin:$PATH ./check`.
Avoid putting secrets in commands. Task records and log headers include the
command text.

The daemon keeps its own environment for Git worktree management, model
clients and other services. Commands still run as the daemon user with the
same filesystem and network access. Tools can still read system and repository
configuration or look up the user's home through the OS. Only run trusted code.

## MCP

`--enable-mcp` mounts a stateless Model Context Protocol endpoint at `POST /mcp`
(Streamable HTTP, JSON-RPC 2.0 responses, no server-initiated SSE stream). It is
disabled by default; without the flag `/mcp` is a normal `404` problem.

Supported methods: `initialize`, `ping`, `tools/list`, `tools/call` and
notifications (`notifications/initialized` returns `202 Accepted`). The six
base tools are
`hocket_submit_task`, `hocket_get_task`, `hocket_list_tasks`,
`hocket_cancel_task`, `hocket_get_task_logs` and `hocket_get_metrics`. Tool
execution errors are returned as MCP tool content with `isError: true` and a
problem-details JSON payload; malformed JSON-RPC requests use standard JSON-RPC
error codes.

With `--database` and `--workspaces-root` the same endpoint adds nine
[trial tools](mcp-trials.md). Clients share IDs across sessions. Pass
arguments in `params.arguments` and read `result.content[0].text` as JSON.
Use the tools only with trusted local clients. Commands run outside the
client sandbox.

| Tool | Required arguments | Result |
| --- | --- | --- |
| `hocket_start_trials` | `repo`, `names` | One tracked snapshot, independent named workspaces in request order |
| `hocket_list_trials` | None, optional `group` | Active trials with current heads and expiry times |
| `hocket_read_trial` | `id`, `revision`, `path` | Pinned UTF-8 file text |
| `hocket_edit_trial` | `id`, `revision`, `patch` | Saving task, with optional `include_new` for new files |
| `hocket_check_trial` | `id`, `revision`, `command` | Non-saving task bound to the specified revision |
| `hocket_diff_trial` | `id`, `revision` | Pinned diff against the trial's starting tree |
| `hocket_merge_trial` | `id`, `revision`, `name` | New trial against the latest tracked files |
| `hocket_review_trial` | `id`, `revision`, `task_id` | Merged trial, successful check command, task ID and diff |
| `hocket_drop_trial` | `id` | Retired trial ID |

Poll edit and check tasks with `hocket_get_task`. For a successful edit
take the next revision from `workspace.saved.revision`. Both tools accept
`idempotency_key`. Use the local [CLI](#cli) for final approval.

## Metrics

`GET /metrics` returns `active_tasks` (everything not completed, failed or
cancelled, so it includes suspended and queued tasks), `suspended_tasks`,
`queued_tasks`, `cpu_slots_used` / `cpu_slots_total`, `io_slots_used` /
`io_slots_total`, `llm_streams_used` / `llm_streams_total`,
`llm_queue_waiters`, `llm_providers` (per provider `used`, `max`, `waiters`),
`singleflight_hits`, `singleflight_misses`, `commands_executed`,
`llm_queue_waits`, `tasks_completed`, `tasks_failed` and `tasks_cancelled`.

## CLI

Run `./target/debug/hocket [--server URL] [--token-file PATH] <command>` after the
[quickstart build](../README.md#quickstart). The default server is
`http://127.0.0.1:8787`. With `submit --wait` the CLI prints the initial
response and then the terminal resource. It polls every 100 ms for up to
five minutes. A failed or cancelled task returns a nonzero exit code.
Polling stops on a missing or unrecognized task state. Polling and
`apply-trial` report the HTTP status and daemon error details, including
plain text responses. If the CLI stops waiting, check `status` before
submitting again.

| Command | Purpose |
| --- | --- |
| `demo [--repo DIR] [--copies N]` | [Compare idle disk usage locally](install.md#run-the-demo). No daemon connection or token file. Defaults to a generated Git repository and 4 copies per side (1–32). |
| `submit` | `--repo` (required, canonicalized locally), `--base` (default `HEAD`), `--command` (repeatable, in order), `--llm-provider` (default `mock`), `--llm-wait-ms` (default `0`), `--keep-worktree`, `--idempotency-key`, `--wait` |
| `apply-trial <id> <revision> --verified-by <task-id>` | [Review and apply a tested merge](mcp-trials.md#approve-at-the-terminal) from the original checkout, interactively on loopback |
| `status <id>` | Print the task resource |
| `list` | `--state`, `--limit` (default 50), `--cursor` |
| `cancel <id>` | Cancel a queued or running task |
| `metrics` | Print the metrics snapshot |
| `resume <id>` | Reserved for `SuspendedTool` (`501`), returns `409` for other known states |

## Durable tasks

By default, task history and retry keys last for the daemon process. To
retain them, stop the quickstart daemon and start the binary from the
checkout with a persistent local SQLite path each time.

```bash
umask 077
mkdir -p .hocket
./target/debug/hocketd --database .hocket/tasks.db
```

Use the same working directory, database, output and worktree roots and
backend settings on every start. The parent directory must exist. SQLite
creates the file on first use. An incorrect new path starts empty. The
daemon rejects a changed working directory because paths may be relative.
One process owns the file exclusively. Keep the database and its WAL
sidecars together on local storage, outside task checkouts. Stop the daemon
before copying its storage. Preserve outputs separately for log retrieval.

HTTP, MCP and both SDKs share one trusted caller domain. No client-supplied
identity selects the key scope. Anyone with access can submit commands and
read all tasks. Protect the listener, database, logs and worktrees accordingly.
Keys, command strings, errors and paths are stored in clear text. Records
last for the lifetime of the database by default. Enabling
[task retention](#task-limits-and-retention) shortens the retry window.
Omitting `--database` or switching files loses access to those keys and
risks duplicates.

| Last durable state | After restart |
| --- | --- |
| `admitted` without signs of execution | Queue again in admission order, or cancel if the original deadline passed during downtime |
| `provisioning`, `running`, `suspended_llm`, `suspended_tool` or inconsistent admission | Mark `failed`, clear leases and put the previous state and `outcome unknown` in `status.error` |
| `completed`, `failed`, `cancelled` | Preserve the resource and key until any recorded expiry is collected |

SIGTERM and Ctrl-C still cancel queued and active work. A crash can leave
children running or partial worktrees and logs. Hocket leaves those for
inspection. Check the host for surviving processes, inspect the worktree
under its task ID and reconcile external changes before retrying with a new
key. Never infer absence of external effects from a failed task. An identical
retry with the old key returns the original ID, even for a failed task.

If the database cannot open or recovery fails, startup fails. A write error
stops admission, signals workers and exits the daemon with an error.
Failed admission writes return `503 storage_unavailable`. A status stream
can end early. Repair storage and restart with the same file, then query the
ID or retry with the same key and spec. A lost response does not tell you
whether the transaction committed. See [the commit sequence](architecture.md#durable-admission-and-recovery).

## Task limits and retention

This example accepts up to 128 unfinished tasks, retains at most 10,000
task records and reserves a 1 GiB free-space threshold for new admissions.
It also caps each task's combined logs at 8 MiB and keeps eligible results
for at least 24 hours.

```sh
umask 077
mkdir -p .hocket
./target/debug/hocketd --database .hocket/tasks.db \
  --max-in-flight 128 --max-tasks 10000 --task-retention-secs 86400 \
  --max-log-bytes 8388608 --min-free-bytes 1073741824
```

| Response | What to do |
| --- | --- |
| `429 task_limit` | Back off. Unfinished tasks include the queue, running commands, model waits and ordinary cleanup. The record cap also counts terminal, retained and quarantined tasks. If the cap stays full, check the expiry policy and cleanup warnings. |
| `503 disk_pressure` | Check free space on the checkout, output, database and workspace volumes. The next submission checks again. An unreadable free-space counter also stops admission. |
| `503 storage_unavailable` | Recover the journal as described in [durable tasks](#durable-tasks) before retrying. |

Ordinary tasks and workspace tasks share these limits. MCP tool errors carry
the same problem details. Rejected submissions consume no key or workspace
writer. Matching replays return the existing task even at capacity. A restart
with smaller limits drains accepted work without evicting it.

**Choose a retention window longer than your retry and review windows.**
Successful collection removes the task, its retry key, logs, task home and
any remaining owned checkout. The old ID then returns `404`. Reusing its key
can execute the commands again. Archive logs and finish trial verification
before expiry. Saved workspace revisions have [separate limits](workspaces.md#storage-limits).

The daemon records a deadline at terminal publication when retention is on.
A sweep runs at durable startup and every 1 to 30 seconds while enabled.
Changing the duration affects future terminal writes. Turning it off pauses
collection. In-memory mode loses the index on exit, so use SQLite for cleanup
across restarts. A sweep can change page offsets during a list traversal.

`keep_worktree: true` preserves the entire record. The daemon also leaves
pre-existing results without a deadline, interrupted tasks and uncertain
checkouts for manual review. Cleanup retries on a later sweep if ownership
cannot be verified. See [worktree cleanup](architecture.md#worktree-cleanup).

The log limit counts formatted command headers, both captured streams and
`llm.txt`. A write that would exceed it fails the task and leaves earlier
sections intact. The command may already have run. Commands can also write
directly to the checkout or their home. Use a filesystem quota for a hard
limit on those writes. The free-space check makes no reservation.

## Daemon flags

| Flag | Default | Purpose |
| --- | --- | --- |
| `--addr` | `127.0.0.1:8787` | Warns on a non-loopback address |
| `--token-file PATH` | off | [Require bearer authentication](#daemon-access) on all routes |
| `--allow-repo-root DIR` | unrestricted | [Allowed repository trees](#repository-roots), repeatable |
| `--rlimit-nofile COUNT` | inherited | [Command limit](#command-limits) on file descriptors |
| `--rlimit-fsize BYTES` | inherited | Maximum individual file size |
| `--rlimit-nproc COUNT` | inherited | Process count for the real user ID |
| `--rlimit-as BYTES` | inherited | Address space per process on Linux |
| `--database PATH` | off | Persist task snapshots and retry keys in a single-owner SQLite file |
| `--workspaces-root PATH` | off | Enable [persistent workspaces](workspaces.md) in a separate private directory. Requires `--database` and [upgrades it to schema 4](workspaces.md#upgrades-and-recovery). |
| `--max-workspaces` | 128 | Maximum number of retained workspaces |
| `--workspace-max-bytes` | 1073741824 | [Two limits](workspaces.md#storage-limits) with the same value. Distinct blob bytes per workspace and total file bytes per revision |
| `--workspace-ttl-secs` | 86400 | Lifetime from creation in seconds |
| `--worktrees-root` | `.hocket/worktrees` | One worktree per task |
| `--outputs-root` | `.hocket/outputs` | One output directory per task |
| `--cpu-slots` | `4` | CPU slots shared by all tasks |
| `--io-slots` | `2` | I/O slots shared by all tasks |
| `--llm-provider NAME=MAX` | `mock=2` when none given | Per provider stream quota, repeatable |
| `--command-timeout-ms` | `120000` | Per command timeout |
| `--llm-timeout-ms` | `300000` | Timeout for one LLM call; the simulated `llm_wait_ms` is not part of it |
| `--task-timeout-ms` | off | Cancel a task after this many milliseconds from submission, including queue and LLM waits |
| `--max-in-flight` | 4096 | Maximum unfinished tasks across all submission paths |
| `--max-tasks` | off | Maximum task records including retained history |
| `--task-retention-secs` | off | Earliest collection of eligible results in seconds after terminal publication |
| `--max-log-bytes` | off | Combined persisted command and model output per task |
| `--min-free-bytes` | off | Minimum available bytes per storage volume for new tasks |
| `--worktree-backend` | `auto` | `auto`, `gix`, `git-cli` or `plain` |
| `--enable-mcp` | off | Mount the stateless MCP endpoint at `/mcp` |

Slot counts, task limits and all configured timeouts must be at least 1.
`--llm-provider` names must be non-empty, unique and have a positive count.
Supplying any names replaces the default quota. Each name selects a stream
pool. All pools use the same mock client.
Logging follows `RUST_LOG` through `tracing_subscriber`.

With `--worktree-backend auto`, a warning about using the fallback means
Hocket is trying the Git CLI after gix failed. Check the terminal task
state to see whether the fallback worked. Use `git-cli` or `gix` explicitly
to select one backend. The `plain` test backend skips Git checkout and
creates a directory containing only the `.hocket-owner` marker.

On a host with no committer name, email or date set, a gix checkout
uses `Hocket <worktree@hocket.invalid>` for the new worktree's initial
detached HEAD reflog entry. This lets a clean host create worktrees without
invoking Git for every checkout. Hocket passes the fallback to gix in
memory. Only the reflog records it. Git configuration, commits and task
environments stay unchanged. With `user.useConfigOnly=true`, a task still
needs its own configured identity to commit.

Configured identities keep their usual precedence. A partial or explicitly
empty identity or an explicit committer date (including `GIT_COMMITTER_DATE`)
prevents Hocket from supplying the fallback. Disabled reflogs stay disabled.
`git-cli` always uses Git's own identity rules.

Before reserving a checkout or changing registrations, Hocket checks
whether gix can reliably read the relevant configuration. It checks every
active `user.useConfigOnly` entry and the last effective
`core.logAllRefUpdates` value. A bare `useConfigOnly` means true. For
`logAllRefUpdates`, supply a boolean or `always`. An explicit empty value
means false. Numeric booleans accept leading whitespace and must fit a
signed 32-bit integer after `k`, `m` or `g` scaling. This includes quoted
zero, which disables logging for `logAllRefUpdates`.

The following rules determine when gix can use the source configuration.

- If present, `extensions.worktreeConfig` must be a single setting in the
  common repository config that both Git and gix interpret the same way.
  For example, Git enables `config.worktree` for `" 1"` but gix skips it.
  A regular `true` reads the file. A regular `false` ignores it.
- Relative includes resolve from the declaring file, including in nested
  files. Directories and read errors fail the check. Use one path per
  `include` section. The current gix
  version can skip other capitalizations or reverse multiple paths.
  Includes inside `config.worktree`, empty paths, `:(optional)`,
  `%(prefix)` and named-user paths also require native Git.
- `auto` delegates conditional includes and missing include targets to
  native Git before registration. A missing optional file is normally
  allowed, but registration can create the named directory or change
  which files apply to the detached HEAD.
- Explicit `gix` can still use a single standard conditional path and
  missing optional files. It checks includes again in the linked worktree
  before writing the initial reflog. It rejects `hasconfig:`, changes to
  logging or an existing source identity, and unsupported paths even in
  inactive conditions.

Explicit `gix` reports errors without invoking Git. On a failed check,
`auto` retries with native Git, which applies its own configuration and
may run checkout hooks. If both backends fail, the task command never
starts. Ordinary anonymous checkouts need no Git subprocess.

To inspect `auto` creation attempts, run the daemon with
`RUST_LOG=info,hocket_core::worktree=debug`. Each returning backend emits a
`worktree create` event with `task`, `backend` (`primary` for gix, `fallback`
for Git CLI) and `success`. A successful retry has two events for one task.
These diagnostics cover creation only. Check the task's terminal state
separately. Use `git-cli` explicitly if you require Git's `post-checkout` hook.

Use [different directories](#task-files) for `--worktrees-root` and `--outputs-root`.
Hocket appends the same task ID to both paths, so sharing a directory
would let worktree cleanup delete the logs and the task's home directory.
Before listening, the daemon creates missing roots and rejects paths that
refer to the same directory, including symlink aliases. The scheduler also
checks the roots before accepting tasks. On Unix this check follows
symlinks without requiring permission to list either directory. The
default sibling directories work as-is.

Before binding the HTTP listener or opening the task database, `hocketd`
installs handlers for `SIGTERM` and `SIGINT` (Ctrl-C) on Unix and for Ctrl-C
on Windows. If any required handler fails to install, startup fails.
Applications that embed `hocketd::router` manage their own signal handlers.

Receiving a shutdown signal stops admission and cancels queued and running tasks.
The daemon waits for lease release and worktree cleanup before exiting.
Cancellation retains outputs and honors `keep_worktree`. See
[Cancellation and shutdown](architecture.md#cancellation-and-shutdown).

Back to the [README](../README.md).
