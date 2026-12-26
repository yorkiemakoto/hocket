"""Feed one local Hocket daemon from multiple producers on the same event loop."""
import argparse
import asyncio
from pathlib import Path

from hocket import Admission, AsyncHocketClient, BatchQueue, FairQueue, TaskResource, TaskSpec


async def submit(
    client: AsyncHocketClient,
    queue: FairQueue[TaskSpec] | BatchQueue[TaskSpec],
    count: int,
    accepted: list[str],
    *,
    max_live: int = 32,
) -> dict[str, TaskResource]:
    """Drain count submissions, which can arrive while this coroutine runs.

    Keep accepted IDs with the caller even on stream errors. A client-side
    cancellation stops intake and observation, it cannot undo an accepted POST.
    """
    if max_live < 1:
        raise ValueError("max_live must be positive")
    live = asyncio.Semaphore(max_live)
    results: dict[str, TaskResource] = {}

    async def watch(task_id: str, permit: Admission[TaskSpec]) -> None:
        try:
            async with client.stream_task_events(task_id) as events:
                async for task in events:
                    status = task["status"]
                    if status["state"] == "suspended_llm":
                        permit.release()
                    if status["state"] in ("completed", "cancelled", "failed"):
                        results[task_id] = task
        finally:
            permit.release()
            live.release()

    async with asyncio.TaskGroup() as group:
        for _ in range(count):
            await live.acquire()
            permit = await queue.get()
            try:
                created = await client.create_task(permit.item)
                task_id = created["id"]
                accepted.append(task_id)
                group.create_task(watch(task_id, permit))
            except BaseException:
                permit.release()
                live.release()
                raise
    return results


async def main(repo: Path, server: str) -> None:
    queue: FairQueue[TaskSpec] = FairQueue(window=2)
    # Each workspace producer can enqueue without waiting for server capacity.
    for source, count in (("workspace-one", 8), ("workspace-two", 2)):
        for _ in range(count):
            queue.put_nowait(source, {
                "repo": str(repo.resolve()),
                "base_ref": "HEAD",
                "commands": ["git rev-parse HEAD"],
                "llm_provider": "mock",
                "llm_wait_ms": 100,
                "keep_worktree": False,
            })
    accepted: list[str] = []
    async with AsyncHocketClient(server) as client:
        try:
            results = await submit(client, queue, queue.qsize(), accepted)
        finally:
            print("Accepted", *accepted)
        for task_id, task in results.items():
            print(task_id, task["status"]["state"])
        if any(task["status"]["state"] != "completed" for task in results.values()):
            raise SystemExit(1)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("repo", type=Path)
    parser.add_argument("--server", default="http://127.0.0.1:8787")
    args = parser.parse_args()
    asyncio.run(main(args.repo, args.server))
