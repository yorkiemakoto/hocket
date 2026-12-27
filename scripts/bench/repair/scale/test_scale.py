"""Verify synthetic controls and reject changes to observed evidence."""
import asyncio
import copy
import unittest

import verify as audit
from summarize import passes, summarize
import workload  # Set up the same queue import path as the driver.
from synthetic import stage, pack
from calls import CallQueue


def sample(interrupted=False):
    rows = []
    n = 128
    for i, delay in enumerate(audit.waits(0)[:n]):
        t = 10 + i*100
        owner = f"dev{i//32}"
        if interrupted and i == n-1:
            rows.append(dict(kind="read", id=i, source=owner, due=0, submit=0))
            continue
        rows.append(stage("read", i, 0, t, owner, delay))
        if interrupted and i == n-3:
            # In flight after entry, unlike the queued read and queued fix.
            rows[-1].update(done=None, ok=None, cleanup=None, off=None)
        elif interrupted and i == n-2:
            rows.append(dict(kind="fix", id=i, source=owner, due=t+8, submit=t+8))
        else:
            rows.append(stage("fix", i, t+8, t+9, owner))
    for (kind, i), (due, owner) in audit.schedule(n, 0, 4).items():
        late = 1000000 if interrupted and (kind, i) == ("git", 56) else 0
        rows.append(stage(kind, i, due, due+late+50, owner))
    for i, r in enumerate(sorted(rows, key=lambda r: r["submit"]), 1):
        r["submitted_no"] = i
    for i, r in enumerate(sorted((r for r in rows if "dispatch" in r), key=lambda r: r["dispatch"]), 1):
        r["permit_no"] = i
    return dict(arm="async", n=n, seed=0, policy="batch", width=4, fixture=audit.FIXTURE,
                launcher="native", keys=audit.FIELDS, protocol=audit.V3, removed=True,
                outcome="ValueError" if interrupted else "complete", cutoff_us=None,
                leases_left=None if interrupted else 0, error="host pressure" if interrupted else None,
                rows=pack(rows, audit.FIELDS), pending=2 if interrupted else 0,
                correct=n-3 if interrupted else n, sample_keys=audit.METRICS,
                samples=[[1, 0, 0, 0, 0, 0, 0, 0, 1]],
                health=[[i, 19, 0, 0, 2**40] for i in range(30 if interrupted else 1)])


class Evidence(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.case = ["async", 128, 0, "batch", 4]
        cls.original = sample()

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
        data.update(outcome="ValueError", error="host pressure", rows=[r for r in data["rows"] if r[0] != "fix"][:130],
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
        data = dict(keys=["kind", "due", "submit", "start"],
                    rows=[["read", 0, 1, t] for t in (480000000, 480000001, 480000002)])
        self.assertEqual(audit.long_waits(data), (2, 1))
        for n in (4096, 10000):
            data = dict(keys=["kind", "id", "start", "done", "release", "ok"],
                        rows=[["read", 0, 10, 20, 42, True], ["fix", 0, 21, 32, 40, True]],
                        n=n, seed=3, width=4, outcome="censored")
            text = audit.stopped(data)
            self.assertIn(f"{n-1} without first entry", text)
            self.assertIn(f"{n-1} missing fix rows", text)
            self.assertIn("latest observation 42 us (release)", text)
            self.assertIn("Censored", text)

    def test_host_stop_is_a_rejection_with_the_full_denominator(self):
        case = self.case
        data = sample(interrupted=True)
        with self.assertRaises(ValueError):
            audit.validate(data, case)
        rows = audit.validate(data, case, interrupted=True)
        report = summarize(data, rows)
        self.assertFalse(passes(report))
        self.assertEqual(report["outcome"], "rejected")
        self.assertEqual(len(report["busy"]), 56)
        self.assertEqual(len(report["long"]), 128)
        self.assertEqual(report["long"].count(float("inf")), 3)
        self.assertEqual(report["pending"], 2)
        self.assertIn("56/57 under 1s", audit.stopped(data))
        self.assertIn("1 without first entry", audit.stopped(data))
        self.assertIn("2 missing fix rows", audit.stopped(data))
        self.assertIn("latest observation 9000058 us (release)", audit.stopped(data))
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
