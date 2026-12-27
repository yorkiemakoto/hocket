"""Deterministic, offline single-loop schedules with the actual SDK queues."""
import asyncio
import itertools
import json
import tempfile
import sys
import types
import unittest
from contextlib import asynccontextmanager
from pathlib import Path
from unittest.mock import patch

# Avoid importing an HTTP stack just to exercise the queue and example.
HERE = Path(__file__).resolve().parent
sdk = types.ModuleType("hocket")
sdk.__path__ = [str(HERE.parents[3]/"sdk/python/src/hocket")]
with patch.dict(sys.modules, hocket=sdk), patch.object(sys, "path", [str(HERE), *sys.path]):
    from hocket.admission import Admission, FairQueue
    from hocket.batches import BatchQueue
    from hocket.call_queue import CallQueue
    sdk.Admission, sdk.FairQueue = Admission, FairQueue
    sdk.BatchQueue, sdk.CallQueue = BatchQueue, CallQueue
    sdk.AsyncHocketClient, sdk.TaskSpec = object, dict
    import diagnose
    import measure
    from measure import Cell, RepairExecutor


class NativeDiagnostics(unittest.IsolatedAsyncioTestCase):
    def make(self, directory):
        with patch.object(measure.run, "fixture", return_value="synthetic"):
            cell = measure.GitCell(Path(directory), ["D", 8, 0, 1], None)
        cell.origin = measure.clock()
        for i in (1, 2):
            cell.rows[i] = dict(permit=i, kind="read", id=i, slot=cell.us(), send=cell.us(), done=None)
        cell.issued = 2
        return cell

    async def test_first_error_closes_gate_before_waiter_spawns(self):
        for op in ("add", "remove"):
            started, proceed = asyncio.Event(), asyncio.Event()
            calls = []

            async def execute(argv, *args):
                calls.append(argv[2])
                started.set()
                await proceed.wait()
                return 128, b"", b"fatal: error reading /sensitive/path/commondir"

            with tempfile.TemporaryDirectory() as d, patch.object(measure.run, "execute", execute):
                cell = self.make(d)
                first = asyncio.create_task(cell.worktree(cell.rows[1], op))
                await asyncio.wait_for(started.wait(), 1)
                other = asyncio.create_task(cell.worktree(cell.rows[2], "add"))
                await asyncio.sleep(0)
                proceed.set()
                with self.assertRaisesRegex(ValueError, "worktree "+op):
                    await first
                with self.assertRaises(asyncio.CancelledError):
                    await other
                self.assertEqual(calls, [op])
                event, = cell.audit["operations"]
                self.assertEqual((event["code"], event["git"]), (128, ["commondir"]))
                self.assertLessEqual(event["failed_us"], cell.halt["us"])
                self.assertLessEqual(cell.halt["us"], event["end"])
                self.assertNotIn("sensitive", json.dumps(cell.audit))
                self.assertFalse(cell.registry.locked())

    async def test_independent_registries_and_payload_do_not_block(self):
        async def execute(*args):
            return 0, b"", b""

        with tempfile.TemporaryDirectory() as a, tempfile.TemporaryDirectory() as b, \
             patch.object(measure.run, "execute", execute):
            one, two = self.make(a), self.make(b)
            async with one.registry:
                await asyncio.wait_for(two.worktree(two.rows[1], "remove"), 1)
            with one.operation(one.rows[1], "command") as command:
                await asyncio.wait_for(one.worktree(one.rows[2], "add"), 1)
                command["code"] = 0
            self.assertEqual(one.audit["operations"][1]["peers"], [1])
            self.assertFalse(one.stopped() or two.stopped())

    async def test_unknown_process_status_is_not_zero(self):
        for error in (asyncio.TimeoutError(), asyncio.CancelledError(), OSError("private")):
            with tempfile.TemporaryDirectory() as d, patch.object(measure.run, "execute", side_effect=error):
                cell = self.make(d)
                with self.assertRaises(type(error)):
                    await cell.worktree(cell.rows[1], "add")
                event, = cell.audit["operations"]
                self.assertIsNone(event["code"])
                self.assertEqual(event["error"], type(error).__name__)
                self.assertNotIn("git_add", cell.audit)
                self.assertTrue(cell.stopped())

    def test_only_recognized_tracing_fields_survive(self):
        warn = b"primary worktree backend failed, using fallback "
        logs = (warn+b"Could not initialize the linked worktree HEAD and its reflog "
                b"\x1b[3mtask\x1b[0m=private\n"+warn+b"path=/private\n"+warn+b"other\n")
        self.assertEqual(measure.fallback_counts(logs),
                         dict(create=1, remove=1, head_reflog=1, unknown=1))

    async def test_weighted_group_keeps_started_turns_and_idempotent_release(self):
        queue = diagnose.Budget(1)
        for i in range(12):
            for group in (True, False):
                queue.put_nowait(group, group)
        seen = []
        with patch.dict(FairQueue.get.__globals__, monotonic_ns=itertools.count().__next__):
            for _ in range(12):
                ticket = await asyncio.wait_for(queue.get(), 1)
                seen.append(ticket.item)
                ticket.release()
                ticket.release()
        self.assertEqual(seen.count(True), 4)
        self.assertEqual(seen.count(False), 8)
        self.assertEqual(queue._free, 1)


