# Known limitations and roadmap

Hocket is for trusted work on one host. Run it under an account with only
the access the jobs need, and bind it to loopback. By default anyone who can reach
the daemon can submit commands, read task specs and logs, or cancel work.
HTTP and MCP share one trust domain and one retry-key namespace.

## Known limitations

### Persistent workspaces

[Workspace revisions](workspaces.md#what-survives) retain regular files on
one trusted host. Use foreground commands only. A process that leaves its
group can outlive the task and keep writing. The [byte limits](workspaces.md#storage-limits)
exclude temporary files, caches and metadata. Budget disk space separately.
Different commits can share immutable objects. Corruption of a shared file
can affect every base using it. The [build cache](workspaces.md#shared-build-cache)
holds disposable compiler data in the same trust domain. Compatible Rust
edits and commits can share incremental state, registry dependencies and
some unchanged local libraries. Cargo layout and dependency checks limit
which libraries qualify.
A reused entry still incurs private checkout, validation and cleanup costs.
[Private hot workspaces](workspaces.md#private-hot-workspaces) can move
part of that work into the preceding build or its cleanup. This consumes
idle space within the cache budget and may compete for I/O during builds.
The daemon discards each task's writable checkout, including local changes
that were never saved.
The fast APFS clone path relies on the integrity of the daemon-owned
files and high-resolution file metadata. It does not reread every byte
on an unchanged clone. Keep commands away from the daemon's files.
Anyone with daemon access can inspect and delete retained workspaces.

### Host access

- **No sandbox or task-wide CPU or RAM quota.** [Command limits](reference.md#command-limits)
  can lower individual process limits. The default `NoopBackend` does
  nothing. The optional `cgroup` feature is an experimental process tracking
  backend. It cannot enforce CPU or memory limits. It never enables controllers
  in `cgroup.subtree_control` or sets `cpu.max` or `memory.max`. On a writable
  cgroup v2 mount it prepares the same task directory before each command,
  attaches the child PID after spawn and can signal group members on timeout
  or cancellation. Task completion leaves the directory in place. Operators
  must clean up unused scopes under `/sys/fs/cgroup/hocket/` manually.
  Namespaces, Landlock and seccomp are also unimplemented.
- **One trust domain.** [Optional bearer authentication](reference.md#daemon-access)
  gates the entire daemon. Every authorized client has the same access.
  Repository roots restrict inputs. Worktrees separate checkouts.
  A process can access other files and the network as the daemon user.
  Clearing the [command environment](reference.md#command-environment)
  does not revoke those permissions. Avoid secrets in command text,
  retry keys and output.

### Model and command behavior

- **The daemon uses a mock client.** Provider names select stream quotas.
  The only model step follows the commands. A request inside a command
  occupies its CPU and I/O slots. `http-llm` is a skeleton that sends
  no request.
- **Prompt synthesis.** `TaskSpec` has no prompt field, so the scheduler builds a
  deterministic prompt from the task id and its commands.
- **No shell policy enforcement.** Simple commands can run directly. Shell
  syntax goes through `sh -c`. The default `CommandPolicy` allows every
  command.
- **Singleflight has no TTL.** Only in-flight calls in a shared workspace can
  join. The [state hash](architecture.md#singleflight) tracks HEAD and git
  status, so further edits to an already modified file can leave the key
  unchanged.
- **`SuspendedTool` is reserved.** No pipeline step enters it, so `resume`
  returns `501` for a `SuspendedTool` task (`409` for other states) and nothing
  is released.
- **MCP is a stateless tools subset.** [`/mcp`](reference.md#mcp) supports
  initialize, ping, tools/list and tools/call over JSON-RPC 2.0. Resources,
  prompts and server-initiated SSE streams are unavailable.

### Disk and recovery

- **Keep data private and separate.** Use different
  [worktree and output directories](reference.md#task-files).
  Restrict access to both and to the database. Monitor available space.
- **Output capture is capped** at 1 MiB per stream per command. Longer
  output is truncated and flagged in `CommandResult::output_truncated`.
- **Retention is opt-in.** Command failures leave the worktree for inspection
  until [configured expiry](reference.md#task-limits-and-retention). Kept and
  uncertain tasks need manual review.
- **Cleanup discards uncommitted changes.** Success and cancellation remove
  the checkout unless `keep_worktree` is true. Logs remain under
  the [output root](reference.md#daemon-flags).
- **Validation does not pin a revision.** Git backends check the repository
  and resolve `base_ref` at submission. They resolve it again when creating
  the worktree. A branch can move in the meantime, and a repository or ref
  that disappears can still fail the task. Use a commit ID for a fixed revision.
- **Durability is opt-in.** [SQLite storage](reference.md#durable-tasks)
  loads retained records into memory at startup. Use `--max-tasks` to
  bound history and `--max-in-flight` for unfinished work. SQLite may
  reuse freed pages without shrinking its file. Log and free-space limits
  cannot constrain arbitrary command writes. Cumulative counters reset on restart.
- **External effects can outlive the daemon.** A crash can leave orphaned
  commands or worktrees. Interrupted work needs manual reconciliation.
  Exactly-once external effects, log durability and event replay are outside
  the task transaction.

## Roadmap

These ideas are uncommitted and have no release dates.

1. Add a TTL to singleflight once workspace changes can invalidate cached results.
2. Add cgroup v2 limits and namespaces behind `IsolationBackend`.
3. A `prompt` field on `TaskSpec` and a real `LlmClient` behind `http-llm`.
4. `SuspendedTool` with a working `resume`, for tool approvals and human input.
5. A `CommandPolicy` backed by a real shell parser.

Back to the [README](../README.md).
