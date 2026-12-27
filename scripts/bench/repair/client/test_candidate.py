"""Offline tests. No daemon, credentials, load cells or SDK installation."""
import copy
import json
from pathlib import Path
import tempfile
import unittest
import samples
from unittest.mock import patch

import candidate as gates
from candidate_events import reconcile
import candidate_probe as probe

KEY = b"18d173c1-6fc2-4852-a8e1-2f4eb5546446"
OTHER = KEY.replace(b"18d1", b"20d1")
MARKER = b' primary worktree backend failed, using fallback '
WARN = MARKER + b'task="' + KEY + b'"\n'


def event(role=b"primary", success=b"true", key=KEY):
    return (b'2026-12-27T00:00:00Z DEBUG hocket_core::worktree: worktree create task="' + key
            + b'" backend="' + role + b'" success=' + success + b'\n')


MISS = event(success=b"false")
CLI = event(b"fallback")


class BackendEvents(unittest.TestCase):
    def test_reconcile_after_ack_and_interleaving(self):
        raw = MISS + event(key=OTHER) + WARN + CLI + MARKER + b'path="/private/' + KEY + b'"\n'
        # The daemon can finish a call before the client's HTTP reply.
        result = reconcile(raw, {OTHER: 2, KEY: 1}, debug=True)
        self.assertEqual(result["created"], dict(gix=1, cli=1, failed=0, unknown=0))
        self.assertEqual(result["create_events"], dict(gix=[2], cli=[1], failed=[], unknown=[]))
        self.assertEqual(result["fallback_permits"], dict(create=[1], remove=[1]))
        self.assertNotIn(KEY.decode(), json.dumps(result))
        self.assertNotIn("private", json.dumps(result))

    def test_failure_is_never_a_second_create_or_task_success(self):
        raw = MISS + WARN + event(b"fallback", b"false")
        result = reconcile(raw, {KEY: 1}, debug=True)
        self.assertEqual(result["created"], dict(gix=0, cli=0, failed=1, unknown=0))
        result.update(debug=True, variant="invalid-date", terminal="failed", closed=True,
                      sent=True, acknowledged=True, read_back=True, artifact=False, cleanup=True,
                      daemon_exit=0, cli_add=[128])
        self.assertEqual(probe.assess(result), "both-failed")
        for change in (dict(variant="absent"), dict(artifact=True), dict(terminal="completed"),
                       dict(cleanup=False), dict(closed=False), dict(cli_add=[0])):
            with self.assertRaises(ValueError):
                probe.assess(dict(result, **change))

    def test_info_without_positive_evidence_stays_unknown(self):
        for raw in (b"", WARN):
            self.assertEqual(reconcile(raw, {KEY: 1})["created"],
                             dict(gix=0, cli=0, failed=0, unknown=1))
        with self.assertRaises(ValueError):
            reconcile(event(), {KEY: 1})

    def test_missing_duplicate_disordered_malformed_or_contradictory(self):
        for raw in (b"", CLI, MISS, MISS+WARN, MISS+CLI, MISS+WARN+CLI+CLI, CLI+WARN+MISS,
                    event()+WARN, WARN+MISS+CLI, event()+CLI, event()+event(),
                    event()+event(key=OTHER), MISS+WARN+WARN+CLI, event(b"other"),
                    event(success=b'"true"'), event().replace(b'"primary"', b'primary'),
                    event().replace(b'"', b'')):
            with self.subTest(raw=raw), self.assertRaises(ValueError):
                reconcile(raw, {KEY: 1}, debug=True)
        for mapping in ({KEY: True}, {KEY: 1, OTHER: 1}, {KEY: 2}, {KEY: 1, OTHER: 2}):
            with self.assertRaises(ValueError):
                reconcile(event(), mapping, debug=True)
        for path in (b'"/private/'+KEY, b'/private/'+KEY+b'"', b'""/private/'+KEY+b'""'):
            with self.assertRaises(ValueError):
                reconcile(MARKER+b"path="+path, {KEY: 1})


class Reference(unittest.TestCase):
    def test_pinned_inputs_and_missing_or_changed_reference(self):
        with tempfile.TemporaryDirectory() as name:
            root = Path(name)
            ref = root/"docs/repair-identity/series.json"
            ref.parent.mkdir(parents=True)
            build = root/"build.txt"
            build.write_bytes(b"fixture")
            lock = json.loads((gates.HERE/"candidate.lock.json").read_bytes())
            lock["baseline"]["build_sha256"] = gates.digest_file(build)
            sdk = samples.installed()
            with patch.object(gates, "ROOT", root), patch.object(gates, "BUILD", build), \
                    patch.object(gates.prior, "inputs", return_value={"test": "input"}):
                with self.assertRaisesRegex(ValueError, "pinned export"):
                    gates.reference(lock)
                ref.write_text(json.dumps(dict(inputs={"test": "input"}, installed=sdk)))
                lock["reference_sha256"] = gates.digest_file(ref)
                self.assertEqual(gates.reference(lock), sdk)
                build.write_bytes(b"other")
                with self.assertRaisesRegex(ValueError, "shared inputs changed"):
                    gates.reference(lock)
                ref.write_text("{}")
                with self.assertRaisesRegex(ValueError, "reference changed"):
                    gates.reference(lock)


