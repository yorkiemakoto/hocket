# Try two fixes from Orca with MCP

Give Codex the smallest fix and DeepSeek Harness (DSH) a refactor. Both
see your current files, including edits you haven't staged. Keep working
while they test. Pick one patch, test it with your latest files, then
approve it at your terminal.

Orca handles the conversations and dispatch. Hocket keeps the file
revisions and runs commands. The two clients need only the same daemon
and the IDs below. This workflow uses standard MCP tools and works
independently of the [DSH slash commands](../plugins/dsh/README.md).

> **Trusted local use only.** Commands run as the daemon user **outside
> the client sandbox**. Anyone with access can read files, run commands
> and delete trials. Trial IDs identify workspaces and grant no isolation
> between callers. Keep the endpoint on loopback, review commands and
> patches, and allow only trusted foreground jobs. A command using an
> absolute path can change the real checkout. Keep secrets out of files,
> commands and logs. See [host access](limitations.md#host-access).

## Start locally

Use Linux or macOS, Git 2.38+ and the [build prerequisites](../README.md#quickstart).
Build with the default features from the Hocket repository.

```sh
cargo build --locked -p hocketd -p hocket-cli
export PATH="$PWD/target/debug:$PATH"
umask 077
data=$(mktemp -d)
echo "Keep this data directory for restarts: $data"
hocketd --addr 127.0.0.1:8787 --enable-mcp \
  --database "$data/tasks.db" --workspaces-root "$data/spaces" \
  --worktrees-root "$data/trees" --outputs-root "$data/out"
```

Leave the daemon running. Put the private data directory outside the
project. For long-lived trials use a persistent directory and restart
with the same database, roots and working directory. Keep a workspace
slot free for the merge. The default limit is 128 workspaces with a
24-hour lifetime each.

To reproduce the entire scenario without configuring agents or using
model credentials, run the following from the Hocket repository. The
[script](../tests/mcp_trials.py) uses Python 3's standard library, its own
daemon on an ephemeral port, two independent HTTP clients, a temporary
Git repository and a pseudo-terminal for the real CLI.

```sh
cargo build --locked -p hocketd -p hocket-cli
python3 tests/mcp_trials.py
```

Both initial checks pass. A new test catches the second fix. The script
also verifies a restart, rejected stale checks, a conflict, declined
approval, a changed HEAD, a changed file, a colliding untracked file and
a byte-for-byte unchanged index.

## Connect the two clients in Orca

When using [`--token-file`](reference.md#daemon-access), configure both MCP
clients to send a bearer header through their private connection settings.
Pass the same file path to `hocket --token-file PATH apply-trial` for local
approval. Keep the token out of tool arguments and agent messages.

On the same machine, configure each agent profile you use in Orca with
the Streamable HTTP server `http://127.0.0.1:8787/mcp`. Use one registration
per profile. For a local Codex CLI profile you can register it with

```sh
codex mcp add hocket --url http://127.0.0.1:8787/mcp
```

For DSH, save this as `hocket.cordis.yml` outside the checkout and load
it in the DSH profile you use for the second conversation. For a standalone
run use `dsh web --patch /absolute/path/to/hocket.cordis.yml`.

```yaml
- insert:
    - id: mcp-hocket
      name: '@deepseek-ai/dsh-mcp-client'
      config:
        serverName: hocket
        transport: streamable-http
        url: http://127.0.0.1:8787/mcp
        headers: {}
```

Restart the clients or refresh discovery. Both should see
`hocket_start_trials` and `hocket_list_trials`. A client can prepend its
server namespace. If only the six task tools appear, check the daemon's
workspace flags. Hocket makes no model calls. Each agent's usual provider
charges can still apply.

## Hand off one snapshot

Open two conversations in Orca. Let one reviewer run `hocket_start_trials`
**once** from either client with these arguments, substituting the
absolute root of your project.

```json
{"repo":"/absolute/path/to/project","names":["minimal","refactor"]}
```

The result is an array in request order. Check that the two entries
share `group` and `tree`. Keep each pair of `id` and `revision` together.
Each trial gets its own history, even for identical files. Send only the
appropriate pair to each agent. For example, in a project with a boundary
bug in `capacity.py` and an existing `verify.py`, use these prompts.

**Codex**

> Work only in Hocket trial A at revision A0. Read capacity.py with
> hocket_read_trial. Use hocket_edit_trial for a minimal fix that rejects
> size equal to the limit. Run python3 -B verify.py on the saved revision.
> Return the ID, saved revision, diff, check ID and result. Leave my
> checkout alone.

**DeepSeek Harness**

> Work only in Hocket trial B at revision B0. Read capacity.py, extract
> the capacity check into a helper and fix the boundary. Use Hocket trial
> tools for the edit and run python3 -B verify.py on the saved revision.
> Return the same evidence. Leave my checkout alone.

Replace `A`, `A0`, `B` and `B0` with the returned UUIDs. Here is the first
agent's tool sequence for a two-line function at the start of the file.
Each line shows the arguments to one call.

```text
hocket_read_trial  {"id":"A","revision":"A0","path":"capacity.py"}
hocket_edit_trial  {"id":"A","revision":"A0","patch":"--- a/capacity.py\n+++ b/capacity.py\n@@ -1,2 +1,2 @@\n def accepts(size, limit):\n-    return size <= limit\n+    return size < limit\n"}
hocket_get_task    {"id":"edit-task-id"}
hocket_diff_trial  {"id":"A","revision":"A1"}
hocket_check_trial {"id":"A","revision":"A1","command":"python3 -B verify.py"}
hocket_get_task    {"id":"check-task-id"}
hocket_get_task_logs {"id":"check-task-id","stream":"stdout"}
```

Edits and checks return a task ID. Poll until `status.state` is
`completed`, `failed` or `cancelled`. A completed edit returns `A1` in
`workspace.saved.revision`. Inspect `workspace.saved.omitted_files` and
the diff. Supply `include_new` with relative paths for new files that
must persist. Checks discard writes. Their `workspace.id` and
`workspace.revision` record exactly which files ran. Use `stream: "stderr"`
for errors. Commands receive the [task environment](reference.md#command-environment).

## Review one candidate with your latest changes

While both agents work, edit another function in `capacity.py` and add
`new_test.py` to cover a size above the limit. Run `git add -- new_test.py`
so the new test is tracked. Existing tracked edits can stay unstaged.
Pause writes during each capture and the final application.

Choose a saved revision after reading the candidates' diffs. The reviewer
can use either client for the next calls.

```text
hocket_merge_trial  {"id":"A","revision":"A1","name":"review"}
hocket_diff_trial   {"id":"M","revision":"M0"}
hocket_check_trial  {"id":"M","revision":"M0","command":"python3 -B verify.py && python3 -B new_test.py"}
hocket_get_task     {"id":"combined-task-id"}
hocket_get_task_logs {"id":"combined-task-id"}
hocket_review_trial {"id":"M","revision":"M0","task_id":"combined-task-id"}
```

Use the merge response's new `id` and `revision` for `M` and `M0`.
Hocket uses the starting snapshot as the common ancestor and your
latest tracked files as the destination. The diff covers only the
candidate's contribution. A conflict reports paths, leaves both inputs
intact and publishes no result. Refine the candidate or resolve the
overlap locally, then retry.

Wait for the combined check to complete before review. A successful check
on `A1`, a failed check, or a check on a sibling cannot verify `M0`.
Inspect the command and logs yourself. Hocket verifies the binding and exit
status. You decide whether the check covers the change. Merged trials
reject saves. For another edit, change the original trial and merge again.

## Approve at the terminal

From the original repository root, run the CLI in your own terminal.
Use the full path to the built `hocket` binary if it is absent from `PATH`.

```sh
hocket apply-trial M M0 --verified-by combined-task-id
```

Substitute the three actual IDs. Review the path, command and patch.
Type the full merged revision UUID to confirm. Any other answer declines.
There is no MCP apply tool or unattended confirmation flag.

The CLI rechecks the review, HEAD and tracked file tree, reproduces the
verified tree with a private index and checks the patch before writing.
Changes stay unstaged. The real index, staged content and unrelated
untracked files stay intact. If the checkout moved, merge under a fresh
name and repeat the check. An untracked file blocking an addition must
be handled by the reviewer. Git applies multiple files without a filesystem
transaction. Keep other writers paused and inspect `git diff` and
`git diff --cached` after application or an I/O error.

## Find and retire trials

Use `hocket_list_trials` with `{"group":"group-id"}` after a restart or
a lost reply. Omit the filter to list all unexpired trials. Retire each
candidate and merge result separately with `hocket_drop_trial` and
`{"id":"trial-id"}` when finished. Wait for active tasks first. Saved
history is deleted and task records and logs follow the daemon's
[retention rules](reference.md#durable-tasks). Remove the DSH overlay and
run `codex mcp remove hocket` to disconnect profiles you configured here.

## File and retry limits

- The real index selects paths. Hocket captures working file bytes,
  executable bits and tracked deletions. Untracked files and the staged
  versions of files with further edits stay out. Use a checkout with a
  commit and UTF-8 paths. Resolve unmerged entries first. A tracked
  [symbolic link](workspaces.md#tracked-symbolic-links) must match the
  index and point directly to a tracked file or directory in the tree.
  Sparse entries and submodules are unsupported.
- One start accepts 1–8 different names matching `[a-z][a-z0-9_-]{0,31}`.
  The staged path listing is bounded to 32 MiB. Normal
  [workspace limits](workspaces.md#storage-limits) also apply.
- Read UTF-8 files and review text diffs up to 1 MiB. Submit ordinary
  unified Git patches up to 64 KiB, with at most 128 new paths. The quoted
  command must fit in 120 KiB. Split larger edits across revisions. Binary
  patch application is unsupported.
- Edits need the current head. Checks can pin older revisions. Edits and
  checks accept an optional `idempotency_key`. Reuse a key only for an
  identical retry. Start and merge create new workspaces. Check the list
  after a timeout before retrying either operation.
