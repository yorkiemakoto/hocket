# Persistent workspaces

[Try it locally](#try-it-locally) · [API](#client-contract) · [Fork](#fork-a-retained-revision) · [Merge](#merge-a-fork) · [Storage limits](#storage-limits) · [Upgrade](#upgrades-and-recovery) · [Measurements](#measured-overhead)

For two agents working from the same unstaged edits, follow the
[Orca and MCP walkthrough](mcp-trials.md). It includes a local CLI
approval step and a two-client test without model credentials.

## Save a fix and test it after a restart

A workspace keeps a Git base and named, immutable file revisions on a
single trusted host. The client keeps the conversation and the revision the
reviewer approved. Between tasks the workspace uses disk space and holds
zero scheduler slots. The next task can test that exact revision even if the
branch moved, another save succeeded or the source disappeared.

| Goal | What to send | What changes |
| --- | --- | --- |
| Review a patch | Get the diff for the saved revision | No task or checkout |
| Retest the approved files | Submit that revision with `save=false` | The task's writes are discarded |
| Continue the same fix | Submit the current head with `save=true` | Success advances this workspace's head |
| Try another fix from an older revision | Fork the reviewed revision, then save in the child | The parent keeps its current head |
| Bring a fix forward after another edit | Merge the fix onto a selected revision | A new workspace on success. Both inputs stay intact |

> **Upgrading an existing daemon?** Back up the database and workspace
> directory together before enabling [schema 4](#upgrades-and-recovery).
> Older daemons cannot open the upgraded database.

## Try it locally

Stop any quickstart daemon on port 8787. Run the following from the
repository root. Keep the listener on loopback and use only trusted
repositories and foreground commands. Anyone with access to this daemon
can run commands and delete workspaces. The example needs Git and Python 3
on the command path.

```bash
cargo build --locked -p hocketd
umask 077
data=$(mktemp -d)
echo "$data"
./target/debug/hocketd --database "$data/tasks.db" \
  --workspaces-root "$data/spaces" --worktrees-root "$data/trees" \
  --outputs-root "$data/outputs" --cpu-slots 1 --io-slots 1
```

From a second terminal at the repository root, use Python 3.11 or later.
The example creates its own repository. It needs no API keys.

```bash
env_dir=$(mktemp -d)
python3 -m venv "$env_dir"
. "$env_dir/bin/activate"
python -m pip install ./sdk/python
python sdk/python/examples/workspace.py
```

The [example](../sdk/python/examples/workspace.py) imports a temporary repository,
removes the source, fixes a boundary condition, deletes an obsolete file and
adds a test. It prints the diff, checks the result in a second task, then
forks the reviewed revision to try another edit. It adds a test to the
parent and verifies the merged files in a third workspace. Look for
`Verified merged tree`. The example deletes all three workspaces on exit.
Merge needs Git 2.38 or newer on the daemon host.
Stop the daemon with Ctrl-C. The printed data directory still contains
the database and logs. To test recovery across a restart with a changed
source branch, run the integration test.

```bash
cargo test --locked -p hocketd --test durable_tasks workspaces::check_reviewed_tree
```

## Client contract

All routes below are under `/v1`. See the [complete schemas](../openapi.json).
The daemon returns `501` for workspace operations when the feature is off.

| Request | Result |
| --- | --- |
| `POST /workspaces` with `{"repo":"/path/to/repo","base_ref":"HEAD"}` | `201` with `id`, pinned commit `base`, initial revision `head`, `expires_at_ms` and `retained_bytes`. Use a local path visible to the daemon. |
| `POST /workspaces/{id}/fork` with `{"revision":"<retained revision ID>"}` | `201` with a new workspace at the selected tree. Use its new `id` and `head` together. |
| `POST /workspaces/{id}/merge` | [Three-way merge](#merge-a-fork) from the source `id` onto a destination revision. `201` returns `workspace` and the merged Git `tree`. Conflicts return `409`. |
| `POST /workspaces/{id}/tasks` | `202` with the usual task ID and state. Read logs, follow events and cancel via [task routes](reference.md#http-api). |
| `GET /workspaces/{id}` | Current head, base, expiry in Unix milliseconds and [distinct blob bytes](#storage-limits) retained. |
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

## Fork a retained revision

![Parent r1 was approved before the parent advanced to r2. Forking r1 creates f0 with identical files. Saving f1 leaves r2 intact.](images/workspace-fork.svg)

Here `r1` is the revision the reviewer saw. The parent has since moved to
`r2`. Keep the pair of workspace ID and saved revision ID with the review.
Use the actual IDs returned by the API in place of the diagram labels.

This excerpt uses the [example's `completed` helper](../sdk/python/examples/workspace.py)
to wait for the terminal event. The input `task` is the completed save
that produced the reviewed change.

```python
reviewed = task["workspace"]["saved"]["revision"]  # r1
child = await client.fork_workspace(parent_id, reviewed)
trial = await client.create_workspace_task(
    child["id"],
    {
        "revision": child["head"],  # f0
        "commands": ["echo ready > readiness.txt"],
        "include_new": ["readiness.txt"],
        "save": True,
    },
)
result = await completed(client, trial["id"])
revision = result["workspace"]["saved"]["revision"]  # f1
print(await client.get_workspace_diff(child["id"], revision))
```

The resulting diff includes the reviewed changes **and** `readiness.txt`
because the comparison point is the original imported commit. When you're
done with the trial, call `await client.delete_workspace(child["id"])`.
Deleting the parent also leaves the child usable after restart.

The child has its own writer, revision IDs, quota and lifetime. Forking
consumes one workspace and its first revision. Each successful call creates
a new child, so avoid automatic retries. An unknown, expired or deleted parent
or a revision outside that parent returns `404`.

The child starts with exactly the selected files, even while a writer is
working on the parent. Other parent revisions stay private.

Hocket compares the selected Git tree with the read-only base, skips
identical subtrees and rebuilds the changed paths in a private object store.
It verifies the resulting tree ID before publication. The operation needs
no task checkout or original source repository. The child pays for the
base plus each distinct extra blob in the selected tree. An older standalone
workspace can require a one-time import of its base into shared storage.
See [fork latency and private bytes](#fork-cost-on-linux) for measurements
on an existing shared base.

## Merge a fork

While a child tries a fix, the parent may gain new tests. To keep them,
merge the child's saved revision `f1` onto the parent's selected `r2`.
Use the child's starting revision `f0` as the common ancestor. The result
has a new ID. The diff shows only what changed relative to `r2`.

```python
merged = await client.merge_workspace(
    child["id"], revision,             # f1
    base_revision=child["head"],       # f0 from the fork response
    onto_id=parent_id,
    onto_revision=parent_revision,     # r2
)
candidate = merged["workspace"]
wid, rev = candidate["id"], candidate["head"]
print(await client.get_workspace_diff(wid, rev))
check = await client.create_workspace_task(
    wid, {"revision": rev, "commands": ["python3 -B check.py"]},
)
await completed(client, check["id"])
```

The [runnable example](../sdk/python/examples/workspace.py) also cleans up
the result. For HTTP, send `revision`, `onto_id` and `onto_revision` in
the request body. The optional `base_revision` belongs to the **source**
workspace. Omit it to merge the cumulative change since that workspace's
original imported commit. For a fork, that may include edits made before
the fork. Use snapshots of the same project and the same Git object format.
The caller selects the common ancestor. Hocket does not infer ancestry from
workspace history or move either input head.

The daemon runs `git merge-tree --write-tree` in a private Git store with
rename detection disabled and default conflict handling. No worker task
or checkout is needed. On conflict, `409 workspace_conflict` lists up to
20 affected paths in `detail` and publishes nothing. Resolve the overlap in
a separate trial and retry with the saved revision. A clean merge still
needs tests. Only the client decides whether to apply the result.

When the destination revision equals its pinned import, the result can
share that base. Otherwise Hocket imports the selected destination files
as a new immutable base. The usual workspace count and byte limits apply.
A successful retry creates another workspace. Keep its ID for cleanup.

## What survives

Hocket imports the pinned commit and its file tree into a shallow Git
repository. Workspaces created from the same commit in the same store
read that base through Git alternates. The daemon never publishes edits
to the base. Each workspace has its own objects, refs and head. Different
commits retain their own identities even when they share file contents.

Each task gets a detached checkout with the index at the base. Saved changes
appear as ordinary working directory edits. A save captures
the final files, including executable bits and deletions. Git staging, local
commits, hooks, filters, empty directories, task logs and the task's home
directory stay out of the snapshot.

### Cross-commit storage

Every new base first imports and verifies its own objects. Hocket then
uses Git object IDs and pack checksums to find matching files in live
bases of the same object format. It compares sealed files byte for byte
before sharing an inode. Each base keeps its own name for the file.
Removing one base leaves the others usable, even after a daemon restart
or removal of the source repository. The last unlink frees the object.

This works for loose objects and matching pack files. On Linux a new base
with at least 1,024 distinct file blobs groups them by the first hexadecimal
digit of the blob ID. Trees go into a separate pack. A one-file edit
typically changes one or two of the sixteen blob packs and the tree pack.
A large rewrite or different compression can leave fewer matches. Existing
single-pack bases remain readable. There is no background repacking.

Up to four workers write independent packs, reusing compressed entries
and expanding deltas. Hocket verifies each checksum, recomputes object IDs,
checks the index and rebuilds the root tree. Only the daemon's read-only
objects can share hard links. The source repository and each command's
writable files keep independent inodes. Allow temporary room for the new
import before deduplication. [Logical quotas](#storage-limits) still apply.

### Shared build cache

Run `cargo build` in a workspace, save an edit to `src/lib.rs` and run
`cargo build` again. Once the first task finishes cleanup, the next one
can start with a private copy of its compiler files. A fork or a newly
imported commit with the same build inputs can do the same. Cargo and
rustc still decide what to compile. No compiler wrapper, shared writable
target directory or `sccache` is required.

| Single workspace command | Eligible files |
| --- | --- |
| `cargo build`, `cargo check`, `cargo test` | Cargo's compiler probes, existing rustc work files under `target/{debug,release}/incremental/` and eligible registry dependencies. Plain `cargo build` can also reuse unchanged local libraries as described below. |
| `zig build` | Local `.zig-cache/` entries outside `tmp/`, for the same pinned base and revision tree. |

**Which edits can reuse a build?** The command must match exactly. For
Cargo, contents of existing non-executable `.rs` files under a `src/`
directory may change, excluding `build.rs` and paths under `.cargo/` or
`vendor/`. File paths, modes and all remaining tracked inputs must match.
Adding a module, editing a manifest or changing a tracked lockfile starts
a separate entry. Cross-commit reuse requires both bases to have been
imported from the same Git common directory during this daemon session.

**What gets rebuilt?** Cargo runs on every request. Hocket omits top-level
binaries and local build-script outputs. It can restore registry artifacts
and fingerprints when the root `Cargo.lock` identifies registry-only names
with checksums. Cargo can generate that lockfile. Hocket leaves dependency
resolution and incremental compilation settings alone. Without incremental
files it keeps no Cargo cache.

**Which local libraries qualify?** Consider a workspace with `app` and `leaf`.
If you change only `app/src/main.rs`, plain `cargo build` can reuse the
compiled library for `leaf`. If you then edit `leaf/src/lib.rs`, Hocket
omits that library and its fingerprints. Its private rustc incremental
files are still available for rebuilding.

This shortcut requires Cargo's per-unit `build/<package>/<hash>` layout,
a unique local package in the lockfile, a matching top-level directory,
`src/lib.rs` and no `build.rs`. Hocket checks the dependency file against
the member's pinned source blobs and accepts only dependencies it can
match to registry library fingerprints. The manifest and Rust sources
of that member must match the destination revision. Ambiguous units and
unsupported layouts skip local library reuse.

Hocket skips pipelines, command lists, explicit custom output paths,
tasks with `include_new`, and projects that track the output directory.
Ordinary Git worktrees and developer build directories are untouched.

Rust compiler output can depend on the absolute checkout path. For an
eligible build Hocket uses a directory named `build-<uuid>/repo` under
the worktree root. A later build can reuse the name only after deletion
and the database cleanup acknowledgement. Every use creates a fresh
checkout with a new ownership record. If the name is busy, another build
starts cold in its own directory without waiting. Task IDs, logs and
task-local home directories stay independent.

Hocket retains the first successful build for a compatible set of inputs.
Subsequent edits reuse this immutable starting point. They do not accumulate
another full target directory per revision. A long series of edits can
therefore rebuild more than a single continuously updated target directory.
A hit prepares private copies alongside source checkout. On APFS, large
complete entries can use one directory clone. Partial restores and Linux
use individual file clones or copies. Hocket verifies the file list for a
directory clone and checks each file's SHA-256 before installation. A
missing, damaged or oversized entry leaves the task with a fresh checkout.
The cache skips links outside the output tree and does not follow symlinks.

The daemon keeps up to eight entries with a combined payload limit of
1 GiB or `--workspace-max-bytes`, whichever is lower. Each scan allows
32,768 paths and checks disk headroom against `--min-free-bytes`. Concurrent
builds may start before capture finishes. Restart, eviction and retirement
of the last workspace on the base discard cached build files. Budget for
metadata, temporarily staged files and active builds separately. This cache
can add disk usage to an idle daemon. It never stores a task result.

#### Private hot workspaces

After a successful Cargo build, Hocket can prepare two parts of the next
checkout in advance. Keep running the same command. For example, run
`cargo build`, save an edit to a tracked Rust file, then run `cargo build`
on the new revision.

1. The edit takes a clean source copy for that workspace ID and exact Git
   tree. The daemon creates a new index and Git metadata. A sibling fork
   cannot consume the parent's copy. No untracked files, modified sources
   or hooks from the preceding command carry over.
2. The next compatible build can take a private, preverified compiler tree
   by rename while the daemon checks out the edited sources. A changed
   local library still requires the filtered restore described above.
   Each copy goes to one task. Commands never share a writable `target`.

Build cleanup prepares only the sources from the pinned Git tree. When
a task saves tracked edits without adding new files, a spare maintenance
permit lets Hocket start copying and verifying the immutable compiler
cache while the editor runs. Edit cleanup waits for this work. Only a
successful edit with acknowledged cleanup and enough remaining cache
space can publish the copy. A build with no intervening edit avoids this
speculative compiler copy.

The daemon checks the entire prepared file and directory inventory again
before handoff, including inode, size, mode, link count and change times.
An uncertain timestamp or a missing or modified file sends the checkout
through the normal restore path.

This optimization trades idle space and background I/O for shorter waits.
It requires the same filesystem for the store and task roots, a current
revision on the original base, and at least 16 compiler files totaling
1 MiB or more. Each eligible cache entry can hold one prepared compiler
tree and up to four workspace-specific source copies of at most 4,096 files
and 16 MiB each. These bytes count toward the same cache limit. The daemon
can skip preparation under contention or low disk space. With
`RUST_LOG=hocket::timing=debug`, look for `workspace hot source restored`
and `workspace hot target restored` to check actual reuse.

### Checkout and save costs

When the storage and task roots support file cloning, Hocket can also build
a shared, uncompressed copy of the imported tree. When another base has
the same blob, Hocket can clone its file even after a rename. It checks the
bytes against Git and sets the mode from the new tree. On APFS it clones the
directory with `clonefile`, then removes paths that changed or disappeared.
On Linux it issues [FICLONE](https://man7.org/linux/man-pages/man2/ioctl_ficlone.2.html)
for each unchanged regular file. Linux skips this extra copy for trees of
at least 1,024 files when retained blob bytes per path are at most 16 KiB.
This estimate uses the existing quota count, so retained history can affect
the choice. Both paths enforce the same quota and restore the same revision.
The daemon checks the actual roots at startup.
Unsupported clones and cross-device checkouts use managed Git data.
Neither path hard-links writable files. The daemon creates a new Git index
at the base commit for every task.

The checkout cache holds only the original tree. Hocket reads changed paths from
the requested revision and checks that cloned blobs still exist in Git.
Restart discards complete and partial caches and rebuilds on demand. Allow
space for one extra working copy per cached commit, plus any data the
task changes. For trees of at least 1,024 files, Linux can use up to
four workers to create files, including on filesystems without reflinks.

On Linux, large direct checkouts can reuse decoded blobs from one shared
base and a serialized Git index built from its original tree. Each task
gets its own writable index file. If the index size estimate exceeds
4 MiB, Hocket rebuilds the index for each checkout. The cache holds at
most 128 MiB of index and blob data across all sessions. Budget separately
for the lookup table, allocator overhead and active checkouts.

Only blob IDs from the original tree qualify. Hocket verifies each blob
before sharing it and checks the tree ID and every pack and index before reuse.
Retiring the last workspace on that base releases the cache. Linux uses
up to four writers for large direct checkouts. Each occupied maintenance
slot reduces that limit by one to leave room for saves and cleanup.

For direct Linux task checkouts of at least 1,024 files, each writer
takes up to 256 paths at a time. The planner targets 2 MiB of already
decoded content per batch. Larger cached files get their own batch.
Uncached files count toward the path limit only, so planning needs no
extra disk reads. Writers can claim more work as soon as they finish a
batch. A slow batch leaves the others free to progress.

Writers check maintenance activity between batches and resize the group
when the budget changes. On OverlayFS the daemon also shares remaining
CPU capacity among large direct checkouts and saves on the task root
(`--worktrees-root`). Each checkout keeps at least one writer even when
both maintenance slots are busy. The two-slot limit still applies at handoff.

A writer records file identity, size, mode, mtime and ctime before commands
start. The parallel Linux path takes these readings from the open file
descriptors before closing them. On save, the scan looks up the original
blob and its metadata together. Paths left in the table are deletions.
A match can reuse the prior blob only when its ctime is strictly earlier
than the final index write on the same device. Ambiguous timestamps,
replacements and metadata changes force a reread. The scan still checks
file types, link counts, new paths, deletions
and the size of the complete revision. Only changed tree paths need editing.
Treat the daemon's private files as off limits to commands and other writers.

Small UTF-8 text edits use an in-process unified diff with full object IDs.
Changes involving attributes, additions, deletions, mode changes, quoted
paths, missing final newlines, binary data or more than 128 changed entries
or 256 KiB of input use Git. Both paths enforce the 1 MiB response limit.
Use the revision ID to reproduce a review. Hunk formatting can vary.

Use UTF-8 relative paths. List up to 128 newly created regular files in
`include_new`. Previously saved additions carry forward automatically.
Unlisted additions count toward `omitted_files`. An explicit addition that
is missing or ignored by Git fails the save. Submodules, special files,
nested Git metadata and hard-linked saved files are unsupported. A file
may occupy up to 64 MiB. The checkout scan allows 100,000 entries.
Remove bulky build output before saving.

### Tracked symbolic links

A checkout preserves Git mode `120000` and the exact relative target.
For example, Kubernetes can keep `Makefile -> build/root/Makefile` and
`cluster/gce/ubuntu -> gci`. Edits through a link change the target file.
Review and read the file by its tracked path.

- Targets must be UTF-8, at most 4,096 bytes, and name a regular file
  or directory in the same Git snapshot. Leading `./` and `../` steps
  are allowed within the tree. Absolute paths, Git metadata, dangling
  links, link chains and parent steps after a name are rejected.
- A save can change the target's contents. Adding, removing, replacing
  or retargeting a link, or leaving it dangling, fails the save and
  keeps the previous revision. The link text counts toward the logical
  byte limit. Repeated blobs follow the normal history accounting.
- Hocket stores link text in Git and installs links only in the private
  checkout, after writing regular files and the index. Trees with links
  skip compiler cache reuse and private hot copies. Commands still
  require a trusted host. The snapshot checks do not isolate processes.

### Storage limits

The [`--workspace-max-bytes` flag](reference.md#daemon-flags) defaults to
1 GiB. The daemon applies it to two quantities independently.

| Field | How bytes count |
| --- | --- |
| `retained_bytes` | Sum of uncompressed sizes of distinct Git blobs across the workspace's published revisions. Each workspace pays for its own base once, even when the files are shared on disk. |
| `workspace.saved.bytes` | Total logical size of every file in that revision. Two paths with identical contents count twice here. |

Editing one byte in a 1 MiB file adds 1 MiB to history if the result is
new. Renaming a file, changing its executable bit or reverting to retained
content adds zero. Deleting a file leaves its old contents available to
earlier revisions. Budget separately for checkouts, caches, metadata,
logs and temporary writes. Neither counter measures physical disk use.

By default the daemon retains up to 128 workspaces, each for 24 hours from
creation, with at most 256 revisions including the initial revision. New requests stop
at expiry. An admitted task pins its input until it finishes. Expired
workspaces are collected at startup, before creation and every 30 seconds.
Deletion and expiry remove private state first. Only the last workspace
using a base releases its links, checkout cache and build cache.

### Upgrades and recovery

Use a private (0700), initially empty workspace root separate from the source,
task roots and database. Stop the daemon and back up the database and
workspace root together before upgrading. Keep the same paths, working
directory and task roots when you restart.

Enabling workspaces upgrades SQLite to schema version 4. On a version 2
store the first start walks published trees to rebuild quota usage. Allow
extra startup time for long histories. Existing workspaces keep standalone
objects and retain their revision IDs. New workspaces share bases. A missing
object needed for migration aborts the upgrade. Older daemons cannot open
the upgraded database. To roll back, restore the matching backup.

On startup, workspace-enabled daemons also create an additive
`workspace_trials` table in the version 4 catalog. It stores the group,
trial name, checkout path, captured HEAD and tree, and the chosen source
revision for a merge. Deleting the workspace also removes this row.

The upgrade assigns provisional revision IDs to outstanding writers.
Startup still reads older `pending` files. It keeps published revisions
and removes private refs left by interrupted saves.

A task can stay in `running` with no command slots while it saves. Saves and
cleanup share two background permits. On Linux a successful command needs
a permit before it can release its slots and publish a revision. It keeps
that permit through removal and the database acknowledgement.

On OverlayFS, if both permits are busy, the writer starts the snapshot
on its existing CPU and I/O slots while it waits in the same FIFO queue.
If the permit arrives first, it releases those slots and finishes saving
in the background. If the snapshot finishes first, it stays private until
handoff. Cancellation and deadlines still wait for an in-flight save to
return and leave the head unchanged. Other Linux filesystems wait for a
permit before starting the save. Other hosts can save on the original slots
if both permits are busy. Wait for the terminal event and check
`workspace.saved` before using the new revision.

On macOS with clone-capable storage, an ordinary task can borrow up
to two extra removal slots when both maintenance slots are busy. The
combined limit is the smallest of four, configured CPU slots, configured
I/O slots and half the available CPUs, with the original two slots as a
floor. Only disposal of a private checkout qualifies. Saves, build-cache
work and preparation still share the original two permits. The worker
keeps its permit through verified removal and database acknowledgement.
Shutdown waits for every worker.

On Linux, shutdown releases an idle decoded base cache alongside the final
removals. The scheduler joins both before reporting that it stopped.
An active reader keeps its cache. The durable Git objects stay on disk.

On an OverlayFS task root with at least four CPUs, a cleanup slot may use
one helper to remove independent subdirectories of a retired checkout.
This requires procfs and at least 16 eligible subdirectories. The helper
stops claiming work when it sees a large direct checkout or save in progress.
While it finishes a subtree, checkouts count the helper against their
writer budget in addition to the primary cleanup worker.
Hocket pins the parent directories, checks ownership again after pruning
and runs the normal recursive removal before acknowledging cleanup in
SQLite. A missing helper or an incomplete pass leaves the remaining work
to the normal removal path. Retained workspace stores use the normal path.

On OverlayFS, a save with at least 1,024 tracked files participates in
the same worker allocation as a large checkout. Writers recalculate
their share between batches, with at least one writer per checkout.
The share returns when staging finishes, including on error. The main
cleanup thread keeps removing files throughout.

The large Linux checkout divides sorted batches into four contiguous ranges
and takes one batch from each range in turn. This spreads concurrent file
creation across the tree when a single directory spans many batches.
The order stays fixed even if the number of writers changes. Metadata
returns to path order before Hocket uses it to detect edits.

During large direct Linux checkouts each writer keeps one parent directory
open while creating adjacent siblings. It uses `openat` with exclusive
creation for each file and takes metadata from the descriptor it wrote.
This saves repeated path traversal before the command's first read.

When saving at least 1,024 tracked files on Linux with four or more CPUs
and multiple top-level directories, the caller can share the scan with
one helper. On OverlayFS the helper yields between directories if another
large checkout or save starts. The caller joins the helper and drains
any remaining directories before checking deletions. Both workers share
one entry limit and their combined byte count must fit the tree quota.
Tracked paths already validated in the original tree still get fresh file
type and metadata checks. New names go through the full path policy.

The writer reserves a private revision ID in the same SQLite transaction
that admits the task (`synchronous=FULL`). Linux uses that durable record
for recovery, saving a separate marker file and directory sync. The walk
retains only paths and metadata for potential changes. Hocket opens one
candidate at a time and checks its identity and timestamps before and
after reading.

Before publishing, Hocket syncs new Git objects, the private ref and their
directories. On Linux it can ask the kernel to start
[writeback](https://man7.org/linux/man-pages/man2/sync_file_range.2.html)
on up to eight loose objects at a time. Each open file still requires a
successful `fsync`. If hints are unavailable the same syncs run directly.
On macOS it orders the recovery marker before new writes, syncs
the changed files and directories on one device and requests one final
[device flush](https://github.com/apple-oss-distributions/xnu/blob/main/bsd/man/man2/fcntl.2)
per synced object store or save. A failed sync stops publication. Other
systems retain the per-file and per-directory syncs.

One SQLite transaction records the revision, parent and new blob charges,
advances the head, clears the reservation, marks the task complete and
releases the writer.
Terminal events follow that commit.
A failed or cancelled task publishes no revision. Its provisional ID stays
in the catalog until restart or a retry cleans up the unpublished pin.
Successful checkout cleanup
runs separately. Restart reconciles unpublished pins and pending cleanup.
Missing objects cause explicit failures.
[Durable task recovery](reference.md#durable-tasks) applies to interrupted work.

A surviving process in the command group blocks saving and leaves the checkout
for inspection. Commands that detach, start a new session or modify the
daemon's files directly are outside the trust model. Check for surviving
writers after a crash. These workspaces provide no sandbox, remote replication
or process restore. A fork copies saved file state only.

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

There are two clocks. **Fork latency** ends when the new workspace is ready
to accept a task. **Time per fix** includes running commands, restoring files
and checking the result. The two tests use separate repositories and daemons.

#### Fork cost on Linux

The [fork benchmark](#measure-fork-latency-and-private-storage) used
the unmodified Go 1.23.4 source tree (13,244 files). After the first import
it saved an edit to `src/runtime/runtime-gdb.py`, advanced the parent again
and forked the earlier revision. Each row reports 20 serial loopback API
calls per filesystem. The daemon had already imported the shared base.

| Operation | ext4 median / p95 | OverlayFS median / p95 | Median private bytes, ext4 / OverlayFS |
| --- | ---: | ---: | ---: |
| Create another workspace at the same commit | 3.69 / 5.67 ms | 7.50 / 71.63 ms | 434 / 431 |
| Fork the initial revision | 3.37 / 5.57 ms | 9.10 / 76.10 ms | 434 / 431 |
| Fork the reviewed edit | **9.41 / 13.44 ms** | **14.60 / 38.14 ms** | 32,061 / 32,058 |

The first import took 341.10 ms on ext4 and 478.54 ms on OverlayFS
(one observation each). Every fork received a new ID. The driver removed
the parent and source, restarted the daemon, edited one child and confirmed
that its siblings still had the reviewed diff. Those checks and the next
task's checkout are outside the API timer.

**Budget for both storage and quota.** Private bytes sum file lengths in
the new workspace directory, excluding the shared base, SQLite and filesystem
allocation overhead. On ext4 a reviewed fork had 32,061 private bytes but
charged 119,104,968 bytes against its [quota](#storage-limits). The child
still needs the base (119,089,148 distinct blob bytes) and the edited file
(15,820 bytes). A larger change can require substantially more space.

#### Go source tree

Two sessions used a full checkout of [Go 1.23.4](https://github.com/golang/go/tree/194de8fbfaf4c3ed54e1a3c1b14fc67a830b8d95)
with 13,244 upstream files (121,823,525 bytes) and a 225-byte `rules.py`
fixture. Each edit changed one comparison in the fixture. A fresh task
tested the accumulated fixes. An untimed check repaired a deliberately
broken bound in `src/runtime/runtime-gdb.py`, restarted the daemon with the
source unavailable, checked five indices and reproduced the upstream Git
tree. No Go build or external model ran.

The following runs used [`5809d60`](https://github.com/yorkiemakoto/hocket/commit/5809d609172fdd9ed16843d124b4359fb1ffccab),
the code merged in [#47](https://github.com/yorkiemakoto/hocket/pull/47).
Compare client-managed files with saved revisions **within each row**.
The two jobs ran on different hosts.

| GitHub run | Client ms/fix | Workspace ms/fix | Relative time | Block 1 | Block 2 |
| --- | ---: | ---: | ---: | ---: | ---: |
| [ext4](https://github.com/yorkiemakoto/hocket/actions/runs/52589050792) | 509.7 | 367.6 | −27.87% | −26.64% | −29.10% |
| [OverlayFS](https://github.com/yorkiemakoto/hocket/actions/runs/52589060008) | 1,098.4 | 1,023.2 | −6.85% | −1.92% | −11.84% |

Each path completed 40 verified fixes across four fresh daemons. Divide
total workspace seconds by total client seconds and subtract one. Negative
values mean less wall time with workspaces. Both blocks on each host met
the +5% target. Each leg ended with an empty cleanup queue. This describes
a small edit on a large tree. It cannot predict a full build or sustained
load. See the [checkout and sync comparison](comparison.md#saving-fixes-across-tasks)
and [offline calculations](#check-the-linux-results-offline).

<details>
<summary>Earlier APFS and Linux runs, including the Linux overhead before the checkout changes</summary>

| Host and build | Client s/fix | Workspace s/fix | Overhead | Two block results |
| --- | ---: | ---: | ---: | ---: |
| APFS, a90ca94 | 1.9665 | 1.7386 | −11.59% | −14.85%, −8.18% |
| APFS, 8f4926b | 2.7877 | 2.1431 | −23.12% | −31.58%, −15.02% |
| Linux, a90ca94 | 0.4667 | 0.7776 | +66.61% | +73.66%, +59.54% |
| Linux, 8f4926b | 1.0954 | 1.4921 | +36.21% | +52.07%, +17.52% |

The first block ran client, workspace, workspace, client. The second
block swapped the arms. Each leg used a fresh release daemon with SQLite,
one CPU slot and one I/O slot. Each path completed 40 verified fixes (80
tasks per path). The ratio compares total wall time per verified fix,
including startup, both workspace creations, diff retrieval or client
persistence and shutdown with cleanup drained. The client needs the
original repository throughout the run.

The second workspace used the same pinned commit. Build `a90ca94` imported
it twice. Build `8f4926b` shared the base and charged for new content on
save. Each median below covers four calls.

| Host and build | First creation | Second creation | Files retained under workspace root |
| --- | ---: | ---: | ---: |
| APFS, a90ca94 | 2,049 ms | 2,072.17 ms | 332.0 MB |
| APFS, 8f4926b | 3,288 ms | 9.89 ms | 166.0 MB |
| Linux, a90ca94 | 753 ms | 811.87 ms | 332.0 MB |
| Linux, 8f4926b | 1,259 ms | 2.03 ms | 166.0 MB |

The file totals include the checkout cache and exclude SQLite. They sum
file lengths, so allocated disk blocks and shared extents remain unknown.
All 80 workspace checkouts on each host used cloning. Each of the 40 saves
reused 13,244 unchanged blobs. At most 3 completed checkouts awaited
cleanup at handoff on the Mac and 2 on Linux. Both drained at shutdown.

In these older runs APFS met the 5% overhead goal in both blocks. Linux missed it in both.
Excluding both creation calls still leaves **+24.75%** overhead on Linux.
The shared base saves a second import. Linux still creates each unchanged
file on every checkout. Linux verification tasks took 1,129 ms at p95
from submission to first read after subtracting queue time, compared with
489 ms for the client.

Both paths took longer in absolute terms in the second run on each host.
Compare paths within each row. The smaller relative overhead alone cannot
establish a speedup across builds.

An earlier run of `a90ca94` measured −14.44% on APFS and +46.36% on Linux.
Before copy-on-write, `dfbfb2c` measured +124.03% and +208.99%, respectively.
The tables above use fresh controls for both builds. In a separate Linux
cross-device check, ten edits and ten verification tasks succeeded without
cloning.

**History check.** With the same Go fixture and the default 1 GiB quota,
the old build rejected save 8. After migration the same workspace reached
save 12. A new workspace also retained all 12 edits. Each replaced
`rules.py` with a distinct 230-byte version. Total quota usage grew from
119,089,373 to 119,092,133 bytes. Both hosts restored revisions 1
and 12 after restarting without the source. Deleting the writer left
its sibling readable. Deleting the sibling released the shared base.
This separate check contributes no timings to the table.

The Mac ran macOS 27.0 on Apple silicon with APFS. Linux 7.2.11 ran
in a local arm64 VM with an
XFS-backed OverlayFS, a four-CPU container quota and a 2,900 MiB memory limit.
Compare the two paths within each row. The two blocks describe run-to-run
variation and give no guarantee about other hosts, filesystems, larger
edits or sustained load.

</details>

#### Prepare a local Go checkout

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

#### Measure fork latency and private storage

The [fork driver](../scripts/bench/workspaces_fork.py) uses the unmodified
[Go clone](#prepare-a-local-go-checkout). It times one first import, saves a comment in
`src/runtime/runtime-gdb.py`, then moves the parent head forward again.
It rotates and reverses three operations over 20 rounds. Each call either
creates another workspace on the same commit (`reuse`), forks the initial
revision (`fork_base`) or forks the earlier edit (`fork_edit`).

```bash
python scripts/bench/workspaces_fork.py "$work/fork.json" --go "$work/go"
python scripts/bench/workspaces_fork.py "$work/fork.json"
```

The table reports serial loopback API latency and private file lengths.
The latter exclude shared objects, SQLite and filesystem allocation overhead.
Diff checks, task checkouts and cleanup are outside the timer. After removing
the parent and taking the source offline, the driver restarts the daemon,
edits one fork and checks that a sibling still has the reviewed version.
The Linux workflow retains these results alongside the two-build comparison.

#### Check the Linux results offline

[workspace-linux.jsonl](workspace-linux.jsonl) contains timing extracts
from the [ext4 job](https://github.com/yorkiemakoto/hocket/actions/runs/52589050792)
and [OverlayFS job](https://github.com/yorkiemakoto/hocket/actions/runs/52589060008).
Each job has 16 legs. Legs 1–8 and 9–16 are the two blocks. Each leg
records the time for ten fixes. The `head` build is `5809d60` in both jobs.
The `base` build is `fafbebd` on ext4 and `e232d35` on OverlayFS.

The four extra records per job contain the fork driver's call durations
and byte counts grouped by operation. Private and retained bytes were
constant within each operation. From the repository root, use Python 3
to check the per-fix means and the edited fork's 19th fastest call of 20.

```bash
python3 - <<'PY'
import json, statistics
from pathlib import Path
rows = [json.loads(line) for line in Path("docs/workspace-linux.jsonl").read_text().splitlines()]
for fs in ("ext4", "overlayfs"):
    head = [r for r in rows if r["fs"] == fs and r["build"] == "head"]
    def ms(arm):
        legs = [r for r in head if r["arm"] == arm]
        return 1000 * sum(r["seconds"] for r in legs) / sum(r["fixes"] for r in legs)
    client, saved = ms("client"), ms("workspace")
    calls = next(r["ns"] for r in head if r["arm"] == "fork_edit")
    print(fs, f"ms/fix {client:.1f} → {saved:.1f} ({saved/client - 1:+.2%})")
    print(f"fork median {statistics.median(calls)/1e6:.2f} ms, p95 {sorted(calls)[18]/1e6:.2f} ms")
PY
```

To check the [latency chart](comparison.md#saving-fixes-across-tasks),
select OverlayFS `workspace` legs and pool each metric separately by build.
Take rank 76 of 80 for `materialize_us`, `checkout_us`, `first_ns` and
`cleanup_us`. Take rank 38 of 40 for `diff_ns`, `save_us` and `sync_us`.
`first_ns` and `diff_ns` are elapsed intervals. Convert nanoseconds to
milliseconds by dividing by 1,000,000 and microseconds by 1,000.

#### Compare two Linux builds

The [Linux workspace regression](../.github/workflows/workspace-linux.yml)
uses one Ubuntu runner for the PR base and head. It interleaves the builds
and reverses their order in the second block. Each build runs 40 verified
fixes with client-managed persistence and 40 with workspaces. Check both
block results before interpreting a change in the mean. The action checks
correctness and reports the 5% target separately from CI status.

With the Python SDK installed and the Go clone above, run the same experiment
on Linux with two release binaries. The output directory must be fresh.

```bash
python scripts/bench/workspaces_linux.py "$work/linux" --go "$work/go" \
  --base /path/to/base/hocketd --head /path/to/head/hocketd
```

The action keeps per-run JSON, build identities and the summary for 14 days.
To recompute the table without starting a daemon, pass only the extracted
artifact directory to `python scripts/bench/workspaces_linux.py`.

#### Run on OverlayFS

Open [Actions → Benchmark](https://github.com/yorkiemakoto/hocket/actions/workflows/benchmark.yml),
choose **Run workflow**, select the revision to test and set **mode** to
`overlayfs`. The default `workspace_base` is `f78e5dd`, just before the
OverlayFS change. To isolate the changes to file writing and cleanup
contention, compare with `e232d35` and set `ref` to the branch under test.

```bash
ref=main
gh workflow run benchmark.yml --repo yorkiemakoto/hocket --ref "$ref" \
  -f mode=overlayfs -f workspace_base=e232d358ccaa15b5ee294c9458df395bc4ed9093
```

Both release binaries run in the same offline Ubuntu container (4 CPUs,
2,900 MiB). The driver copies inputs into the writable layer and checks the
filesystem at both temporary directory locations before starting. Mounted
folders carry inputs and results only. This measures fresh checkouts and
their removal in the upper layer. It does not measure copying existing
files up from a lower layer. The normal PR run stays on the host filesystem.

Read the job summary and download `overlayfs-workspaces-<attempt>` within
14 days. Check `environment.txt` for the actual filesystem, limits and
binary hashes. `runner.txt` describes the host. Recompute both tables from
the extracted directory with the Python SDK installed.

```bash
python scripts/bench/workspaces_linux.py results --require-overlayfs
python scripts/bench/workspaces_fork.py results/fork.json
```

Use **both** head blocks to judge the +5% target against the head's own
client. The base-to-head change compares only the two workspace paths.
Check first-read p95, peak pending cleanup at handoff and shutdown time
together. Moving work into checkout or shutdown still costs wall time.
When both builds report checkout stages and cleanup, compare file writing
and removal within each 40-checkout block. Their durations can overlap.
Batch counts depend on cache contents and the batch size used by each
build. Use time per checkout for cross-build comparisons.
The raw `overlay_batches` arrays hold counts for one through
four writers in that order, one array per large direct checkout. Older
recordings can still report time spent waiting before checkout. The
separate fork test verifies revision isolation and recovery.

First read spans submission through the command's first read across 80
workspace tasks per build. The report also subtracts each task's queue
time before ranking. That interval still includes command startup. Checkout
covers revision lookup, tree listing, writing files and Git setup, including
baseline capture for writers. The report shows the actual task at the
first-read p95 alongside independently ranked stage times. Do not add the
percentiles. Save scans cover only the 40 edits. `scan_files` includes
omitted regular files and `helper_files` counts the subset the helper saw.

To compare save-aware scheduling with the earlier checkout policy, set
`workspace_base` to `ef6710d7336a841eda1760e9499e4e3de5992fd3`.
Edit handoff runs from command exit through retrieval of the saved diff.
The report splits it at the terminal event observed by the client. The
second interval includes reading the log. The diff request is also shown
separately. Each p95 uses the nearest rank across 40 edits per build.
The daemon records staging time (`save_us`) and the wait for a background
permit (`maintenance_wait_us`). They can overlap, and their percentiles
refer to independently ranked observations.

For builds with stage timings, the report shows individual p95s and the
stages of the single edit at the handoff p95. Use the latter to investigate
one slow handoff. Preparation spans any separate marker sync and the
checkout walk. On Linux with schema 4 the separate marker time is zero.
The wall time includes the admission transaction. The writeback count
measures accepted requests. It cannot tell how much data reached disk.
Tree work includes candidate reads, quota accounting and the provisional
pin. Sync covers the changed objects, ref and directories. The terminal
transaction reports its lock wait, writes and commit separately. Adding
independently ranked p95s would mix different tasks.

The driver keeps timing through observed process exit (`shutdown_s`).
`drain_us` measures the scheduler wait after HTTP connections drain.
Each saved-workspace task records directory removal (`cleanup_us`) and
its database acknowledgement (`ack_us`). These intervals can overlap
other work. Do not add them to the elapsed time. After exit, the driver
also verifies that no durable cleanup entries remain. Older binaries
can omit the internal timings.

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