class LockedInputs(samples.FixtureInputs, unittest.TestCase):
    def test_windows_and_arm_bindings(self):
        p = gates.plan()
        self.assertEqual(p["launched"], 0)
        self.assertFalse(p["formal_enabled"])
        self.assertEqual([w["order"] for w in p["windows"]], ["ABDC", "CDBA", "BCAD", "DACB"])
        self.assertEqual([w["seed"] for w in p["windows"]], [1, 2, 3, 41004])
        self.assertEqual(len(p["plan"]), 16)
        history = list(range(3072))
        ids = [set(gates.verify.delays(history, 1024, s)) for s in [1, 2, 3, 41004]]
        self.assertEqual([len(v & ids[-1]) for v in ids[:3]], [350, 357, 317])
        for s in p["plan"]:
            self.assertEqual(s["identity"], s["arm"] == "D")
            self.assertEqual(s["runtime"], dict(A="baseline", B=None, C="candidate", D="candidate")[s["arm"]])
            self.assertEqual(s["case"][1::2], [1024, 4])
        for mode in ("smoke", "fault"):
            self.assertFalse(any(probe.workload(mode, i)["debug"] for i in range(4)))

    def test_substitutions_refused_before_execution(self):
        with tempfile.TemporaryDirectory() as name, patch.object(gates, "read_output") as command:
            folder = Path(name)
            with self.assertRaises(ValueError):
                gates.declared_pair(folder)
            (folder/"manifest.json").write_text("{}")
            with self.assertRaises(ValueError):
                gates.declared_pair(folder)
            with self.assertRaises(ValueError):
                gates.binary(folder/"manifest.json", gates.inputs()[0]["baseline"])
            with self.assertRaises(ValueError):
                gates.check_wheels(folder, {})
            command.assert_not_called()

    def test_consistent_but_wrong_versions(self):
        lock, installed = gates.inputs()
        versions = dict(lock["versions"], pip=lock["pip"])
        gates.check_install(installed, versions.items())
        with self.assertRaises(ValueError):
            gates.check_install(installed, dict(versions, pip="0").items())
        bad = copy.deepcopy(installed)
        bad["versions"]["httpx"] = versions["httpx"] = "0.0.0-audit"
        with self.assertRaises(ValueError):
            gates.check_install(bad, versions.items())

    def test_candidate_smoke_can_reduce_fallback_without_weakening_baseline(self):
        folder = self.folder
        data = samples.cell(["g", 8, 0, 4], "A")
        self.assertEqual(gates.validate_smoke(data, "A", folder), 32)
        # Synthetic schema tests only. Never write out a relabeled archive.
        data["fallback_permits"]["create"] = []
        data["audit"]["fallbacks"].update(create=0, head_reflog=0)
        with self.assertRaises(ValueError):
            gates.validate_smoke(data, "A", folder)
        data["arm"] = "C"
        self.assertEqual(gates.validate_smoke(data, "C", folder), 32)
        for permits in ([True], [1, 1], [33], []):
            data["fallback_permits"]["create"] = permits
            data["audit"]["fallbacks"]["create"] = max(1, len(permits))
            with self.assertRaises(ValueError):
                gates.validate_smoke(data, "C", folder)
        data["fallback_permits"]["create"] = [1]
        self.assertEqual(gates.validate_smoke(data, "C", folder), 32)
        data["audit"]["owners_clear"] = False
        with self.assertRaises(ValueError):
            gates.validate_smoke(data, "C", folder)

    def test_release_probe_evidence_cannot_replace_workflow_checks(self):
        import candidate_audit as audit
        records = samples.qualification(self.folder, audit, probe)
        candidate = records[3]
        _, installed = gates.inputs()
        self.assertEqual(candidate["confirmed"], "gix")
        for change in (dict(artifact=False), dict(cleanup=False), dict(terminal="failed"),
                       dict(read_back=False), dict(cli_add=[0]), dict(create_events=None)):
            with self.assertRaises(ValueError):
                audit.functional(dict(candidate, **change), probe.workload("probe", 3), installed)

    def test_no_full_entry_even_with_local_releases(self):
        with patch.object(gates.sys, "argv", ["candidate.py", "full"]), \
             patch.object(gates, "read_output") as command, self.assertRaises(SystemExit) as stop:
            gates.main()
        self.assertIn("No launch", str(stop.exception))
        command.assert_not_called()
