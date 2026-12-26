# Hocket Python SDK

An asyncio client for the [v1 task API](../../docs/reference.md#http-api).
Requires Python 3.11 or later. The distribution is named `hocket-sdk` and
imports as `hocket`. Install it locally from the repository root.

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
