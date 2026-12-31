# Hocket for DeepSeek Harness

[English](README.md) · [简体中文](README.zh-CN.md)

Try two fixes to the same bug while keeping your current edits. Start in
a local Git repository, let [DSH](https://github.com/deepseek-ai/deepseek-harness)
work in named Hocket trials, then review and bring back one patch. The trials
share a starting snapshot and keep independent revision histories. Your
conversation stays in DSH.

> **Use only on a trusted local machine.** A Hocket checkout separates files.
> Commands run **outside the DSH sandbox** as the daemon user. An absolute
> path, network request or background process can affect the host. Inspect
> each approval request, including any scripts the command runs. Keep the
> daemon on loopback. Use one trust domain per daemon.

## Install from source

Use Linux or macOS with Git, stable Rust, a C compiler, Node.js, pnpm and
the [DSH CLI](https://github.com/deepseek-ai/deepseek-harness#readme).
The native profile test covers DSH `0.4.0-rc.2` on Node 26.13.1.
The plugin needs a workspace-enabled `hocketd` on the same machine.

From the Hocket repository root, build the daemon and link the plugin
into your Web profile. Dumping the Web configuration first initializes the
profile from DSH's Web template on first use.

```sh
cargo build --locked -p hocketd
npm ci --ignore-scripts --prefix plugins/dsh
dsh web --dump-config > /dev/null
dsh plugin --profile web add ./plugins/dsh
dsh web --dump-config | grep dsh-hocket
```

Start the daemon with a private data directory outside your project.
Keep that directory and reuse it across restarts.

```sh
umask 077
data="$HOME/.local/share/hocket-dsh"
mkdir -p "$data"
./target/debug/hocketd --addr 127.0.0.1:8787 \
  --database "$data/tasks.db" --workspaces-root "$data/spaces" \
  --worktrees-root "$data/trees" --outputs-root "$data/outputs"
```

If another service uses 8787, change the port in `--addr` and set
`HOCKET_DSH_PORT` to the same number when launching DSH. Restart DSH after
linking. To uninstall, run `dsh plugin --profile web remove dsh-hocket`.

For a protected daemon, start `hocketd` with `--token-file PATH` and set
`HOCKET_DSH_TOKEN_FILE` to that absolute file path before launching DSH.
Restart both processes to rotate the token. The plugin imports temporary
Git snapshots. If restricting repository roots, set `TMPDIR` for DSH to
a dedicated private directory and pass that directory as an
`--allow-repo-root` to the daemon. Keep the token file outside it.

## Try two fixes

In another terminal, run `dsh web` from the root of the project you want to
edit. Open a local session there with workspace writes and approval prompts
enabled. Enter the following as a slash command.

```text
/hocket start minimal refactor
```

Then send the agent a normal message. For example, in a Python project
with a failing boundary test, try this prompt.

> Use hocket_run in minimal to read the relevant lines of queue_limit.py.
> Call hocket_parallel once. In minimal, fix the off-by-one with the
> smallest change. In refactor, extract the capacity check into a helper.
> Test both with python3 -m unittest. Show me both results and diffs.
> Leave the original checkout alone.

Review the excerpts, approaches and test command before approving **up to two
extra requests to your current DSH model**. These can incur charges. Each
proposal needs its own approval to save, then another to run the test.
Check the proposed code too. Tests can execute it outside the DSH sandbox.
Use independent tests that can share a host without competing for a fixed
port or database. DSH's standard shell and file tools still target the
original checkout.

By default both trials run independently. A failed test leaves the proposed fix
available for review. A refusal or malformed proposal on one side leaves
the other side running. Wait for both results, then inspect the patches.

```text
/hocket diff minimal
/hocket diff refactor
```

Copy the `/hocket apply` line from the end of the diff you prefer. It
contains the full reviewed revision ID. A new save requires a fresh review.
Check `git diff` and `git status`, then remove the trials when done.

```text
/hocket drop all
```

## Merge with your latest edits

Suppose `minimal` fixes the capacity check while you add a regression
test locally. Keep the trial. If the test is in a new file, stage that
file first so Git tracks it. Then run this before dropping the trials.

```text
/hocket merge minimal checked
/hocket diff checked
```

Hocket combines the saved fix with your current tracked files, using
the snapshot from `/hocket start` as their common ancestor. It puts the
result in a **new trial** named `checked`. The diff shows what would
change in your current checkout. Your test is already there, so it
doesn't appear as an addition. Your branch, index and files stay intact.

Ask DSH to run your test suite on the combined revision.

> Run hocket_run on checked with verify=true and command
> `python3 -m unittest`. Discard test writes and show me the result.

Review the command and approve it once. A successful exit records the
task ID. Choose a test that exercises the change. A zero exit code only
confirms that command succeeded. Ordinary reads and previous test runs
cannot mark a merge verified. Run `/hocket diff checked` again, inspect
the patch and copy its `/hocket apply checked REVISION` line to accept.
Saving, forking or starting another approved verification clears the
check and review for the resulting trial.

If both sides edit the same lines, Hocket lists conflicts and leaves
the trial and local files intact. Adjust the fix in a fork and try again.
If local HEAD or tracked files move after the merge, apply stops. Merge
again under a fresh name. A further merge uses that trial's own starting
snapshot. Untracked collisions and incomplete patches also stop the operation.

Merge needs Git 2.38+ on the daemon host and room for two extra workspaces
during preparation. The temporary local snapshot is removed after the
merge. The new trial counts toward the eight-trial limit.

## Stop when one fix passes

Use `strategy: "adaptive"` when you want one working patch. Start two trials
as above and ask DSH for the following.

> Call hocket_parallel with strategy "adaptive" on queue_limit.py. Try a
> local boundary fix in minimal first. If it fails, trace how callers
> compute the queue size in refactor. Use python3 -m unittest as the check.
> Show the tested revision and leave my working tree alone.

| Inputs | What adaptive does |
| --- | --- |
| One file, or `concurrency: 1` with any file count | Start with the first trial. A passing check leaves the other trial untouched. |
| Two or more files and concurrency 2 | Start both immediately. One focuses on the first incorrect operation, the other on the cause across call sites and state changes. |

The file count comes from the supplied excerpts. It is a simple estimate of
scope. Set `concurrency: 1` to always wait for the first result in adaptive
mode. Use `strategy: "both"` (the default) to get two independent attempts
even if the first passes.

In the first row, a malformed or empty proposal, a missing, ambiguous or
overlapping match, or a failed check can trigger one more request. The
second trial starts from the original files. Its model sees a failure
category and up to 1,536 characters of the prior validated proposal, when
available. The plugin sends no command output in that request. A refused
command or provider error stops this path. There is no third request.

Adaptive mode drops unchanged replacements after validating all paths and
excerpts. Different approaches can still produce the same files. If two
saves yield the same Git tree, only the first to reach testing requests a
check. The other reports `duplicateOf`. Both saves remain reviewable.
This saves a check. Both model requests still count. Use deterministic checks.

### Trade-offs in a 20-issue trial

In a [three-way DeepSeek Flash comparison](../../docs/dsh-comparison.md),
one native DSH attempt passed 13 of 20 issues. Parallel and Adaptive
passed the same 14 after the selected patches were checked again in clean
trees. Adaptive made 28 model requests against Parallel's 40 and used
22% fewer tokens. Total time was similar (108.20 vs 106.82 seconds).
Native DSH was fastest at 69.63 seconds.

Use Adaptive to avoid a second request when the first check passes. Use
Parallel to inspect both fixes. Only [xarray #2097](https://github.com/pydata/xarray/issues/2097)
separated either mode from the one-shot baseline in this sample.
Each strategy ran once per issue with supplied excerpts and scripted
approvals. Actual charges per strategy were unavailable.

Review the patch even after a pass. In an earlier pilot, an adaptive
fix for [xarray #3676](https://github.com/pydata/xarray/issues/3676)
broke `Dataset.merge({"right": 2})`. The new comparison included that
compatibility check before sampling and kept it out of patch selection.

## Worked example with Requests

In [Requests #2316](https://github.com/psf/requests/issues/2316),
passing `b'GET'` produced the HTTP method `B'GET'`. We checked out
[the affected code](https://github.com/psf/requests/tree/091991be0da19de9108dbe5e3752917fea3d7fdc),
staged the [upstream regression test](https://github.com/psf/requests/pull/2317/files)
and left a local README edit unstaged. The test failed against a loopback
HTTP server. Both fixes passed all 47 selected upstream checks.

Three extra tests checked the method seen by a `Session` subclass, direct
`Request.prepare()` and an unset method. They changed which patch we chose.

| Trial | Where the method becomes text | Result with the extra tests |
| --- | --- | --- |
| `boundary` | `Session.request` | 49/50. Direct preparation still returned bytes. |
| `central` | `PreparedRequest.prepare_method` | 49/50. A session subclass still saw bytes. |
| `combined` | Both paths | 50/50, including after apply. |

`/hocket fork boundary combined` kept the first fix intact while we added
the second conversion and saved the new tests with `include_new`. Reviewing
`/hocket diff combined` and applying that revision brought back the two
source edits and one new test file. The staged test, README edit, untracked
file and HEAD stayed intact.

The three trials above used scripted edits in a temporary DSH
`0.2.2-rc.5` profile with a local `hocketd`.

### One call with DeepSeek Flash

We then asked `hocket_parallel` to generate an entry-point fix and a
two-path fix for that regression. The first passed 49/50 and the second
passed 50/50 in all eight runs. Both solved the original symptom. The
direct preparation test caught the difference.

| Median of four runs per mode | Serial (`concurrency: 1`) | Parallel (default) |
| --- | ---: | ---: |
| Create both trials through return of both results | 2.96 s | 1.83 s |
| Tool call alone | 2.58 s | 1.45 s |

Each run used one DSH tool call, two live `deepseek-flash` requests,
preselected code excerpts and two specific assignment sites. We alternated
run order and used scripted approvals. Model streams overlapped in all
four parallel runs. The short pytest calls ran at different times.
This measures one local task with warm services. It excludes the initial
conversation, human review and cleanup. Both modes used 1,671 tokens per
run. Parallelism reduced waiting time here without reducing token use.

## Commands

| In DSH | Effect |
| --- | --- |
| `/hocket start a b` | Capture the current tracked files once and fork independent trials. Choose one to eight names such as `a` or `fix-2`. |
| `/hocket list` | Show trial names, recorded revisions and omitted file counts for this session. |
| `/hocket fork a c` | Start `c` from the saved files in `a`. Later saves in either trial stay separate. |
| `/hocket merge a checked` | Combine `a` with the current tracked files in `checked`. Retest before applying. |
| `/hocket diff a` | Show the cumulative Git diff from the starting snapshot or the local snapshot used for merge. |
| `/hocket apply a REVISION` | Check the exact reviewed patch and apply it to your working tree. The real index and branch stay unchanged. |
| `/hocket drop a` or `/hocket drop all` | Delete the selected workspace or the group and forget its session bindings. Task records and logs remain. |

## What the agent can do

- `hocket_list({})` returns trial names and revision IDs.
- `hocket_parallel({ task, files, trials, test })` accepts a shared task,
  one to eight `{ path, excerpt }` entries, two `{ trial, approach }`
  entries with distinct trial names and identical starting files, and a
  common foreground test command. Optional `strategy` selects `both` or
  `adaptive`. Set `concurrency: 1` to run sequentially.
  Each request gets its own approach, the task and the supplied excerpts,
  with up to 2,048 output tokens. Keep secrets out of all inputs.
  The plugin accepts only unique, non-overlapping literal replacements
  in existing UTF-8 files. It saves each successful edit, runs the test
  on that revision and discards test writes. Results follow input order.
  Check `stage` (`generate`, `edit`, `test` or `passed`), `error` and the
  per-command results in `edit` and `test`. Adaptive results also identify
  the `schedule` (`first`, `fallback` or `parallel`) for attempted repairs.
  A `skipped` trial has a `skipReason` of `first-passed` or `first-stopped`.
  A `duplicate` trial points to the other result. Neither counts as a pass.
  The tool never applies a patch.
- `hocket_run({ trial: "a", command: "python3 -m unittest" })` runs a
  foreground command in a fresh checkout of the recorded revision. Check
  `state`, `stdout`, `stderr` and `error`. The result also includes the task
  ID, current revision and omitted file count. The plugin keeps the last
  16,384 characters per log. Daemon output limits still apply.
- `hocket_run({ trial: "checked", command: "python3 -m unittest", verify: true })`
  runs a check on a merged trial and discards writes. It rejects `save: true`.
- `hocket_run({ trial: "a", command: "echo ready > check.txt", save: true, include_new: ["check.txt"] })`
  saves changes on success. Declare each new file to keep. Other new files
  count toward `omitted`. Failed commands and tests with `save: false` leave
  the recorded revision intact.
- `hocket_diff({ trial: "a" })` returns the saved patch. Only a human
  `/hocket diff` command enables the matching `/hocket apply` command.

Each command requires a fresh `allowed-once` decision from DSH. Read-only
mode, missing approval UI and automatic refusal policies block execution.
Commands get a minimal environment with `PATH=/usr/bin:/bin` and a private
home. Use absolute tool paths for other installations. Keep secrets out of
commands and logs. Hocket persists both, and DSH may send tool results to
your configured model.

## Snapshot and recovery limits

- Run from a Git root with a commit. The plugin uses the paths in the
  index and their **current on-disk contents**, including staged additions
  and unstaged edits. Untracked files, ignored build output and Git history
  are excluded. Capture reads the tracked files into a temporary Git
  database. Allow space for that import. Pause other writers during capture
  and apply. Resolve merge conflicts first. Sparse entries and submodules
  are unsupported.
- Tracked symlinks must match the index and point directly to a tracked
  file or directory by a relative path inside the snapshot. For example,
  a command can edit through a linked Makefile. Review the target path
  in the diff. Adding, removing or retargeting a link fails the save.
  Trees with symlinks skip compiler cache reuse.
- The plugin checks the original HEAD and tracked tree, reconstructs the
  candidate tree in a private index and checks the patch against local
  files before writing. A conflicting untracked file or incomplete binary
  diff blocks apply. The daemon caps the diff at 1 MiB. A filesystem failure
  during the final Git write may need manual recovery.
- The DSH storage domain remembers bindings by session ID. Resume the
  same session in the same project with the same daemon data. Workspace
  lifetime defaults to 24 hours from creation. Use `/hocket drop all` to
  clear expired bindings. The plugin never automatically retries creation
  or a command. A lost response can leave a workspace until expiry. If
  cancellation races with a save, inspect the reported task before
  continuing. Fork the last recorded revision to continue from known files.

See [workspace storage and quotas](https://github.com/yorkiemakoto/hocket/blob/main/docs/workspaces.md)
and the [command environment](https://github.com/yorkiemakoto/hocket/blob/main/docs/reference.md#command-environment).

## Test locally

From the Hocket repository root, after building the daemon and installing
dependencies, run the same checks as the plugin workflow.

```sh
cd plugins/dsh
npm test
npm run test:integration
npm run test:profile
npm pack --dry-run
```

The profile test needs `dsh` and `pnpm` on `PATH`. It uses a temporary
profile, real command and tool registries, scripted approvals and a
private daemon on an ephemeral port. Two fixture streams must both start
before either can return. CI makes no external model requests.
