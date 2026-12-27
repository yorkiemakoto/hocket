"""Offline checks on the retained public SDK pilot and failed readback."""
import copy
import gzip
import json
import math
import shutil
import tempfile
from pathlib import Path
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

    def test_actual_unconfirmed_posts_are_distinct_from_unsent(self):
        main = audit.ROOT/"docs/repair-client"
        full = json.loads(gzip.decompress((main/"cell-04.json.gz").read_bytes()))
        for data, after, plan, sent, ack, terminal in [
            (self.failed, 320, 327, 320, 319, 315), (full, 51, 2249, 51, 50, 47)
        ]:
            loss = audit.loss(data, data["case"])
            self.assertEqual(loss["after_failure"], [after])
            stages = loss["stages"]
            self.assertEqual((stages["planned"], stages["sent"], stages["ack"], stages["terminal"]),
                             (plan, sent, ack, terminal))
            self.assertEqual(stages["unconfirmed"], 1)
            self.assertEqual(stages["unresolved"], ack-terminal)
            self.assertEqual(stages["unsent"], plan-sent)
        self.assertEqual(loss["missing"], 163)
        self.assertEqual(loss["short"], dict(planned=201, received=38, dispatched=21, sent=21,
                         ack=20, terminal=19, unconfirmed=1, unresolved=1, unsent=180,
                         closed=18, verified=18))

    def test_current_verifier_rejects_post_after_halt_even_on_tied_clocks(self):
        # The first row was already in flight, with unknown acceptance.
        row = dict(kind="read", id=0, source=0, receipt=1, due=0, submit=0, dispatch=1,
                   permit=1, send=1, release=2)
        data = dict(case=["G", 8, 0, 4], keys=audit.CURRENT_FIELDS, outcome="OSError",
                    audit=dict(halt=dict(us=1, issued=1, sent=1), live_after_join=0,
                               unconfirmed_closes=0),
                    rows=[[row.get(k) for k in audit.CURRENT_FIELDS]])
        loss = audit.loss(data, data["case"])
        self.assertEqual(loss["stages"]["unconfirmed"], 1)
        self.assertEqual(loss["stages"]["unsent"], 31)
        data["audit"]["halt"]["sent"] = 0
        with self.assertRaisesRegex(ValueError, "dispatch after stop"):
            audit.loss(data, data["case"])

    def partial(self, **edits):
        row = dict(kind="read", id=0, source=0, receipt=1, due=0, submit=1, dispatch=2,
                   permit=1, send=3, ack=4, watch=5, headers=6, first=7, terminal=12,
                   state="failed", clear=True, close_attempt=13, closed=14, release=15)
        row.update(edits)
        return dict(case=["G", 8, 0, 4], keys=audit.CURRENT_FIELDS, outcome="ValueError",
                    audit=dict(halt=dict(us=12, issued=1, sent=1), live_after_join=0,
                               daemon_exit=0, unconfirmed_closes=int(row["closed"] is None)),
                    rows=[[row.get(k) for k in audit.CURRENT_FIELDS]])

    def test_partial_order_and_unconfirmed_cleanup(self):
        for edits in (dict(close_attempt=6, closed=6), dict(release=2), dict(release=13),
                      dict(watch=None), dict(headers=None), dict(terminal=16),
                      dict(close_attempt=None), dict(suspend=9, release=8)):
            data = self.partial(**edits)
            with self.subTest(**edits), self.assertRaises(ValueError):
                audit.loss(data, data["case"])
        data = self.partial(suspend=9, release=9, closed=None)
        result = audit.loss(data, data["case"])
        self.assertEqual(result["unconfirmed_closes"], 1)
        self.assertEqual(result["failed"], 1)
        self.assertEqual(result["stages"]["unresolved"], 0)
        data = self.partial(terminal=None, state=None, clear=None, closed=None)
        result = audit.loss(data, data["case"])
        self.assertEqual(result["failures"], 0)
        self.assertEqual(result["stages"]["unresolved"], 1)

    def test_partial_suspend_and_native_clocks(self):
        for edits in (dict(start=9, exit=10, suspend=7, release=7),
                      dict(state=None, terminal=None, clear=None, suspend=15, release=15)):
            data = self.partial(**edits)
            with self.assertRaisesRegex(ValueError, "clock order"):
                audit.loss(data, data["case"])
        for arm in ("A", "D"):
            case = [arm, *self.local["case"][1:]]
            self.assertEqual(audit.loss(self.local, case, self.history)["repairs"], 128)
            for kind, field, value in (("fix", "slot", None), ("fix", "cleanup", None),
                                       ("fix", "release", 0), ("read", "release", 0),
                                       ("read", "suspend", None)):
                data = copy.deepcopy(self.local)
                row = next(r for r in data["rows"] if r[0] == kind)
                row[data["keys"].index(field)] = value
                with self.subTest(arm=arm, field=field), self.assertRaises(ValueError):
                    audit.loss(data, case, self.history)

    def test_invalid_completed_and_bad_exports_get_no_credit(self):
        for clear in (True, False):
            data = self.partial(state="completed", clear=clear)
            if clear:
                data["diagnostics"] = {"1": ["command error"]}
            result = audit.loss(data, data["case"])
            self.assertEqual((result["failures"], result["invalid_completed"]), (1, 1))
            self.assertEqual((result["failed"], result["cancelled"]), (0, 0))
            self.assertEqual(result["stages"]["verified"], 0)
        data = copy.deepcopy(self.plain)
        data["diagnostics"] = {"1": ["unknown"]}
        with self.assertRaisesRegex(ValueError, "diagnostics"):
            audit.validate(data, data["case"], self.history)
        with self.assertRaisesRegex(ValueError, "invalid completed"):
            audit.loss(data, data["case"])
        del data["diagnostics"]
        self.assertEqual(audit.loss(data, data["case"])["repairs"], 128)
        fix = next(row for row in data["rows"] if row[:2] == ["fix", 0])
        fix[data["keys"].index("export")] = False
        with self.assertRaisesRegex(ValueError, "partial export"):
            audit.loss(data, data["case"])

    def test_auto_stop_requires_clean_shutdown(self):
        for closed, code in ((14, 0), (None, 0), (14, 1)):
            data = self.partial(state="completed", closed=closed)
            data["diagnostics"] = {"1": ["unknown"]}
            data["audit"]["daemon_exit"] = code
            record = audit.loss(data, data["case"])
            if closed and code == 0:
                audit.check_auto_stop(data, record)
            else:
                with self.assertRaisesRegex(ValueError, "unsafe auto stop"):
                    audit.check_auto_stop(data, record)

    def test_partial_success_needs_receipt_permit_observer_and_replay(self):
        for field, value in (("submit", None), ("due", 3000000), ("permit", None),
                             ("events", None), ("notice_us", None), ("delay_ms", None)):
            data = copy.deepcopy(self.plain)
            data["rows"][0][data["keys"].index(field)] = value
            with self.subTest(field=field), self.assertRaises(ValueError):
                audit.loss(data, data["case"], self.history)

    def test_exported_json_counts_are_integers(self):
        with tempfile.TemporaryDirectory() as tmp:
            folder = Path(tmp)
            for f in self.folder.iterdir():
                if f.name.startswith(("0.", "1.")):
                    shutil.copyfile(f, folder/f.name)
            audit.exported(folder)
            for name, key, value in (("0.report", "failed", False), ("0.report", "passed", 3.0),
                                     ("1.request", "failure", [2000, False, 300])):
                path = folder/name
                original = path.read_bytes()
                path.write_text(json.dumps(dict(json.loads(original), **{key: value})))
                with self.subTest(key=key), self.assertRaisesRegex(ValueError, "noninteger"):
                    audit.exported(folder)
                path.write_bytes(original)

    def test_auto_rejection_then_second_stop(self):
        main = audit.ROOT/"docs/repair-client"
        with tempfile.TemporaryDirectory() as tmp:
            target = Path(tmp)
            for f in main.iterdir():
                if f.name.startswith(("0.", "1.", "cell-01.", "cell-02.", "cell-03.", "cell-04.")):
                    shutil.copyfile(f, target/f.name)
            meta = json.loads((main/"series.json").read_bytes())
            meta.update(state="host-stop", order=meta["order"][:4],
                        stop=dict(case=meta["order"][4]["case"], load=9, free=2**40))
            def write():
                (target/"series.json").write_text(json.dumps(meta))

            write()
            paused, _ = audit.verify(target)
            self.assertEqual(paused["losses"][1]["outcome"], "not-started")
            self.assertEqual(len(paused["losses"]), 19)
            fifth = json.loads((main/"series.json").read_bytes())["order"][4]
            meta["order"].append(dict(fifth, outcome="host-stop"))
            del meta["stop"]
            meta["state"] = "arm-stop"
            part = json.loads(gzip.decompress((main/"cell-05.json.gz").read_bytes()))
            part.update(outcome="host-stop", rows=[], samples=[], peak_live=0, audit={}, diagnostics={})
            (target/"cell-05.json.gz").write_bytes(gzip.compress(json.dumps(part).encode()))
            write()
            result, complete = audit.verify(target)
            self.assertEqual(len(complete), 3)
            first, second, *suffix = result["losses"]
            self.assertEqual((first["repairs"], first["outcome"]), (11, "ValueError"))
            self.assertEqual((second["first_missing"], second["outcome"]), (1024, "host-stop"))
            self.assertEqual(second["short"]["unsent"], 201)
            self.assertEqual(second["timed"], [math.inf]*160)
            self.assertEqual(len(suffix), 17)
            self.assertTrue(all(i["outcome"] == "not-started" for i in suffix))
            meta["auto_stop"] = "cell-03.json.gz"
            write()
            with self.assertRaises(ValueError):
                audit.verify(target)

    def test_historical_module_alias_only_applies_to_old_measurements(self):
        meta = json.loads((audit.ROOT/"docs/repair-client/series.json").read_bytes())
        self.assertIn("calls.py", meta["installed"]["files"])
        audit.inputs(meta)
        meta["protocol"] = audit.CURRENT
        with self.assertRaisesRegex(ValueError, "installed SDK hash mismatch"):
            audit.inputs(meta)

    def test_actual_interrupted_cli_requires_halt_cleanup_and_counters(self):
        path = audit.ROOT/"docs/repair-paired/cell-10.json.gz"
        original = json.loads(gzip.decompress(path.read_bytes()))
        self.assertEqual(audit.loss(original, original["case"], self.history)["repairs"], 179)
        for field in ("halt", "live_after_join", "git_add", "git_remove"):
            changed = copy.deepcopy(original)
            del changed["audit"][field]
            with self.subTest(field=field), self.assertRaises(ValueError):
                audit.loss(changed, changed["case"], self.history)

    def test_cli_journal_requires_one_complete_success_per_permit(self):
        folder = audit.ROOT/"docs/repair-diagnosis/exploration"
        data = json.loads(gzip.decompress((folder/"prefix-sample-1.json.gz").read_bytes()))
        audit.check_paired(data, data["case"], self.history, owners=True)
        for bad in (False, None, 1):
            d = copy.deepcopy(data)
            d["audit"]["operations"][0]["code"] = bad
            with self.assertRaises(ValueError):
                audit.check_paired(d, d["case"], self.history, owners=True)
        data["audit"]["operations"].pop()
        with self.assertRaises(ValueError):
            audit.check_paired(data, data["case"], self.history, owners=True)

    def test_unlocked_failure_and_cancelled_peer_keep_their_denominators(self):
        path = audit.ROOT/"docs/repair-diagnosis/exploration/prefix-sample-3.json.gz"
        data = json.loads(gzip.decompress(path.read_bytes()))
        rows = {i: dict(zip(data["keys"], r)) for i, r in enumerate(data["rows"])}
        loss = audit.loss(data, data["case"], self.history)
        counts = loss["stages"]
        self.assertEqual((counts["planned"], counts["sent"], counts["verified"]), (327, 291, 283))
        audit.operations(data, rows, guarded=False)
        with self.assertRaisesRegex(ValueError, "registry overlap"):
            audit.operations(data, rows)
        events = data["audit"]["operations"]
        failure, = [op for op in events if op["error"] == "ValueError"]
        peer, = failure["at_failure"]
        cancelled = events[peer-1]
        self.assertEqual((failure["op"], failure["code"], failure["git"]), ("add", 128, ["commondir"]))
        self.assertEqual((cancelled["error"], cancelled["code"]), ("CancelledError", None))
        cancelled["code"] = 0
        with self.assertRaises(ValueError):
            audit.operations(data, rows, guarded=False)
        cancelled["code"] = None
        failure["failed_us"] = data["audit"]["halt"]["us"]+1
        with self.assertRaisesRegex(ValueError, "late failure report"):
            audit.operations(data, rows, guarded=False)

    def test_registered_orders_are_balanced(self):
        order = audit.cases("full")
        self.assertEqual(len(order), 22)
        for i in (0, 6, 12):
            self.assertEqual(sorted(c[0] for c in order[i:i+6]), sorted("AaPpGg"))
        self.assertEqual([c[0] for c in order[-4:]], list("GAag"))


if __name__ == "__main__":
    unittest.main()
