"""Compare dispatch order for bulk and later calls over one shared client."""
import argparse
import asyncio
from pathlib import Path

from fair_submit import submit
from hocket import AsyncHocketClient, BatchQueue, TaskSpec


async def main(repo: Path, server: str) -> None:
    queue: BatchQueue[TaskSpec] = BatchQueue(window=2)

    def spec(command: str) -> TaskSpec:
        return {
            "repo": str(repo.resolve()),
            "base_ref": "HEAD",
            "commands": [command],
            "llm_provider": "mock",
            "llm_wait_ms": 0,
            "keep_worktree": False,
        }

    for producer in ("workspace-one", "workspace-two"):
        queue.put_batch_nowait(producer, [spec("git rev-parse HEAD") for _ in range(4)])
    for producer in ("workspace-one", "workspace-two"):
        queue.put_nowait(producer, spec("git log -1 --oneline"))

    accepted: list[str] = []
    async with AsyncHocketClient(server) as client:
        try:
            results = await submit(client, queue, queue.qsize(), accepted)
        finally:
            print("Accepted", *accepted)
        for number, task_id in enumerate(accepted, 1):
            task = results[task_id]
            print(number, task["spec"]["commands"][0], task["status"]["state"])
        if any(task["status"]["state"] != "completed" for task in results.values()):
            raise SystemExit(1)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("repo", type=Path)
    parser.add_argument("--server", default="http://127.0.0.1:8787")
    args = parser.parse_args()
    asyncio.run(main(args.repo, args.server))
