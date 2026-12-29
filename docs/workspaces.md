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
base. Saved changes appear as ordinary working directory edits. A save captures
the final files, including executable bits and deletions. Git staging, local
commits, hooks, filters, empty directories, task logs and the task's home
directory stay out of the snapshot.

### Checkout and save costs

When the storage and task roots support file cloning, Hocket also builds a
private, uncompressed copy of the imported tree. On APFS it clones that
directory with `clonefile`, then removes paths that changed or disappeared.
On Linux it issues [FICLONE](https://man7.org/linux/man-pages/man2/ioctl_ficlone.2.html)
for each unchanged regular file. The daemon checks the actual roots at startup.
Unsupported clones and cross-device checkouts use ordinary private Git reads.
Neither path hard-links writable files. The daemon creates a new Git index
at the base commit for every task.

The cache holds only the original tree. Hocket reads changed paths from
the requested revision and checks that cloned blobs still exist in Git.
Restart discards complete and partial caches and rebuilds on demand. Allow
space for one extra working copy per cached workspace, plus any data the
task changes. Large imports and Linux file cloning can use up to four
threads per operation, including the calling thread.

A writer records file identity, size, mode, mtime and ctime before commands
start. It scans the checkout again on save. A match can reuse the prior
blob only when its ctime is strictly earlier than the final index write
on the same device. Ambiguous timestamps, replacements and metadata changes force a
reread. The scan still checks file types, link counts, new paths, deletions
and the full logical byte budget. Only changed tree paths need editing.
Treat the daemon's private files as off limits to commands and other writers.

Small UTF-8 text edits use an in-process unified diff with full object IDs.
Changes involving attributes, additions, deletions, mode changes, quoted
paths, missing final newlines, binary data or more than 128 changed entries
or 256 KiB of input use Git. Both paths enforce the 1 MiB response limit.
Use the revision ID to reproduce a review. Hunk formatting can vary.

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

A task can stay in `running` with no command slots while it saves. Saves and
cleanup share two background permits. When both are busy the save keeps its
original slots. Wait for the terminal event and check `workspace.saved`
before using the new revision.

Before publishing, Hocket syncs new Git objects, the private ref and their
directories. On macOS it orders the recovery marker before new writes, syncs
the changed files and directories on one device and requests one final
[device flush](https://github.com/apple-oss-distributions/xnu/blob/main/bsd/man/man2/fcntl.2)
per import or save. A failed sync stops publication. Other systems retain
the per-file and per-directory syncs.

One SQLite transaction records the revision and parent, advances the head,
marks the task complete and releases the writer. Terminal events follow that commit.
A failed or cancelled task publishes no revision. Successful checkout cleanup
runs separately. Restart reconciles unpublished pins and pending cleanup.
Missing objects cause explicit failures.
[Durable task recovery](reference.md#durable-tasks) applies to interrupted work.

A surviving process in the command group blocks saving and leaves the checkout
for inspection. Commands that detach, start a new session or modify the
daemon's files directly are outside the trust model. Check for surviving
writers after a crash. These workspaces provide no sandbox, remote replication,
process restore or fork operation.

## Measure persistence overhead

The [driver](../scripts/bench/workspaces.py) runs two concurrent sessions
against a release daemon with SQLite, one CPU slot and one I/O slot. Each
session makes five scripted fixes to one small Python file. A separate
task tests each fix in a fresh checkout. Both paths fetch stdout and
check the file bytes. The client saves each edit with `fsync` and sends it
back to the next task. The workspace saves a revision and returns a diff.
There are no model calls.

With the Python SDK installed, run one comparison and replay the report.

```bash
cargo build --release --locked -p hocketd
results=$(mktemp)
python scripts/bench/workspaces.py > "$results"
python scripts/bench/workspaces.py "$results"
```

### Measured overhead

#### Go source tree

Two sessions used a full checkout of [Go 1.23.4](https://github.com/golang/go/tree/194de8fbfaf4c3ed54e1a3c1b14fc67a830b8d95)
with 13,244 upstream files (121,823,525 bytes) and a 225-byte `rules.py`
fixture. Each edit changed one comparison in the fixture. A fresh task
tested the accumulated fixes. An untimed check repaired a deliberately
broken bound in `src/runtime/runtime-gdb.py`, restarted the daemon with the
source unavailable, checked five indices and reproduced the upstream Git
tree. No Go build or external model ran.

| Host and build | Client s/fix | Workspace s/fix | Overhead | Two block results |
| --- | ---: | ---: | ---: | ---: |
| APFS, `dfbfb2c` | 2.0379 | 4.5655 | +124.03% | +129.94%, +118.11% |
| APFS, copy-on-write | 2.0781 | 1.7779 | **−14.44%** | −13.57%, −15.34% |
| Linux, `dfbfb2c` | 0.4480 | 1.3842 | +208.99% | +188.12%, +232.08% |
| Linux, copy-on-write | 0.4501 | 0.6588 | **+46.36%** | +19.61%, +80.25% |

The first block ran client, workspace, workspace, client. The second
block swapped the arms. Each leg used a fresh release daemon with SQLite,
one CPU slot and one I/O slot. Each path completed 40 verified fixes (80 tasks
per path). The ratio compares total wall time per verified fix, including startup,
two imports per workspace leg, diff retrieval or client persistence and
shutdown with cleanup drained. This benchmark charges a complete private
history to each session. The client still needs its source repository.

APFS met the 5% target in both blocks. Linux missed it in both. Initial
imports accounted for 0.1299 of the 0.2087 extra seconds per fix on Linux.
Subtracting just the import intervals leaves **+17.51%**. For Linux verification
tasks, p95 time from submission to first read after subtracting queue time
was 334 ms for workspaces and 162 ms for the client. Per-file cloning still
creates every entry in the checkout.

In a separate check on each host all 20 workspace checkouts used cloning.
Each of the ten saves reused 13,244 unchanged blobs. Across filesystems
on Linux, all ten edits and checks passed using Git without cloning.

The cache trades space for time. At the end of a two-session leg, the
workspace roots held 332.0 MB of logical file lengths, up from 88.4 MB.
These sums do not measure allocated blocks or account for shared extents.
At handoff up to three completed checkouts awaited cleanup on the Mac and
two on Linux. Shutdown drained them all.

The Mac ran macOS 27.0 on Apple silicon with APFS. Linux 7.2.11 ran
in a local arm64 VM with an
XFS-backed OverlayFS, a four-CPU container quota and a 2,900 MiB memory limit.
Compare the two paths within each row. The two blocks describe run-to-run
variation and give no guarantee about other hosts, filesystems, larger
edits or sustained load.

With the same release build and SDK, provide a local shallow clone. Keep
6 GiB free next to the clone. The driver checks the pinned commit and tree,
then builds each disposable fixture without changing the upstream repository.

```bash
work=$(mktemp -d)
git clone --no-checkout --depth=1 --no-tags --single-branch --branch go1.23.4 \
  https://github.com/golang/go.git "$work/go"
python scripts/bench/workspaces.py --go "$work/go" > "$work/results.json"
python scripts/bench/workspaces.py "$work/results.json"
```

#### One-file control before copy-on-write

These historical measurements compare `ce288a3` and `7fb66e8`.

On this two-session workload, retaining a revision added **1.21%** to
machine time per verified fix (118.70 ms vs 117.28 ms). The eight blocks
ranged from −1.81% to +2.70%. All finished under the 5% target for this
metric. The original version measured +33.30% in the same experiment.

The test host was an arm64 Mac with 12 logical CPUs, 32 GiB of memory,
macOS 27.0, Git 2.54.0 and Python 3.12.16 driving Python 3.9.6 tasks.
Each column includes 160 verified repairs across 320 tasks. Latencies are
nearest-rank p50 / p95 across all tasks.

| Metric | Original client | Original workspace | `7fb66e8` client | `7fb66e8` workspace |
| --- | ---: | ---: | ---: | ---: |
| Machine-seconds per verified fix | 0.11804 | 0.15734 | 0.11728 | 0.11870 |
| Submission to first file read (ms) | 98.906 / 121.205 | 72.315 / 138.825 | 78.279 / 118.544 | 67.763 / 113.009 |
| Queue time within that interval (ms) | 0.024 / 59.633 | 0.042 / 83.189 | 0.026 / 60.246 | 0.030 / 55.754 |
| Command reaped to free slots and readable result (ms) | 3.283 / 4.095 | 5.023 / 48.103 | 3.238 / 4.083 | 3.594 / 11.373 |
| Retained file bytes per ten fixes | 2,220 | 2,956 | 2,220 | 3,028 |
| Most completed checkouts seen awaiting removal | 0 | 1 | 0 | 1 |

The wall time includes overlapping saves and unrelated commands. A caller
waiting for a specific edit still pays for the save and diff. Across the
160 edits alone, p95 handoff was 11.876 ms for a workspace and 4.371 ms
for the client.

A separate **single-session** check removed the opportunity to overlap a
save with another session's command. The `7fb66e8` build took 0.1268 vs
0.1246 machine-seconds per fix (**+1.78%**, 80 fixes per path). Three of
eight blocks exceeded 5%, with a high of 6.04%. These are small-sample
averages. They do not establish sustained capacity.

### Repeat the one-file measurement

Each block used both release binaries. The older build was
[`ce288a3`](https://github.com/yorkiemakoto/hocket/commit/ce288a316f83b0f7876efd0137f0716c2ec0bea5).
It went first in blocks 1, 4, 5 and 8. Odd blocks ran client, workspace,
workspace, client. Even blocks reversed the paths. One unscored client leg
and one unscored workspace leg per binary preceded the eight blocks.
All scored legs include startup of a fresh daemon. The original single
run (+13.43%) included an unusually slow first client startup. An interim
build that overlapped only the last flush measured +5.31% over eight blocks.

To run the same order, provide the path to the older release binary in
`OLD_HOCKETD` and build the comparison binary as above. Use `7fb66e8` to
repeat the historical test.

```bash
python - <<'PY'
import json, os, tempfile
from pathlib import Path
from scripts.bench import workspaces as ws

binaries = [Path(os.environ["OLD_HOCKETD"]).resolve(), ws.DAEMON]
rows = [[], []]
output = Path(tempfile.mkdtemp(prefix="workspaces-"))
for binary in binaries:
    ws.DAEMON = binary
    ws.leg(ws.CLIENT)
    ws.leg(ws.SAVED)
for block, order in enumerate([(0, 1), (1, 0), (1, 0), (0, 1)] * 2):
    a, b = (ws.CLIENT, ws.SAVED) if block % 2 == 0 else (ws.SAVED, ws.CLIENT)
    for i in order:
        ws.DAEMON = binaries[i]
        rows[i].extend(ws.leg(arm) for arm in (a, b, b, a))
for label, legs in zip(("old", "new"), rows):
    ws.report(legs)
    (output / f"{label}.json").write_text(json.dumps(legs))
print(output)
PY
```

For the single-session check, use only the current binary, pass
`sessions=1` to each `ws.leg` call and alternate the same two path orders
for eight blocks after warmup.

The first read is timestamped inside the command. Queue time runs from
enqueue after admission to worker start. Handoff starts at the daemon's
direct-child wait and ends after the client observes a terminal task with
free slots, reads stdout and, for edits, persists the file or reads the diff.
Backlog is sampled at handoff and drained at shutdown in both arms.
Machine time runs from daemon launch through shutdown and includes imports,
idle time and cleanup. Fixture generation and removal of the temporary root
are outside that interval. Retained bytes sum file lengths in the client
history or private workspace root, excluding the shared task database and logs.
