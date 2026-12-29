# Save a fix and test it after a restart

A workspace keeps a Git base and named, immutable file revisions on a
single trusted host. The client keeps the conversation and the revision the
reviewer approved. Between tasks the workspace uses disk space and holds
zero scheduler slots. The next task can test that exact revision even if the
branch moved, another save succeeded or the source disappeared.

```text
source @ commit ── import ──► r0 ── edit and save ──► r1 ── save ──► r2 (head)
                                                      │
                                           review diff and run r1
                                           in a fresh checkout
```

## Try it locally

Use a new directory and run the daemon from the repository root. Keep the
listener on loopback and use only trusted repositories and foreground
commands. Anyone with access to this daemon can run commands and delete
workspaces. The example needs Git and Python 3 on the command path.

```bash
cargo build --locked -p hocketd
data=$(mktemp -d)
./target/debug/hocketd --database "$data/tasks.db" \
  --workspaces-root "$data/spaces" --worktrees-root "$data/trees" \
  --outputs-root "$data/outputs" --cpu-slots 1 --io-slots 1
```

From a second terminal at the repository root, use Python 3.11 or later.

```bash
python3 -m venv .venv
. .venv/bin/activate
python -m pip install ./sdk/python
python sdk/python/examples/workspace.py
```

The [example](../sdk/python/examples/workspace.py) imports a temporary repository,
removes the source, fixes a boundary condition, deletes an obsolete file and
adds a test. It prints the diff, checks the result in a second task and
deletes the workspace. Look for `Verified revision` and a revision ID.
For a crash and restart with a changed branch, run the integration test.

```bash
cargo test --locked -p hocketd --test durable_tasks workspaces::check_reviewed_tree
```

## Client contract

All routes below are under `/v1`. See the [complete schemas](../openapi.json).
The daemon returns `501` for workspace operations when the feature is off.

