"""Offline checks for handoff, timing evidence and the strict acceptance rule."""
import asyncio
import copy
import gzip
import json
import tempfile
import unittest
from pathlib import Path

from verify import (HERE, partial, passed, validate_fair, verify_sources)
from trial import Permits


class Handoff(unittest.IsolatedAsyncioTestCase):
    async def test_reacquisition_cannot_barge(self):
        gate = Permits(1)
        seen = []

        async def visit(name):
            async with gate:
                seen.append(name)

        async with gate:
            first = asyncio.create_task(visit("cleanup"))
            await asyncio.sleep(0)
        await visit("worker")
        await first
        self.assertEqual(seen, ["cleanup", "worker"])
        self.assertEqual(gate.free, 1)

    async def test_cancel_before_and_after_handoff(self):
        gate = Permits(1)

        async def waiter():
            async with gate:
                return 1

        async with gate:
            tasks = [asyncio.create_task(waiter()) for _ in range(3)]
            await asyncio.sleep(0)
            tasks[0].cancel()
        tasks[1].cancel()
        results = await asyncio.gather(*tasks, return_exceptions=True)
        self.assertIsInstance(results[0], asyncio.CancelledError)
        self.assertIsInstance(results[1], asyncio.CancelledError)
        self.assertEqual(results[2], 1)
        self.assertEqual(gate.free, 1)


class Audit(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        folder = HERE.parents[3] / "docs/repair-fair"
        cls.data = json.loads(gzip.decompress((folder / "101-async-base-thread.json.gz").read_bytes()))
        cls.durations = verify_sources()

    def validate(self, data):
        return validate_fair(data, 101, "async", "thread", 48, self.durations, data["python"])

    def test_archive_and_tampering(self):
        self.validate(self.data)
        for key, bad in (("source", "z"), ("dispatch", 0), ("slot", 0), ("exit", 0),
                         ("delay_ms", 4000), ("release", 0), ("ok", False)):
            with self.subTest(key=key), self.assertRaises(ValueError):
                d = copy.deepcopy(self.data)
                d["rows"][0][d["keys"].index(key)] = bad
                self.validate(d)
        with self.assertRaises(ValueError):
            d = copy.deepcopy(self.data)
            d["rows"].pop()
            self.validate(d)

    def test_threshold_and_planned_time(self):
        fast = {"due": 0, "submit": 5, "done": 999999}
        slow = dict(fast, done=1000000)
        self.assertFalse(passed({"busy": [fast]*99}))
        self.assertTrue(passed({"busy": [fast]*95 + [slow]*5}))
        self.assertFalse(passed({"busy": [fast]*94 + [slow]*6}))

    def test_missing_and_timeout_count_against_denominator(self):
        with tempfile.TemporaryDirectory() as temp:
            p = Path(temp) / "incomplete.json"
            p.write_text(json.dumps(dict(n=10, planned=[0, 100, 200], error="TimeoutError",
                                        rows=[dict(kind="git", id=0, done=10, ok=True),
                                              dict(kind="git", id=1, ok=False)])))
            result = partial(p)
            self.assertIn("1/3 under 1 s, p95=inf", result)
            self.assertIn("1 unsent, 1 unsuccessful or pending", result)
            self.assertIn("10/10 repairs incomplete", result)


if __name__ == "__main__":
    unittest.main()
