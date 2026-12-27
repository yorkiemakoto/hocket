"""Offline controls. No measured tasks are started by these tests."""
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
from types import SimpleNamespace
import unittest
from unittest.mock import patch

import candidate as gates
import recheck_checks
import series_gate as gate
import series_run as run
from test_candidate import KEY, MISS, WARN, CLI, event


def inventory(output, checkout, persistent):
    """Exercise actual private cleanup with a synthetic worker and injected ps errors."""
    bounded, read = run.session_guard.bounded, subprocess.check_output
    calls, roots = [], []

    def launch(argv, root, report, timeout):
        roots.append(root)
        return bounded([sys.executable, "-IB", "-c", "import time; time.sleep(3)"], root, report, .45)

    def scan(cmd, *args, **opts):
        if cmd == ["/bin/ps", "-A", "-o", "pid="]:
            calls.append(True)
            if persistent or len(calls) == 1:
                raise subprocess.TimeoutExpired("injected enumeration", 2)
        return read(cmd, *args, **opts)

    def synthetic(args, manifest, save, argv):
        for i, record in enumerate(manifest["records"]):
            run.dispatch(sys.executable, args, argv, i, record, save)

    try:
        with patch.object(run, "run", synthetic), patch.object(run.session_guard, "bounded", launch), \
             patch.object(subprocess, "check_output", scan):
            try:
                run.main(["smoke", str(output), "--checkout", checkout, "--pair", "unused",
                          "--baseline", "unused", "--candidate", "unused", "--wheels", "unused"])
            except SystemExit:
                pass
            else:
                raise AssertionError("inventory fault ignored")
        gates.check(len(roots) == 1 and roots[0].exists() == persistent, "unexpected dispatch or removal")
        return gate.read(output/"series.json")
    finally:
        for path in roots:
            if path.exists():
                shutil.rmtree(path)


