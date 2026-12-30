"""Exercise the installed SDK and example against a private hocketd process."""

import asyncio
import os
import re
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch

from hocket import AsyncHocketClient, HocketError, TaskSpec

SDK = Path(__file__).resolve().parents[1]
DAEMON = SDK.parents[1] / "target" / "debug" / "hocketd"


async def stop(process: asyncio.subprocess.Process) -> None:
    if process.returncode is None:
        process.terminate()
        try:
            await asyncio.wait_for(process.wait(), timeout=5)
        except TimeoutError:
            process.kill()
            await process.wait()
            raise


class DaemonCase(unittest.IsolatedAsyncioTestCase):
    daemon_options: tuple[str, ...] = ()

    def setUp(self) -> None:
        root = Path(self.enterContext(tempfile.TemporaryDirectory())).resolve()
        self.repo = root / "repo"
        self.repo.mkdir()
        self.env = {
            "PATH": os.environ["PATH"],
            "HOME": str(root),
            "GIT_CONFIG_NOSYSTEM": "1",
            "NO_COLOR": "1",
            "RUST_LOG": "hocketd=info",
        }

        def git(*args: str) -> None:
            subprocess.run(["git", *args], cwd=self.repo, env=self.env, check=True)

        git("init", "-q")
        (self.repo / "message").write_text("from the test checkout\n")
        git("add", "message")
        git(
            "-c",
            "user.name=Test",
            "-c",
            "user.email=test@example.org",
            "commit",
            "-qm",
            "Fixture commit",
        )
        self.spec: TaskSpec = {
            "repo": str(self.repo),
            "base_ref": "HEAD",
            "commands": ["cat message", "cat message >&2"],
            "llm_provider": "mock",
            "llm_wait_ms": 10,
            "keep_worktree": False,
        }

    async def asyncSetUp(self) -> None:
        root = self.repo.parent
        process = await asyncio.create_subprocess_exec(
            DAEMON,
            "--addr",
            "127.0.0.1:0",
            *self.daemon_options,
            "--worktrees-root",
            root / "worktrees",
            "--outputs-root",
            root / "outputs",
            "--task-timeout-ms",
            "30000",
            cwd=root,
            env=self.env,
            stdout=asyncio.subprocess.PIPE,
            stderr=asyncio.subprocess.STDOUT,
        )
        self.addAsyncCleanup(stop, process)
        assert process.stdout is not None
        line = await asyncio.wait_for(process.stdout.readline(), timeout=10)
        match = re.search(rb"hocketd listening addr=(127\.0\.0\.1:\d+)", line)
        assert match, line
        self.url = "http://" + match[1].decode()
        self.client = await self.enterAsyncContext(AsyncHocketClient(self.url))


class WorkspaceTests(DaemonCase):
    daemon_options = ("--database", "tasks.db", "--workspaces-root", "spaces")

    async def test_workspace_example(self) -> None:
        process = await asyncio.create_subprocess_exec(
            sys.executable, SDK / "examples" / "workspace.py", self.url,
            env=self.env, stdout=asyncio.subprocess.PIPE, stderr=asyncio.subprocess.STDOUT,
        )
        self.addAsyncCleanup(stop, process)
        output, _ = await asyncio.wait_for(process.communicate(), timeout=20)
        self.assertEqual(process.returncode, 0, output)
        self.assertIn(b"new file mode", output)
        self.assertIn(b"deleted file mode", output)
        self.assertIn(b"Verified revision", output)
        self.assertIn(b"Forked workspace", output)
        self.assertIn(b"Verified merged tree", output)