| Request | Result |
| --- | --- |
| `POST /workspaces` with `{"repo":"/path/to/repo","base_ref":"HEAD"}` | `201` with `id`, pinned commit `base`, initial revision `head`, `expires_at_ms` and `retained_bytes`. Use a local path visible to the daemon. |
| `POST /workspaces/{id}/tasks` | `202` with the usual task ID and state. Read logs, follow events and cancel via [task routes](reference.md#http-api). |
| `GET /workspaces/{id}` | Current head, base, expiry in Unix milliseconds and logical bytes retained. |
| `GET /workspaces/{id}/revisions/{rev}/diff` | UTF-8 Git diff from the pinned base, capped at 1 MiB. No checkout or task. Binary changes may appear as notices. |
| `DELETE /workspaces/{id}` | `204` after retirement. An admitted task prevents deletion with `409`. Task records, retry keys and logs have separate lifetimes. |

To save edits, send an explicit input revision and request publication.

```json
{
  "revision": "<head returned by creation>",
  "commands": ["echo ready > readiness.txt"],
  "save": true,
  "include_new": ["readiness.txt"]
}
```

Wait for `completed`, then retain `task.workspace.saved.revision` and check
`omitted_files`. To test what you reviewed, send that revision and
`"commands": ["grep -qx ready readiness.txt"]` to the same task route.
The default `save=false` discards writes. Workspace tasks run commands only.
A task resource carries the input in `workspace` and uses `workspace:<id>`
and the input revision as its synthetic `spec.repo` and `spec.base_ref`.

- One writer can be admitted per workspace. A busy writer or stale write
  returns `409` before execution. Readers can use any retained revision.
- Send a distinct `Idempotency-Key` per logical task. Retrying with the
  same workspace, revision, commands and save options recovers the original
  task, even after the head moves. Reusing the key for another request
  returns `409`. Workspace creation itself has no retry key.
- An unknown or expired workspace or unknown read revision returns `404`.
  Count, history and diff limits can return `507`. A quota or file error
  during execution fails the task. Check the terminal state and error
  before accessing `saved`.

## What survives

Hocket imports only the pinned commit and its file tree into a private shallow
Git repository. Each task gets a detached checkout with the index at the
base. Saved changes appear as ordinary working directory edits. A save reads
the final files, including executable bits and deletions. Git staging, local
commits, hooks, filters, empty directories, task logs and the task's home
directory stay out of the snapshot.

Use UTF-8 relative paths and regular files. List up to 128 newly created
files in `include_new`. Previously saved additions carry forward automatically.
Unlisted additions count toward `omitted_files`. An explicit addition that
is missing or ignored by Git fails the save. Symlinks, submodules, special
files, nested Git metadata and hard-linked saved files are unsupported.
A file may occupy up to 64 MiB. The checkout scan allows 100,000 entries.
Remove bulky build output before saving.

Keep the workspace root private (0700), initially empty and disjoint from
the source, task roots and database. Enabling the feature migrates a task
database to schema version 2. Back up the stopped daemon first. Restart
with the same database, workspace root, working directory and task roots.
Back up or restore the database and workspace files together. Older daemons
cannot open the upgraded database.

By default the daemon retains up to 128 workspaces, each for 24 hours from
creation, with at most 256 revisions including the base. Each revision
charges the full logical file size against a cumulative 1 GiB limit. Unchanged
Git objects share storage within one workspace. Budget separately for
metadata, checkouts, logs and temporary writes. See [flags](reference.md#daemon-flags).
New requests stop at expiry. An admitted task pins its input until it finishes.
Expired workspaces are collected at startup, before creation and every 30 seconds.

Before publishing, Hocket syncs new Git objects and a private ref. One SQLite
transaction records the revision and parent, advances the head, marks the
task complete and releases the writer. Terminal events follow that commit.
A failed or cancelled task publishes no revision. Successful checkout cleanup
runs separately with up to two removals in progress. Restart reconciles
unpublished pins and pending cleanup. Missing objects cause explicit failures.
[Durable task recovery](reference.md#durable-tasks) applies to interrupted work.

A surviving process in the command group blocks saving and leaves the checkout
for inspection. Commands that detach, start a new session or modify the
daemon's files directly are outside the trust model. Check for surviving
writers after a crash. These workspaces provide no sandbox, remote replication,
process restore or fork operation.

## Small local comparison

The [driver](../scripts/bench/workspaces.py) uses one CPU slot and one I/O
slot, a release daemon, SQLite and two concurrent sessions. Each session
makes five scripted fixes to a single small Python file. A separate task
checks each fix in a new checkout. The order is client, workspace, workspace,
client. Both paths retrieve stdout and verify the bytes. The client saves
each edited file with `fsync` and passes it into subsequent tasks. The
workspace path saves a revision and reads its diff. No model calls are involved.

```bash
cargo build --release --locked -p hocketd
results=$(mktemp)
python scripts/bench/workspaces.py > "$results"
python scripts/bench/workspaces.py "$results"
```

One run on an arm64 Mac with 12 logical CPUs, 32 GiB RAM and macOS 27.0
completed 20 verified fixes per path. Latency pairs are nearest-rank p50 / p95
over 40 tasks per path, including the checks.

| Metric | Client carries files | Workspace |
| --- | ---: | ---: |
| Submission to first file read (ms) | 64.365 / 116.564 | 57.478 / 139.460 |
| Queue time within that interval (ms) | 0.047 / 55.162 | 0.025 / 85.291 |
| Command reaped to free slots and readable result (ms) | 3.045 / 3.569 | 5.415 / 56.462 |
| Machine-seconds per verified fix | 0.1422 | 0.1613 |
| Retained file bytes per ten fixes | 2,220 | 2,956 |
| Most completed checkouts seen awaiting removal | 0 | 1 |

The workspace path took 13% more machine time per fix in this small sample.
Its benefit here is recovering and testing a reviewed version without the
client storing file contents. This run cannot predict costs for larger
repositories or sustained traffic.

The first read is timestamped inside the command. Queue time runs from
enqueue after admission to worker start. Handoff starts at the daemon's
direct-child wait and ends after the client observes a terminal task with
free slots, reads stdout and, for edits, persists the file or reads the diff.
Backlog is sampled at handoff and drained at shutdown in both arms.
Machine time runs from daemon launch through shutdown and includes imports,
idle time and cleanup. Fixture generation and removal of the temporary root
are outside that interval. Retained bytes sum file lengths in the client
history or private workspace root, excluding the shared task database and logs.
