"""Verify the published small controls and reject changes to observed evidence."""
import asyncio
import copy
import gzip
import json
import unittest

import verify as audit
from summarize import passes, summarize
from workload import HERE
from calls import CallQueue


class Evidence(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.case = ["async", 128, 0, "batch", 4]
        path = HERE.parents[3]/"docs/repair-scale"/audit.filename(cls.case)
        cls.original = json.loads(gzip.decompress(path.read_bytes()))

    def test_controls_are_not_primary(self):
        records = audit.validate(self.original, self.case)
        self.assertEqual(records["git", 0]["submitted_no"], 129)
        self.assertFalse(passes(summarize(self.original, records)))

    def test_reject_changed_order_owner_wait_and_completion(self):
        for key, invalid in (("submitted_no", 0), ("permit_no", 0), ("source", "unknown"),
                             ("delay_ms", 99999), ("done", None), ("ok", False)):
            with self.subTest(key=key), self.assertRaises(ValueError):
                altered = copy.deepcopy(self.original)
                altered["rows"][0][altered["keys"].index(key)] = invalid
                audit.validate(altered, self.case)

    def test_missing_checks_are_infinite(self):
        data = dict(self.original, outcome="TimeoutError", rows=[], correct=0, samples=[], health=[])
        self.assertIn("0/57 under 1s, p95 inf", audit.stopped(data))
        self.assertIn("128 incomplete repairs", audit.stopped(data))
        self.assertIn("latest observation unknown", audit.stopped(data))
        self.assertIn("57 unsent", audit.stopped(data))

    def test_early_stop_preserves_submit_failure_and_missing_coverage(self):
        data = copy.deepcopy(self.original)
        data.update(outcome="ValueError", error="host pressure", rows=data["rows"][:130],
                    correct=0, samples=[], health=[])
        for field, val in (("done", None), ("ok", False)):
            data["rows"][129][data["keys"].index(field)] = val
        text = audit.stopped(data)
        self.assertIn("host pressure", text)
        self.assertIn("55 unsent, 1 submitted without success, 56 missing done", text)
        self.assertIn("Digest 0/14 under 1s", text)
        self.assertIn("128 missing fix rows", text)
        with self.assertRaises(ValueError):
            audit.validate(data, self.case, interrupted=True)

    def test_cutoff_and_eight_minute_tail(self):
        folder = HERE.parents[3]/"docs/repair-extension"
        for seed, count in ((3, 491), (4, 304)):
            path = folder / f"10000-{seed}-batch-4-hocket.json.gz"
            self.assertEqual(audit.long_waits(json.loads(gzip.decompress(path.read_bytes()))),
                             (count, count))
        for n, left, last in ((4096, 3602, 143575475), (10000, 8849, 335180695)):
            path = folder / f"{n}-3-batch-4-fixed.json.gz"
            text = audit.stopped(json.loads(gzip.decompress(path.read_bytes())))
            self.assertIn(f"{left} without first entry", text)
            self.assertIn(f"{left} missing fix rows", text)
            self.assertIn(f"latest observation {last} us (release)", text)
            self.assertIn("Censored", text)

    def test_host_stop_is_a_rejection_with_the_full_denominator(self):
        case = ["async", 4096, 1, "batch", 4]
        path = HERE.parents[3]/"docs/repair-scale"/audit.filename(case)
        data = json.loads(gzip.decompress(path.read_bytes()))
        with self.assertRaises(ValueError):
            audit.validate(data, case)
        rows = audit.validate(data, case, interrupted=True)
        report = summarize(data, rows)
        self.assertFalse(passes(report))
        self.assertEqual(report["outcome"], "rejected")
        self.assertEqual(len(report["busy"]), 536)
        self.assertEqual(len(report["long"]), 4096)
        self.assertEqual(report["long"].count(float("inf")), 82)
        self.assertEqual(report["pending"], 73)
        self.assertIn("535/537 under 1s", audit.stopped(data))
        self.assertIn("62 without first entry", audit.stopped(data))
        self.assertIn("70 missing fix rows", audit.stopped(data))
        self.assertIn("latest observation 241246236 us (release)", audit.stopped(data))
        data["health"][-1][1] = 18
        with self.assertRaisesRegex(ValueError, "30 consecutive"):
            audit.validate(data, case, interrupted=True)

    def test_seeded_history_and_scope(self):
        for seed in range(5):
            sequence = audit.waits(seed)
            self.assertEqual(len(sequence), 4*3072)
            self.assertEqual(sorted(sequence[:3072]), sorted(sequence[3072:6144]))
            self.assertNotEqual(sequence[:3072], sequence[3072:6144])
        self.assertEqual(len(audit.matrix(10000, False)), 37)
        self.assertEqual(len(audit.matrix(None, True)), 21)
        self.assertEqual(len(audit.matrix(None, False, True)), 6)

    def test_threshold(self):
        self.assertFalse(passes(dict(outcome="censored", busy=[10]*100)))
        self.assertFalse(passes(dict(outcome="complete", busy=[999999]*94+[1000000]*6)))
        self.assertTrue(passes(dict(outcome="complete", busy=[999999]*95+[1000000]*5)))


class Contention(unittest.IsolatedAsyncioTestCase):
    async def test_nested_window_and_followups(self):
        q = CallQueue(2)
        q.put_batch_nowait("a", range(3))
        q.put_nowait("b", 3)
        q.put_nowait("a", 4, continuation=True)
        q.put_nowait("b", 5)
        a, b = await q.get(), await q.get()
        with self.assertRaises(asyncio.TimeoutError):
            await asyncio.wait_for(q.get(), 0.01)
        seen = [a.item, b.item]
        self.assertEqual(q.qsize(), 4)
        a.release()
        b.release()
        while not q.empty():
            p = await q.get()
            seen.append(p.item)
            p.release()
        self.assertEqual(sorted(seen), list(range(6)))
        self.assertEqual([i for i in seen if i < 3], [0, 1, 2])


if __name__ == "__main__":
    unittest.main()