class SeriesTests(unittest.TestCase):
    def test_unchanged_windows_and_no_approval(self):
        plan = run.initial("full", "")
        self.assertEqual((plan["planned"], plan["repairs"], plan["timed_git"]), (35984, 16384, 2560))
        self.assertEqual("".join(r["arm"] for r in plan["records"]), "ABDCCDBABCADDACB")
        with patch.object(gate, "driver_gate") as driver, self.assertRaises(ValueError):
            gate.admit(SimpleNamespace(mode="full", approval=None))
        driver.assert_not_called()

    def test_single_use_reservation(self):
        approval, evidence, binding = ("1"*40, "2"*40, "3"*40)
        import json
        import hashlib
        with tempfile.TemporaryDirectory() as name:
            root = Path(name)
            args = SimpleNamespace(approval=approval, pair=root, evidence=root, checkout=binding,
                                   output=root/"out")
            for file in ("runtime-review.md", "driver-review.md", "SHA256SUMS"):
                (root/file).write_text(file)
            sha = lambda x: hashlib.sha256(x.encode()).hexdigest()
            receipt = dict(scope="one-w4-series", checkout=binding, candidate=gate.CANDIDATE,
                           evidence=sha("SHA256SUMS"), runtime_review=sha("runtime-review.md"),
                           driver_review=sha("driver-review.md"))
            with patch.object(gate, "parent", side_effect={approval:evidence, evidence:binding}.get), \
                 patch.object(gate, "changes", side_effect=lambda a, b: [gate.APPROVAL] if b == approval
                              else ["docs/repair-series/SHA256SUMS"]), \
                 patch.object(gates, "git", side_effect=lambda cmd, ref: b"SHA256SUMS" if ref.startswith(
                     evidence) else json.dumps(receipt).encode()), patch("series_audit.audit") as audit:
                with self.assertRaises(ValueError):
                    gate.approval(args, reserve=True)
                audit.assert_not_called()
                with patch.object(gate, "RUNTIME_REVIEW", receipt["runtime_review"]), \
                     patch.object(gate, "SUPERVISOR_REVIEW", receipt["driver_review"]):
                    gate.approval(args, reserve=True)
                    gate.approval(args, reserve=False)
                    with self.assertRaises(FileExistsError):
                        gate.approval(args, reserve=True)
                    args.output = root/"other"
                    with self.assertRaises(ValueError):
                        gate.approval(args, reserve=False)

    def test_chain(self):
        for i in range(3):
            lock = gate.registration()
            lock["candidate"] = lock["ancestors"][i]
            with self.assertRaises(ValueError):
                gate.chain(lock)
        lock = gate.registration()
        lock["ancestors"][2]["parent"] = lock["baseline"]["commit"]
        with self.assertRaises(ValueError):
            gate.chain(lock)

    def test_all_cleanup_fields(self):
        clean = dict(left_at_exit=0, empty_before=True, empty_after=True, removed=True,
                     listener_before=True, listener_after=True, delivery="reported",
                     returncode=0, cleanup_confirmed=True)
        run.session(clean, "candidate")
        for field in clean:
            broken = clean.copy()
            del broken[field]
            with self.subTest(field=field), self.assertRaises(ValueError):
                run.session(broken, "candidate")
        for k, v in (("left_at_exit", False), ("delivery", "unknown"), ("cleanup_confirmed", 1),
                     ("anchor_timeout", True), ("enumeration_errors", ["TimeoutExpired"]),
                     ("removed", False), ("listener_after", None), ("cleanup_error", "ValueError")):
            with self.assertRaises(ValueError):
                run.session(dict(clean, **{k:v}), "candidate")

    def test_inventory_stops(self):
        with tempfile.TemporaryDirectory() as name:
            for persistent in (False, True):
                meta = inventory(Path(name)/str(persistent), "0"*40, persistent)
                self.assertEqual((meta["error"], meta["planned"]), ("TimeoutExpired", 128))
                self.assertEqual(meta["records"][1:], run.plan("smoke")[1:])
                session = meta["records"][0]["session"]
                self.assertEqual(session["delivery"], "unknown")
                self.assertIs(session["cleanup_confirmed"], not persistent)
                self.assertIs(session["empty_after"], None if persistent else True)

    def test_probe_integrity(self):
        for i in range(len(recheck_checks.PROBES), len(run.probes.PROBES)):
            spec = run.probes.job(i)
            expected = run.probes.EXTRA[spec["variant"]][2]
            good = expected != "failed"
            r = dict(spec, sent=True, acknowledged=True, closed=True, clear=True, read_back=True,
                     cleanup=True, config_unchanged=True, source_log_unchanged=True, sidecars_unchanged=True,
                     entered=good, artifact=good, terminal="completed" if good else "failed", daemon_exit=0,
                     cli_add=[0] if expected == "cli" else [], other_git_errors=[] if good else [128],
                     failure=None if good else "both-failed", installed=gates.inputs()[1],
                     initial_fixture=gates.prior.environment(False), disabled_checked=True if good else None)
            trace = event() if expected == "gix" else MISS+WARN+(CLI if good else event(b"fallback", b"false"))
            recheck_checks.trace(trace, {KEY:1}, True, r)
            self.assertEqual(run.probes.functional(r, i), expected)
            for k, v in (("entered", not good), ("order", r["order"][:-1]), ("source_log_unchanged", False),
                         ("sidecars_unchanged", False), ("cleanup", False), ("cli_add", [False])):
                with self.subTest(field=k, i=i), self.assertRaises(ValueError):
                    run.probes.functional(dict(r, **{k:v}), i)

    def test_read_only_legacy_cell(self):
        root = gates.ROOT/"docs/repair-identity"
        data = gates.identity_report.unpack(root/"cell-01.json.gz")
        job = run.plan("full")[0]
        self.assertEqual(run.validate(data, job, root), 2249)
        with self.assertRaises(ValueError):
            run.validate(data, dict(job, arm="C"), root)