class Client:
    def __init__(self, states, *, hold_post=None, hold_exit=None):
        self.states = states
        self.hold_post, self.hold_exit = hold_post, hold_exit
        self.post, self.exit = asyncio.Event(), asyncio.Event()
        self.second_post = asyncio.Event()
        self.closing, self.waiting = asyncio.Event(), asyncio.Event()
        self.started, self.closed = [], []

    async def create_task(self, spec):
        i = len(self.started)
        self.started.append(i)
        if i == 1:
            self.second_post.set()
        if self.hold_post == i:
            await self.post.wait()
        if self.states[i] == "post_error":
            raise OSError("transport")
        return {"id": str(i)}

    @asynccontextmanager
    async def stream_task_events(self, task):
        i = int(task)
        state = self.states[i]

        async def events():
            if state == "suspend_then_fail":
                yield {"status": {"state": "suspended_llm",
                                  "leases": {"cpu": False, "io": False, "llm_streams": ["mock"]}}}
                await self.second_post.wait()
            if state == "waiting":
                self.waiting.set()
                await self.post.wait()
            if state == "eof":
                return
            if state == "broken":
                raise OSError("read")
            yield {"status": {"state": "failed" if state == "suspend_then_fail" else state,
                              "updated_at": "2026-12-27T00:00:00+00:00",
                              "error": "worktree error: /private" if state == "failed" else None,
                              "leases": {"cpu": False, "io": False, "llm_streams": []}}}

        try:
            yield events()
        finally:
            if self.hold_exit == i:
                self.closing.set()
                await self.exit.wait()
            if state == "close_error":
                raise OSError("close")
            self.closed.append(i)


