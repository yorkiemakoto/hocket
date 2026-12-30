"""Save a fix, review its diff and test the saved tree in a fresh checkout."""

import asyncio
import subprocess
import sys
import tempfile
from pathlib import Path

from hocket import AsyncHocketClient, TaskResource


async def completed(client: AsyncHocketClient, task_id: str) -> TaskResource:
    async with client.stream_task_events(task_id) as stream:
        async for task in stream:
            state = task["status"]["state"]
            if state == "completed":
                return task
            if state in ("failed", "cancelled"):
                raise RuntimeError(task["status"]["error"])
    raise RuntimeError("missing terminal task")


async def main(url: str) -> None:
    async with AsyncHocketClient(url) as client:
        with tempfile.TemporaryDirectory() as tmp:
            repo = Path(tmp)
            (repo / "queue_limit.py").write_text(
                "def has_room(used, limit):\n    return used <= limit\n"
            )
            (repo / "obsolete").touch()
            for args in (["init", "-q", "--template="], ["add", "."],
                         ["commit", "--no-gpg-sign", "-qm", "Initial check"]):
                subprocess.run(
                    ["git", "-c", "user.name=Example", "-c", "user.email=test@example.org",
                     "-c", "core.hooksPath=/dev/null", *args],
                    cwd=repo, check=True, env={"PATH": "/usr/bin:/bin", "GIT_CONFIG_NOSYSTEM": "1"},
                )
            ws = await client.create_workspace(str(repo))

        # The source repository has already disappeared.
        wid = ws["id"]
        try:
            edit = await client.create_workspace_task(
                wid,
                {
                    "revision": ws["head"],
                    "save": True,
                    "include_new": ["check.py"],
                    "commands": [
                        "sed 's/<=/</' queue_limit.py > fixed && mv fixed queue_limit.py",
                        "rm obsolete",
                        "echo 'from queue_limit import has_room; assert not has_room(3, 3)' > check.py",
                    ],
                },
                idempotency_key=f"{wid}-edit",
            )
            task = await completed(client, edit["id"])
            revision = task["workspace"]["saved"]["revision"]
            print(await client.get_workspace_diff(wid, revision))

            # An approval or daemon restart can happen here. Use the revision
            # the reviewer saw even if a later task has advanced the head.
            test = await client.create_workspace_task(
                wid,
                {
                    "revision": revision,
                    "commands": [
                        "test ! -e obsolete && python3 -B check.py",
                        "python3 -B -c 'from queue_limit import has_room; assert has_room(2, 3)'",
                    ],
                },
            )
            await completed(client, test["id"])
            assert (await client.get_workspace(wid))["head"] == revision
            print("Verified revision", revision)

            # Try another fix without moving the reviewed workspace's head.
            child = await client.fork_workspace(wid, revision)
            try:
                trial = await client.create_workspace_task(
                    child["id"],
                    {
                        "revision": child["head"],
                        "save": True,
                        "commands": [
                            "test ! -e obsolete && python3 -B check.py",
                            "echo '# alternative' >> queue_limit.py",
                        ],
                    },
                )
                alternative = await completed(client, trial["id"])
                assert (await client.get_workspace(wid))["head"] == revision
                print("Forked workspace", child["id"])

                # The parent gains another test while the alternative is in review.
                update = await client.create_workspace_task(
                    wid,
                    {
                        "revision": revision,
                        "save": True,
                        "commands": ["echo 'assert has_room(2, 3)' >> check.py"],
                    },
                )
                latest = await completed(client, update["id"])
                result = await client.merge_workspace(
                    child["id"],
                    alternative["workspace"]["saved"]["revision"],
                    base_revision=child["head"],
                    onto_id=wid,
                    onto_revision=latest["workspace"]["saved"]["revision"],
                )
                merged = result["workspace"]
                try:
                    patch = await client.get_workspace_diff(merged["id"], merged["head"])
                    assert "+# alternative" in patch and "check.py" not in patch
                    check = await client.create_workspace_task(
                        merged["id"],
                        {"revision": merged["head"], "commands": ["python3 -B check.py"]},
                    )
                    await completed(client, check["id"])
                    print("Verified merged tree", result["tree"])
                finally:
                    await client.delete_workspace(merged["id"])
            finally:
                await client.delete_workspace(child["id"])
        finally:
            await client.delete_workspace(wid)


if __name__ == "__main__":
    asyncio.run(main(sys.argv[1] if len(sys.argv) > 1 else "http://127.0.0.1:8787"))
