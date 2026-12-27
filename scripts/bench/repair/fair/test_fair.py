"""Offline checks for handoff, timing evidence and the strict acceptance rule."""
import asyncio
import copy
import gzip
import json
import tempfile
import unittest
from pathlib import Path

import verify
import synthetic
from verify import (partial, passed, series, validate_fair, verify_sources)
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
        cls.folder = synthetic.temporary(cls)
        synthetic.replay(cls.folder, verify)
        cls.data = json.loads(gzip.decompress((cls.folder / "101-async-base-thread.json.gz").read_bytes()))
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

    def test_legacy_anchor_partial_preserves_coverage(self):
        with tempfile.TemporaryDirectory() as temp:
            path = Path(temp) / "incomplete.json"
            data = dict(arm="async", seed=2, samples=[], rows=[
                dict(kind="git", id=0, done=500, ok=True),
                dict(kind="git", id=1, ok=False),
                dict(kind="git", id=2, done=None),
                dict(kind="fix", id=4, done=1234, ok=True),
            ])
            raw = json.dumps(data)
            path.write_text(raw)
            result = partial(path)
            self.assertIn("v1 FIFO async anchor 2", result)
            self.assertIn("original error unrecorded", result)
            self.assertIn("1/161 under 1 s, p95=inf", result)
            self.assertIn("158 unsent, 2 unsuccessful or pending", result)
            self.assertIn("1023/1024 repairs incomplete", result)
            self.assertEqual(path.read_text(), raw)
            with self.assertRaisesRegex(ValueError, "partial evidence"):
                series(path.parent)
            path.write_text(json.dumps(dict(data, seed=7)))
            self.assertIn("unavailable", partial(path))

    def test_complete_v2_and_legacy_anchors(self):
        meta, _, _, anchors, runs = series(self.folder)
        self.assertEqual(len(meta["order"]), 28)
        self.assertEqual([len(a["timed"]) for a in anchors.values()], [160]*3)
        self.assertEqual(len(runs), 12)
        self.assertTrue(all(passed(r) for r in runs.values()))


if __name__ == "__main__":
    unittest.main()
