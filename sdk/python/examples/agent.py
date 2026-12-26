#!/usr/bin/env python3
"""Run a repository check in a Hocket worktree and report its result."""

import argparse
import asyncio
import sys
from pathlib import Path

from hocket import AsyncHocketClient, TaskSpec


async def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("repo", type=Path, help="Git repository on the daemon host")
    parser.add_argument("--server", default="http://127.0.0.1:8787")
    parser.add_argument("--idempotency-key")
    args = parser.parse_args()

    spec: TaskSpec = {
        "repo": str(args.repo.resolve()),
        "base_ref": "HEAD",
        "commands": ["git log -1 --oneline", "git diff-tree --check --root HEAD"],
        "llm_provider": "mock",
        "llm_wait_ms": 0,
        "keep_worktree": False,
    }
    async with AsyncHocketClient(args.server) as client:
        created = await client.create_task(spec, idempotency_key=args.idempotency_key)
        task_id = created["id"]
        async with client.stream_task_events(task_id) as events:
            async for task in events:
                print(task_id, task["status"]["state"], flush=True)

        if task["status"]["state"] != "completed":
            print(task["status"]["error"], file=sys.stderr)
            return 1
        print(await client.get_task_log(task_id), end="")
        return 0


if __name__ == "__main__":
    sys.exit(asyncio.run(main()))
