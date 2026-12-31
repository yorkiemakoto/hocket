# Hocket Python SDK

An asyncio client for the [v1 task API](../../docs/reference.md#http-api).
Requires Python 3.11 or later. The distribution is named `hocket-sdk` and
imports as `hocket`. For a protected daemon, use
`AsyncHocketClient(base_url, bearer_token=token)`. Supply the raw token from
private configuration. The client sends it with every request, including
event streams. Install the SDK locally from the repository root.

```bash
python3 -m venv sdk/python/.venv
source sdk/python/.venv/bin/activate
python -m pip install ./sdk/python
```

## Run an agent script

With stable Rust and Git on PATH, start a local daemon in one terminal.

```bash
cargo run --locked -p hocketd -- --addr 127.0.0.1:8787
```

In another terminal with the virtual environment active, run the
[example](examples/agent.py) against a Git repository with a commit.

```bash
python sdk/python/examples/agent.py /path/to/repo --server http://127.0.0.1:8787
```

The script prints the latest commit and checks its diff for whitespace
errors. It reports task states as they arrive, reads stdout on success and
exits with a nonzero status on failure. To make a run retryable, include
`--idempotency-key my-run-1` on both the first submission and its retry.

Use a trusted local daemon. The repository path must be readable on the daemon
host. The daemon runs commands with its own user's privileges and has no
authentication by default. See [known limitations](../../docs/limitations.md).

## Repair a local fixture offline

From the repository root, this command builds the release daemon from
cached Cargo dependencies, creates a temporary virtual environment,
builds and installs this SDK from local files, and starts a private daemon
on loopback. Use Python 3.12, a new output directory, a POSIX host with
Git, `/usr/bin/python3`, at least 1,200 open files and 10 GiB free. Supply
a local directory of wheels for [these dependencies](../../scripts/bench/repair/client/wheels.txt).
The wheelhouse must include setuptools. The script installs with
`--no-index` and builds with `--frozen`. Check the interpreter first with
`python3.12 -I -c "import encodings, venv"`. If the launcher on your PATH
is stale, set `PYTHON_DRIVER` to a working interpreter’s absolute path.

```sh
WHEELHOUSE=/path/to/wheels PYTHON_DRIVER=python3.12 scripts/bench/repair/client/bench.sh /tmp/hocket-repair
```

Expect `8 repairs validated in …s, task directories and root removed`.
Inspect `/tmp/hocket-repair/0.request` for the failing boundary, `0.answer`
for the allowed response, `0.patch` for the applied edit and `0.report` for
three passing cases. Case 1 makes the opposite boundary change. All eight
repairs are checked before the two unique sets of files are retained.
Verify the records without starting a daemon.

```sh
python3 -B scripts/bench/repair/client/verify.py /tmp/hocket-repair
```

The [executor](examples/repair_executor.py) uses the public client to
submit each command, observe leases and completion, and read back one
finished task and its log. The daemon uses its default Git worktree
backend, an in-memory task store and **mock** waits with 16 streams.
The example changes scheduling limits to two CPU and two I/O slots.
The [coordinator](../../scripts/bench/repair/client/measure.py) runs beside
the daemon. It feeds four simulated producers through one `BatchQueue`,
checks the pre-test failure, supplies one of two fixed response tokens,
submits a separate fix, verifies the exports and removes the private root.
Patches are written to shared local storage by the commands. The SDK
does not generate a repair, apply it to your checkout or download an
artifact bundle. This example makes no real model calls.

This functional check needs no archived runs. The [four-source comparison
and historical failures](../../docs/repair-w4.md) used separate daemon builds
and an optional `CallQueue`. Its timings do not predict this example's latency.
Earlier default-backend runs failed at both 128 and 1,024 repairs.

The coordinator stops new sends on the first observed failure. Requests
already sent can remain unconfirmed. Local cancellation does not cancel
a server task. The [two historical extra sends](https://github.com/yorkiemakoto/hocket/blob/a01981a68ea14ec3799307f0fcd70e77024fd3cd/docs/repair-client.md#two-sends-after-observed-failure)
and their unknown outcomes remain in the archives.
For your own daemon, `--worktree-backend plain` creates empty private
directories. Only use it if the command brings its own inputs. It
does not check out the repository. The full comparison uses both
backends explicitly, with a separate daemon for each SDK run.

## Share a submission window

If independent workspaces feed a single client, give each a stable source
key and use one `FairQueue` on one event loop. The
[working example](examples/fair_submit.py) submits ten mock tasks to your
local daemon. Use a committed repository and the default Git backend.

```bash
python sdk/python/examples/fair_submit.py /path/to/repo
```

The example's `submit` coroutine drains a known number of items while
producers can keep enqueuing. The underlying API also works with other
executors.

```python
from hocket import FairQueue, TaskSpec

queue: FairQueue[TaskSpec] = FairQueue(window=2)
queue.put_nowait(workspace_id, spec)
queue.put_nowait(other_workspace_id, next_step, continuation=True)
permit = await queue.get()
try:
    await run_to_completion(permit.item)
finally:
    permit.release()
```

Each permit covers one dispatch. To reuse the window during a model wait,
release on the first observed `suspended_llm` and keep watching for the
terminal event. Releasing the same permit again is harmless. The example
also caps live watchers at 32 to leave room for control connections.
Cancelling a waiting `get()` consumes nothing. After acceptance, keep the
returned task IDs and use the daemon API for status or cancellation.

Among ready sources, the queue selects the least total observed permit
time, then fewer outstanding permits, then rotation order. Within each
source, new and continuation items alternate when both lanes have work.
Both lanes keep FIFO order. Use one identity per real producer. Inventing
sources per item distorts the shares. A single source can still queue a
new item behind its entire earlier batch. The queue is in memory, with
unbounded intake and a scan of active sources per dispatch. Bound producers
if necessary. It provides no cross-client fairness or crash recovery.
Direct submissions and daemon scheduling are unchanged.

## Rotate through calls from the same producer

If a workspace submits a large batch and then issues another command,
`FairQueue` preserves their FIFO order within the fresh lane. To let
later calls take turns with the batch, use the opt-in `BatchQueue`.
Run the [example](examples/batch_submit.py) with a committed repository
and the local daemon's default Git backend.

```sh
python sdk/python/examples/batch_submit.py /path/to/repo
```

```python
from hocket import BatchQueue, TaskSpec

queue: BatchQueue[TaskSpec] = BatchQueue(window=2)
queue.put_batch_nowait(workspace_id, independent_tasks)
queue.put_nowait(workspace_id, later_task)
```

Use the same `get()` and `release()` pattern as above. Each call enters
the back of its lane. After dispatching one item, a bulk call rotates
behind the other waiting calls. Items within a batch keep their order.
Use finite batches of independent work. The client materializes each
batch in memory. `qsize()` counts the whole waiting tail. A loop of
single-item submissions creates separate calls and can recreate a large
queue. The ordering affects admission only. Already-running commands
are never interrupted. This API provides no hard wait bound.

### Let overlapping calls take a first turn

The optional `CallQueue` accepts the same `put_batch_nowait`,
`put_nowait` and `get` operations. To try it, use this constructor
in place of the one above.

```python
from hocket import CallQueue, TaskSpec

queue: CallQueue[TaskSpec] = CallQueue(window=2)
```

The queue shares observed permit time across first turns and work that
has already started. First turns rotate by producer. The remaining tails
and continuations share service by producer, alternating lanes. Mark a
dependent call with `continuation=True`. All groups share the same window.
Call splitting can distort shares. Input is finite and materialized in
memory. The window bounds starts and cannot limit the waiting batch.
Use a single event loop, stable producer identities and real batch
boundaries. Direct SDK submissions do not use either queue automatically.

## Use the client

```python
import asyncio
from pathlib import Path

from hocket import AsyncHocketClient, TaskSpec


async def main() -> None:
    spec: TaskSpec = {
        "repo": str(Path.cwd()),
        "base_ref": "HEAD",
        "commands": ["git log -1 --oneline"],
        "llm_provider": "mock",
        "llm_wait_ms": 0,
        "keep_worktree": False,
    }
    async with AsyncHocketClient() as client:
        created = await client.create_task(spec, idempotency_key="my-run-2")
        task_id = created["id"]
        async with client.stream_task_events(task_id) as events:
            async for task in events:
                print(task["status"]["state"])

        result = await client.get_task(task_id)
        if result["status"]["state"] == "completed":
            print(await client.get_task_log(task_id))
        else:
            print(result["status"]["error"])


asyncio.run(main())
```

`AsyncHocketClient(base_url="http://127.0.0.1:8787", timeout=30.0)` owns
an HTTPX connection pool. Pass the daemon URL without `/v1`. The timeout is in
seconds per network operation, including idle reads between SSE events.
The client ignores proxy environment variables. Use `async with` or call
`await client.aclose()` when finished.

Requests and responses use typed dictionaries with the field names in
[openapi.json](../../openapi.json). Supply all six `TaskSpec` fields.
The SDK includes a `py.typed` marker.

| Operation | Result |
| --- | --- |
| `await client.create_task(spec, idempotency_key=key)` | `CreateTaskResponse` with `id` and current `state`. The key is optional. |
| `await client.list_tasks(state="completed", limit=10, cursor=cursor)` | One page of `items`. Pass `next_cursor` unchanged until it is `None`. All parameters are optional. The limit defaults to 50 and accepts 1–200. |
| `await client.get_task(task_id)` | `TaskResource` with `id`, `spec` and `status` including leases, timestamps and errors. |
| `await client.cancel_task(task_id)` | The cancelled task. Cancelling a terminal task returns HTTP 409. |
| `async with client.stream_task_events(task_id) as events` | Iterate with `async for` to receive the current task and subsequent snapshots through `completed`, `failed` or `cancelled`. |
| `await client.get_task_log(task_id, "stderr")` | Text from `stdout` (default), `stderr` or `llm`. Unavailable logs return HTTP 404. |
| `await client.create_workspace(repo, base_ref="HEAD")` | `Workspace` with a pinned commit and initial head. |
| `await client.get_workspace(workspace_id)` | Current head, expiry and retained bytes. |
| `await client.fork_workspace(workspace_id, revision)` | Create an independent workspace at the selected tree. Use the returned `head` for the first task. |
| `await client.merge_workspace(workspace_id, revision, onto_id=target, onto_revision=selected, base_revision=start)` | Return a `MergedWorkspace` with a new `workspace` and merged Git `tree`. Overlapping changes raise `HocketError` with status 409. |
| `await client.create_workspace_task(workspace_id, spec, idempotency_key=key)` | Submit a `WorkspaceTask` with `revision` and `commands`. Optionally set `save` and `include_new`. |
| `await client.get_workspace_diff(workspace_id, revision)` | Text diff against the imported commit. |
| `await client.delete_workspace(workspace_id)` | Retire the workspace. In-use workspaces return HTTP 409. |

Run the [workspace example](examples/workspace.py) with a
[workspace-enabled daemon](../../docs/workspaces.md#try-it-locally).
After a successful save, keep `task["workspace"]["saved"]["revision"]`
with the workspace ID. Pass the same revision to a test task with
`"save": False` in its spec, or [fork the reviewed files](../../docs/workspaces.md#fork-a-retained-revision)
to save a different fix. The child gets its own ID and head. Every
successful fork or merge creates a workspace, so avoid automatic retries.

To [merge a fork](../../docs/workspaces.md#merge-a-fork) after the parent
changes, pass the fork's initial `head` as `base_revision`. Omitting it uses
the source's pinned import. Review and test the returned workspace at its
new `head`. Its diff is relative to `onto_revision`. Neither input advances.

Keep the loop inside the stream's `async with` block. Exiting the block
closes the response even after `break`, an exception or asyncio cancellation.
The remote task keeps running until it finishes or you cancel it explicitly.
Malformed task events and a clean EOF before a terminal event raise
`EventStreamError`. HTTPX transport errors propagate. To resume observation,
open a new stream for the same ID. The daemon sends its current snapshot
and has no event replay history.

## Errors and retries

`HocketError` exposes the HTTP `status_code`, the original HTTPX `response`
and the daemon's RFC 9457 `problem` dictionary. For a non-JSON error,
`problem` is `None`.

```python
from hocket import HocketError

try:
    created = await client.create_task(spec, idempotency_key=key)
except HocketError as exc:
    if exc.status_code == 409 and exc.problem:
        print(exc.problem.get("code"), exc.problem["detail"])
    raise
```

The SDK sends each submission once. A timeout can leave the outcome unknown.
Choose a non-empty ASCII key of up to 255 bytes before submitting and keep it
with the request. Within the same daemon process, retrying the same body and
key returns the original ID. Changing the body yields HTTP 409 with code
`idempotency_conflict`. Rejected submissions leave the key available.
By default, restart loses task history and keys. A daemon started with
`--database PATH` retains both across restarts using the same database.
Inspect interrupted tasks for external effects before choosing a new key.

## Test an installed wheel

From the repository root with Git, stable Rust and a fresh Python virtual
environment active, run the following commands.

```bash
cargo build --locked -p hocketd
python -m pip wheel --no-deps ./sdk/python -w sdk/python/dist
python -m pip install sdk/python/dist/hocket_sdk-*.whl
python -m pip check
python -W error -m unittest discover -s sdk/python/tests -v
```

The tests start the debug daemon on an ephemeral loopback port, use a
temporary Git repository and separate worktree and output directories, and
run the agent script as a subprocess. No existing daemon or model provider
is needed. To run only the transport tests, add `-p test_client.py` to the
last command.
