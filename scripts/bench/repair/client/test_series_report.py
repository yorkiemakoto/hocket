"""Cross-check the report ranks from deterministic stage rows."""
from collections import defaultdict
import csv
import io
import math
import unittest
import samples

import series_report as report


class ArchiveTests(samples.FixtureInputs, unittest.TestCase):
    def test_ranks_and_denominators(self):
        cells = []
        jobs = report.run.plan("full")
        groups = defaultdict(list)
        for i, arm in enumerate("ABDCCDBABCADDACB", 1):
            job = jobs[i-1]
            raw = samples.cell(job["case"], job["arm"])
            records = report.stats.receipt_map(raw)
            report.stats.observe(raw, records)
            cells.append(dict(job, cell=i, outcome="complete", data=raw, rows=records,
                              session=dict(cleanup_confirmed=True, delivery="recorded")))
            self.assertEqual(raw["arm"], arm)
            rows = [dict(zip(raw["keys"], row)) for row in raw["rows"]]
            self.assertEqual(len(rows), 2249)
            self.assertTrue(all(r["ok"] is True for r in rows))
            self.assertEqual((rows[1024]["kind"], rows[1024]["id"]), ("git", 0))
            last = max(r["done"] for r in rows if r["kind"] == "fix")
            for row in rows:
                if row["kind"] == "git" and row["id"] != 0:
                    names = ["timed", "burst" if row["id"] <= 40 else "steady"]
                    if row["due"] < last:
                        names.append("busy")
                else:
                    names = ["first" if row["kind"] == "git" else row["kind"]]
                for name in names:
                    for label in (str(i), arm):
                        groups[label, name].append(row)
        tables = report.compute(cells, complete=True)
        for table in ("latency", "repairs"):
            for r in csv.DictReader(io.StringIO(report.stats.to_csv(tables[table]).decode())):
                key = r["arm"] if r["cell"] == "pool" else str(r["cell"])
                items = groups.pop((key, r.get("window", r.get("kind"))))
                self.assertEqual(len(items), int(r["n"]))
                self.assertEqual(int(r["verified"]), len(items))
                for origin in ("due", "submit"):
                    for end in ("start", "done"):
                        values = sorted(t[end]-t[origin] for t in items)
                        for q in (50, 95, 99):
                            self.assertEqual(int(r[f"{origin}_{end}_p{q}_us"]),
                                             values[math.ceil(q*len(items)/100)-1])
                        self.assertEqual(int(r[f"{origin}_{end}_lt_1s"]),
                                         sum(v < 1000000 for v in values))
        self.assertFalse(groups)

    def test_configured_arm_uses_the_sdk(self):
        spec = report.run.plan("full")[2]
        self.assertEqual(spec["arm"], "D")
        self.assertIn(report.transport(spec)["arm"], "AC")
        self.assertEqual(spec["role"], "candidate")

    def test_missing_reply_is_unknown(self):
        spec = dict(report.run.plan("full")[2], cell=3, rows={}, data={}, outcome="unknown",
                    session=dict(delivery="unknown", cleanup_confirmed=False))
        counts = report.coverage(spec)
        self.assertEqual(counts["planned"], 2249)
        self.assertEqual(counts["delivery"], "unknown")
        self.assertIsNone(counts["verified_fixes"])
        self.assertFalse(counts["cleanup_confirmed"])
