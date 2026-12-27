"""Offline checks on the retained public SDK pilot and failed readback."""
import copy
import gzip
import json
import math
import unittest

import verify as audit
from readout import collect, combine


class ClientEvidence(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.folder = audit.ROOT/"docs/repair-client-pilot"
        cls.local, cls.plain, cls.failed = [
            json.loads(gzip.decompress(f.read_bytes())) for f in sorted(cls.folder.glob("*.gz"))
        ]
        cls.history = audit.source()

    def test_captured_wheel_and_coverage(self):
        meta, complete = audit.verify(self.folder)
        self.assertEqual(len(complete), 2)
        self.assertEqual(meta["state"], "arm-stop")
        self.assertEqual(meta["losses"][0]["repairs"], 119)
        self.assertEqual(meta["losses"][0]["failures"], 1)
        self.assertEqual(len(meta["losses"][0]["timed"]), 56)
        self.assertEqual(meta["losses"][0]["first_missing"], 1)
        self.assertEqual(list(combine([collect(*x) for x in complete])), [])

    def test_no_performance_credit_for_failed_readback(self):
        meta, complete = audit.verify(audit.ROOT/"docs/repair-client-rejected")
        self.assertFalse(complete)
        self.assertEqual(meta["losses"][0]["repairs"], 8)
        self.assertEqual(meta["state"], "arm-stop")

    def test_reject_dropped_readback_or_nonterminal_evidence(self):
        for field, value in (("closed", None), ("state", "failed"), ("clear", False),
                             ("permit", 0), ("source", -1), ("delay_ms", 99999)):
            d = copy.deepcopy(self.plain)
            d["rows"][0][d["keys"].index(field)] = value
            with self.subTest(field=field), self.assertRaises((TypeError, ValueError)):
                audit.validate(d, d["case"], self.history)
        d = copy.deepcopy(self.plain)
        del d["audit"]["read_back"]
        with self.assertRaisesRegex(ValueError, "cleanup"):
            audit.validate(d, d["case"], self.history)

    def test_missed_or_unstarted_plans_do_not_disappear(self):
        with self.assertRaisesRegex(ValueError, "9/128 repairs missing"):
            audit.validate(self.failed, self.failed["case"], self.history)
        data = dict(self.failed, rows=self.failed["rows"][:129])
        loss = audit.loss(data, data["case"])
        self.assertEqual(loss["missing"], 70)
        self.assertEqual(loss["timed"], [math.inf]*56)
        loss = audit.loss(dict(outcome="not-started"), ["G", 1024, 2, 4])
        self.assertEqual(loss["first_missing"], 1024)
        self.assertEqual(loss["missing"], 201)
        self.assertEqual(loss["actual"], [math.inf]*160)
        self.assertIsNone(loss["last"])

    def test_registered_orders_are_balanced(self):
        order = audit.cases("full")
        self.assertEqual(len(order), 22)
        for i in (0, 6, 12):
            self.assertEqual(sorted(c[0] for c in order[i:i+6]), sorted("AaPpGg"))
        self.assertEqual([c[0] for c in order[-4:]], list("GAag"))


if __name__ == "__main__":
    unittest.main()