class Dispatch(unittest.IsolatedAsyncioTestCase):
    def test_unexported_repairs_require_integer_counts(self):
        cell = Cell.__new__(Cell)
        cell.expected = [measure.run.artifacts(i) for i in (0, 1)]
        cell.waits = [100]*3
        cell.us = lambda: 100
        cell.stopped = lambda: True
        request, answer, diff, report = cell.expected[0]
        with tempfile.TemporaryDirectory() as tmp:
            cell.files = root = Path(tmp)
            (root/"2.patch").write_text(diff)
            for kind, ext, value in [
                ("read", "request", dict(request, failure=[5000, False, 499])),
                ("fix", "report", dict(report, passed=3.0)),
                ("fix", "report", dict(report, failed=False)),
            ]:
                (root/f"2.{ext}").write_text(json.dumps(value))
                row = dict(kind=kind, id=2)
                with self.assertRaises(ValueError):
                    cell.terminal(row)
                self.assertNotIn("done", row)
                self.assertNotIn("export", row)
                self.assertFalse((root/"2.answer").exists())
            for kind, ext, value in [("read", "request", request), ("fix", "report", report)]:
                (root/f"2.{ext}").write_text(json.dumps(value))
                row = dict(kind=kind, id=2)
                cell.terminal(row)
                self.assertTrue(row["ok"])
            self.assertEqual((root/"2.answer").read_text(), answer)
            self.assertEqual(row["export"], 0)

    async def test_fixture_setup_error_retains_cleanup(self):
        with patch.object(measure, "installed", return_value={}), \
             patch.object(measure.run, "fixture", side_effect=OSError("private")):
            result = await measure.child(["A", 8, 0, 4], None, None, None)
        self.assertEqual(result["outcome"], "setup-error")
        self.assertEqual(result["setup_error"], "OSError")
        self.assertEqual(result["rows"], [])
        self.assertTrue(result["removed"])
        self.assertNotIn("private", str(result))

    async def test_cleanup_failure_preserves_original_observations(self):
        class BrokenRoot:
            def __enter__(self):
                return "."

            def __exit__(self, *args):
                raise OSError("cleanup")

        async def fail(cell, binary, output):
            cell.receipt("read", 0, 0, 0)
            raise ValueError("failed")

        cell = Cell.__new__(Cell)
        cell.process, cell.peak_live, cell.commit = None, 0, "fixture"
        cell.rows, cell.exits, cell.audit, cell.samples = {}, {}, {}, []
        cell.us = lambda: 10
        with patch.object(measure, "installed", return_value={}), \
             patch.object(measure.tempfile, "TemporaryDirectory", return_value=BrokenRoot()), \
             patch.object(measure, "Cell", return_value=cell), patch.object(Cell, "measure", fail):
            result = await measure.child(["A", 8, 0, 4], None, None, None)
        self.assertEqual(result["outcome"], "ValueError")
        self.assertEqual(result["cleanup_error"], "OSError")
        self.assertFalse(result["removed"])
        self.assertEqual(len(result["rows"]), 1)

    def make(self, client, keys, queue=CallQueue, window=1):
        cell = Cell.__new__(Cell)
        cell.us = itertools.count().__next__
        cell.root, cell.origin = Path("."), 0
        cell.executor = RepairExecutor(client, cell.us)
        cell.command = lambda *args: ["echo"]
        cell.posting = False
        cell.limit = asyncio.BoundedSemaphore(32)
        cell.issued = cell.live = cell.peak_live = cell.completed = 0
        cell.finished = asyncio.get_running_loop().create_future()
        cell.tasks, cell.rows, cell.exits = set(), {}, {}
        cell.n, cell.waits, cell.arrivals = 0, [1]*128, keys
        cell.queue = queue(window)
        for kind, i in keys:
            key = cell.receipt(kind, i, 0, 0)
            cell.queue.put_nowait(0, key)
            cell.exits[key].set()
        cell.spawn(cell.worker())
        return cell

    async def join(self, cell):
        tasks = list(cell.tasks)
        for task in tasks:
            task.cancel()
        await asyncio.gather(*tasks, return_exceptions=True)
        self.assertEqual(cell.live, 0)
        for _ in range(32):
            await asyncio.wait_for(cell.limit.acquire(), 1)
        for row in cell.rows.values():
            if "permit" in row:
                self.assertIn("release", row)

    async def test_two_archived_transitions_and_cancelled_terminal(self):
        # The second call waited for a release in the old driver.
        for queue, first, following, state in [
            (BatchQueue, ("read", 31), ("fix", 126), "failed"),
            (CallQueue, ("digest", 3), ("git", 16), "failed"),
            (CallQueue, ("git", 0), ("git", 1), "cancelled"),
        ]:
            with self.subTest(state=state, first=first):
                client = Client([state, "waiting"], hold_post=1)
                cell = self.make(client, [first, following], queue)
                try:
                    with self.assertRaises(ValueError):
                        await asyncio.wait_for(cell.finished, 2)
                    self.assertEqual(client.started, [0])
                    row = cell.rows[first]
                    self.assertEqual(row["state"], state)
                    self.assertLessEqual(row["terminal"], cell.halt["us"])
                    self.assertLess(cell.halt["us"], row["close_attempt"])
                    self.assertLess(row["closed"], row["release"])
                    self.assertNotIn("send", cell.rows[following])
                    if state == "failed":
                        self.assertEqual(row["reason"], ["worktree error"])
                finally:
                    await self.join(cell)

    async def test_other_observer_can_finish_while_failure_is_closing(self):
        client = Client(["failed", "completed", "waiting"], hold_exit=0)
        cell = self.make(client, [("git", i) for i in range(3)], window=2)
        await asyncio.wait_for(client.closing.wait(), 2)
        self.assertTrue(cell.stopped())
        self.assertEqual(cell.halt["sent"], 2)
        client.exit.set()
        with self.assertRaises(ValueError):
            await asyncio.wait_for(cell.finished, 2)
        await self.join(cell)
        self.assertTrue(cell.rows["git", 1]["ok"])
        self.assertEqual(client.started, [0, 1])

    async def test_late_read_does_not_enqueue_a_fix(self):
        client = Client(["failed", "completed"], hold_exit=0)
        cell = self.make(client, [("digest", 3), ("read", 1)], window=2)
        cell.files, cell.expected = None, None
        with patch.object(measure, "replay"):
            await asyncio.wait_for(client.closing.wait(), 2)
            client.exit.set()
            with self.assertRaises(ValueError):
                await asyncio.wait_for(cell.finished, 2)
        await self.join(cell)
        self.assertTrue(cell.rows["read", 1]["ok"])
        self.assertNotIn(("fix", 1), cell.rows)

    async def test_post_already_started_ack_or_unknown(self):
        for acknowledge in (False, True):
            client = Client(["failed", "completed", "waiting"], hold_post=1, hold_exit=0)
            cell = self.make(client, [("git", i) for i in range(3)], window=2)
            await asyncio.wait_for(client.closing.wait(), 2)
            self.assertTrue(cell.stopped())
            if acknowledge:
                client.post.set()
            client.exit.set()
            with self.assertRaises(ValueError):
                await asyncio.wait_for(cell.finished, 2)
            await self.join(cell)
            row = cell.rows["git", 1]
            self.assertLess(row["send"], cell.halt["us"])
            self.assertEqual("ack" in row, acknowledge)
            self.assertNotIn("terminal", row)
            self.assertNotIn("send", cell.rows["git", 2])
            self.assertEqual(client.started, [0, 1])

    async def test_cancel_while_watching_records_close_and_unknown_remote_state(self):
        client = Client(["waiting", "waiting"])
        cell = self.make(client, [("git", 0), ("git", 1)])
        await asyncio.wait_for(client.waiting.wait(), 2)
        cell.finished.cancel()
        await self.join(cell)
        row = cell.rows["git", 0]
        self.assertEqual(client.started, [0])
        self.assertIn("ack", row)
        self.assertNotIn("terminal", row)
        self.assertLess(row["close_attempt"], row["closed"])

    async def test_failures_during_post_read_and_close(self):
        for state in ("post_error", "eof", "broken", "close_error"):
            with self.subTest(state=state):
                client = Client([state, "waiting"])
                cell = self.make(client, [("git", 0), ("git", 1)])
                with self.assertRaises((OSError, ValueError)):
                    await asyncio.wait_for(cell.finished, 2)
                await self.join(cell)
                self.assertEqual(client.started, [0])
                row = cell.rows["git", 0]
                self.assertIn("send", row)
                self.assertEqual("ack" in row, state != "post_error")
                self.assertEqual("close_attempt" in row, state != "post_error")
                self.assertEqual("closed" in row, state in ("eof", "broken"))
                self.assertNotIn("ok", row)

    async def test_failure_after_suspension_does_not_resend_or_reclaim_twice(self):
        client = Client(["suspend_then_fail", "waiting", "waiting"])
        cell = self.make(client, [("read", 0), ("git", 0), ("git", 1)])
        with self.assertRaises(ValueError):
            await asyncio.wait_for(cell.finished, 2)
        await self.join(cell)
        row = cell.rows["read", 0]
        self.assertEqual(row["suspend"], row["release"])
        self.assertLess(row["release"], row["terminal"])
        self.assertEqual(client.started, [0, 1])
        self.assertNotIn(("fix", 0), cell.rows)

    async def test_cancel_observer_before_first_poll(self):
        client = Client(["completed", "waiting"])
        cell = self.make(client, [("git", 0), ("git", 1)])
        dispatch = cell.spawn

        def cancel(coro, *, observer):
            before = cell.tasks.copy()
            dispatch(coro, observer=observer)
            (cell.tasks-before).pop().cancel()

        cell.spawn = cancel
        with self.assertRaises(asyncio.CancelledError):
            await asyncio.wait_for(cell.finished, 2)
        await self.join(cell)
        self.assertEqual(client.started, [0])
        self.assertIn("ack", cell.rows["git", 0])
        self.assertNotIn("watch", cell.rows["git", 0])

    async def test_success_reuses_permit(self):
        client = Client(["completed", "completed"])
        cell = self.make(client, [("git", 0), ("git", 1)])
        await asyncio.wait_for(cell.finished, 2)
        await self.join(cell)
        self.assertEqual(client.started, client.closed)
        self.assertEqual(cell.completed, 2)
        self.assertIsNone(cell.halt)
        for r in cell.rows.values():
            self.assertLess(r["ack"], r["terminal"])
            self.assertLess(r["closed"], r["done"])


if __name__ == "__main__":
    unittest.main()