class DaemonTests(DaemonCase):
    async def test_submit_events_logs_and_idempotency(self) -> None:
        key = "agent-run"
        client = self.client
        with self.assertRaises(HocketError) as invalid:
            await client.create_task(
                {**self.spec, "base_ref": "missing"}, idempotency_key=key
            )
        self.assertEqual(invalid.exception.status_code, 400)
        assert invalid.exception.problem is not None
        self.assertEqual(invalid.exception.problem["code"], "invalid_spec")

        created = await client.create_task(self.spec, idempotency_key=key)
        task_id = created["id"]
        async with client.stream_task_events(task_id) as events:
            snapshots = [task async for task in events]
        task = await client.get_task(task_id)
        self.assertEqual(snapshots[-1], task)
        self.assertEqual(task["spec"], self.spec)
        self.assertEqual(task["status"]["state"], "completed", task)
        self.assertIsNone(task["status"]["error"])
        for stream in ("stdout", "stderr"):
            self.assertIn(
                "from the test checkout", await client.get_task_log(task_id, stream)
            )
        self.assertIn("mock completion", await client.get_task_log(task_id, "llm"))

        replay = await client.create_task(self.spec, idempotency_key=key)
        self.assertEqual(replay["id"], task_id)
        with self.assertRaises(HocketError) as conflict:
            await client.create_task({**self.spec, "commands": []}, idempotency_key=key)
        self.assertEqual(conflict.exception.status_code, 409)
        self.assertEqual(
            conflict.exception.problem,
            {
                "type": "https://hocket.dev/problems/idempotency_conflict",
                "title": "Conflict",
                "detail": "Idempotency-Key was reused with a different request body",
                "instance": "/v1/tasks",
                "status": 409,
                "code": "idempotency_conflict",
            },
        )
        self.assertEqual((await client.list_tasks())["items"], [task])

    async def test_cancel_during_stream_and_paginate(self) -> None:
        client = self.client
        first = await client.create_task({**self.spec, "commands": ["exit 1"]})
        async with client.stream_task_events(first["id"]) as events:
            failed = [task async for task in events][-1]
        self.assertEqual(failed["status"]["state"], "failed")
        self.assertTrue(failed["status"]["error"])

        second = await client.create_task({**self.spec, "llm_wait_ms": 60_000})
        task_id = second["id"]
        async with client.stream_task_events(task_id) as events:
            async for snapshot in events:
                if snapshot["status"]["state"] == "suspended_llm":
                    cancelled = await client.cancel_task(task_id)
                    break
            else:
                self.fail("task never suspended")
            self.assertEqual([task async for task in events][-1], cancelled)
        self.assertEqual(cancelled["status"]["state"], "cancelled")
        self.assertEqual(
            cancelled["status"]["leases"],
            {"cpu": False, "io": False, "llm_streams": []},
        )
        self.assertEqual(await client.get_task(task_id), cancelled)

        page = await client.list_tasks(limit=1)
        self.assertEqual(page["items"], [failed])
        self.assertIsNotNone(page["next_cursor"])
        last = await client.list_tasks(limit=1, cursor=page["next_cursor"])
        self.assertEqual(last, {"items": [cancelled], "next_cursor": None})
        self.assertEqual(
            (await client.list_tasks(state="cancelled"))["items"], [cancelled]
        )

        with self.assertRaises(HocketError) as missing:
            await client.get_task_log(task_id, "llm")
        self.assertEqual(missing.exception.status_code, 404)
        assert missing.exception.problem is not None
        self.assertEqual(missing.exception.problem["code"], "log_not_found")
        with self.assertRaises(HocketError) as unknown:
            async with client.stream_task_events("unknown"):
                self.fail("expected the daemon to reject the stream")
        self.assertEqual(unknown.exception.status_code, 404)
        assert unknown.exception.problem is not None
        self.assertEqual(unknown.exception.problem["code"], "unknown_task")

    async def test_fair_submit_script(self) -> None:
        await self.check_submitter("fair_submit.py")

    async def test_batch_submit_script(self) -> None:
        output = await self.check_submitter("batch_submit.py")
        # One later call per source gets its turn after that source's
        # first batch item, even though the sources may interleave.
        self.assertEqual(output.count(b"git log -1 --oneline completed"), 2)
        self.assertEqual(output.count(b"git rev-parse HEAD completed"), 8)

    async def assert_submitter_exit(self, returncode: int | None, output: bytes) -> None:
        # The examples print states only. Read the private fixture before
        # teardown so a failed task's error and leases survive in CI.
        if returncode != 0:
            try:
                page = await self.client.list_tasks()
                details = {
                    task["id"]: task["status"]
                    for task in page["items"]
                    if task["status"]["state"] != "completed"
                }
                output += f"\nDaemon statuses: {details!r}".encode()
            except Exception as exc:
                # Missing or malformed responses must preserve the original failure.
                output += f"\nStatus readback failed: {type(exc).__name__}".encode()
        self.assertEqual(returncode, 0, output)

    async def test_submitter_diagnostic_preserves_failure(self) -> None:
        created = await self.client.create_task({**self.spec, "commands": ["exit 7"]})
        task_id = created["id"]
        async with self.client.stream_task_events(task_id) as events:
            failed = [task async for task in events][-1]
        self.assertEqual(failed["status"]["state"], "failed")
        error = failed["status"]["error"]
        self.assertIsNotNone(error)
        self.assertIn("command error", error)
        output = f"Accepted {task_id}\n{task_id} failed\n".encode()
        with self.assertRaises(AssertionError) as failure:
            await self.assert_submitter_exit(1, output)
        message = str(failure.exception)
        self.assertIn("Accepted", message)
        self.assertIn(error, message)
        self.assertIn("leases", message)
        with patch.object(self.client, "list_tasks", return_value={"items": [{"id": task_id}]}):
            with self.assertRaises(AssertionError) as malformed:
                await self.assert_submitter_exit(23, output)
        self.assertIn("23 != 0", str(malformed.exception))
        self.assertIn("Accepted", str(malformed.exception))
        self.assertIn("KeyError", str(malformed.exception))
        with patch.object(self.client, "list_tasks", side_effect=ConnectionError):
            with self.assertRaises(AssertionError) as unavailable:
                await self.assert_submitter_exit(1, output)
        self.assertIn("Accepted", str(unavailable.exception))
        self.assertIn("ConnectionError", str(unavailable.exception))

    async def check_submitter(self, script: str) -> bytes:
        process = await asyncio.create_subprocess_exec(
            sys.executable,
            SDK / "examples" / script,
            self.repo,
            "--server",
            self.url,
            cwd=self.repo.parent,
            stdout=asyncio.subprocess.PIPE,
            stderr=asyncio.subprocess.STDOUT,
        )
        self.addAsyncCleanup(stop, process)
        output, _ = await asyncio.wait_for(process.communicate(), timeout=30)
        await self.assert_submitter_exit(process.returncode, output)
        self.assertEqual(output.count(b" completed\n"), 10)
        completed = (await self.client.list_tasks(state="completed"))["items"]
        self.assertEqual(len(completed), 10)
        label, *accepted = output.splitlines()[0].decode().split()
        self.assertEqual(label, "Accepted")
        self.assertCountEqual(accepted, [task["id"] for task in completed])
        if script == "fair_submit.py":
            printed = [line.split()[0] for line in output.decode().splitlines()[1:]]
            self.assertCountEqual(printed, accepted)
        self.assertFalse(any((self.repo / ".git/worktrees").glob("*")))
        self.assertFalse(any((self.repo.parent / "worktrees/.hocket-owners").glob("*")))
        for task in completed:
            self.assertIsNone(task["status"]["error"])
            self.assertEqual(
                task["status"]["leases"], {"cpu": False, "io": False, "llm_streams": []}
            )
            self.assertFalse((self.repo.parent / "worktrees" / task["id"]).exists())
        return output

    async def test_agent_script(self) -> None:
        agent = await asyncio.create_subprocess_exec(
            sys.executable,
            SDK / "examples" / "agent.py",
            self.repo,
            "--server",
            self.url,
            "--idempotency-key",
            "example",
            cwd=self.repo.parent,
            stdout=asyncio.subprocess.PIPE,
            stderr=asyncio.subprocess.STDOUT,
        )
        self.addAsyncCleanup(stop, agent)
        output, _ = await asyncio.wait_for(agent.communicate(), timeout=15)
        self.assertEqual(agent.returncode, 0, output)
        self.assertIn(b"completed", output)
        self.assertIn(b"Fixture commit", output)
