"""Small offline checks for the registered analysis. No daemon or measured runs."""
import math
import unittest

import identity_report as report


class IdentityReportTests(unittest.TestCase):
    def test_two_clocks_missing_and_strict_boundary(self):
        items = [
            dict(due=0, submit=10000, start=20000, done=1000000, ok=True),
            dict(due=0, submit=10001, start=30000, done=120000, ok=False),
            dict(due=0),
        ]
        result = report.quantiles(items)
        self.assertEqual((result["n"], result["late"], result["verified"]), (3, 1, 1))
        self.assertEqual(result["due_done_lt_1s"], 0)
        self.assertEqual(result["submit_done_lt_1s"], 1)
        self.assertEqual(result["due_start_p50_us"], 30000)
        self.assertEqual(result["submit_start_p50_us"], 19999)
        self.assertEqual(result["due_done_p95_us"], math.inf)
        self.assertEqual(result["submit_start_p99_us"], math.inf)

    def test_strict_busy_and_incomplete_denominators(self):
        sample = dict(cell=1, outcome="complete", rows={("fix", i):dict(kind="fix",
                      ok=True, done=200000) for i in range(1024)})
        def count(window):
            return sum(key == window for key, _ in report.segment_rows(sample))
        self.assertEqual(count("busy"), 1)
        self.assertEqual([count(k) for k in ("first", "timed", "burst", "steady", "digest")],
                         [1, 160, 40, 120, 40])
        sample["outcome"] = "stopped"
        self.assertEqual(count("busy"), 160)

    def test_wall_and_permit_time_of_same_request(self):
        ordered = [dict(id=i, cell=1, due=0, submit=20, dispatch=100, done=105+i)
                   for i in range(20)]
        holders = []
        rows = {i:dict(kind="read", id=i, permit=i, dispatch=a, release=b)
                for i, (a, b) in enumerate([(0, 60), (30, 70), (60, 90), (100, 500)], 1)}
        slow = report.waiting(dict(rows=rows), ordered, {}, holders)
        self.assertEqual((slow["id"], slow["planned_us"], slow["actual_us"]), (18, 123, 103))
        self.assertEqual((slow["both_us"], slow["one_us"], slow["idle_us"]), (40, 30, 10))
        self.assertEqual(sum(r["overlap_us"] for r in holders), slow["held_permit_us"])
        self.assertEqual(slow["held_permit_us"], 110)
        self.assertEqual(slow["wait_us"], 80)

    def test_no_report_is_distinct_from_unstarted(self):
        s = dict(cell=1, **report.plan.schedule("full")[0], rows={}, data={})
        lost = report.coverage(dict(s, outcome="watchdog"))
        empty = report.coverage(dict(s, outcome="untouched"))
        self.assertEqual((lost["planned"], lost["delivery"]), (2249, "unknown"))
        self.assertNotIn("unsent", lost)
        self.assertEqual((empty["unsent"], empty["missing_success"]), (2249, 2249))

    def test_snapshot_coverage_is_conditional(self):
        row = dict(permit=1, headers=7, terminal=11)
        data = dict(case=["g"], audit=dict(fallbacks=dict(create=0, remove=0, unknown=0,
                    head_reflog=0)), snapshots={"1":dict(provisioning=8, running=10)})
        report.observe(data, {1:row})
        self.assertEqual(report.split([row], "provisioning", "running"), [2])
        self.assertEqual(report.split([row], "running", "start"), [])
        data["snapshots"]["1"]["running"] = 7
        with self.assertRaises(ValueError):
            report.observe(data, {1:row})
