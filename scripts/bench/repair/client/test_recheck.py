"""Preflight-only binding, failure boundaries and sanitized offline traces."""
import copy
import gzip
import json
from pathlib import Path
import subprocess
import tempfile
import unittest
from unittest.mock import patch

import candidate as gates
import recheck as run
import recheck_checks as checks
import recheck_gate as gate
from test_candidate import CLI, KEY, MISS, WARN, event


class Recheck(unittest.TestCase):
    def test_trace_replay(self):
        result = {}
        checks.trace(MISS+WARN+CLI, {KEY: 1}, True, result)
        self.assertEqual(result["order"], [[1,"primary",False], [1,"create-warning",False],
                                           [1,"fallback",True]])
        self.assertNotIn(KEY.decode(), json.dumps(result))
        for raw in (MISS+CLI+WARN, MISS+WARN, MISS+WARN+CLI+CLI, MISS+WARN+event(b"fallback", b'"true"')):
            with self.assertRaises(ValueError):
                checks.trace(raw, {KEY: 1}, True, {})
        for i in range(6, len(checks.PROBES)):
            r = dict(checks.job("probe", i), sent=True, acknowledged=True, closed=True, clear=True,
                     read_back=True, cleanup=True, config_unchanged=True, entered=False, artifact=False,
                     terminal="failed", daemon_exit=0, cli_add=[128], other_git_errors=[],
                     failure="both-failed", installed=gates.inputs()[1],
                     initial_fixture=gates.prior.environment(False))
            warning = WARN if i != 6 else checks.events.HEAD+WARN
            checks.trace(MISS+warning+event(b"fallback",b"false"), {KEY: 1}, True, r)
            self.assertEqual(checks.functional(r, i), "failed")
            for k, v in (("cli_add",[None]), ("cli_add",[127]), ("cli_add",[True]), ("cli_add",[]),
                         ("order",r["order"][:-1]), ("order",r["order"][::-1]), ("failure",None),
                         ("order",[[True,"primary",False]]+r["order"][1:]), ("entered",True),
                         ("closed",False), ("cleanup",False), ("config_unchanged",False)):
                with self.subTest(i=i, k=k), self.assertRaises(ValueError):
                    checks.functional(dict(r, **{k: v}), i)

    def test_injected_stop(self):
        path = gates.ROOT/"docs/repair-candidate/fault/cell-01.json.gz"
        original = json.loads(gzip.decompress(path.read_bytes()))
        self.assertEqual(checks.fault(original)["sent"], 9)
        for k, v in (("commit", ""), ("fixture", {}), ("case", ["d", 9, 0, 4])):
            with self.assertRaises(ValueError):
                checks.fault(dict(original, **{k:v}))
        def change(d, n, **values):
            for key, value in values.items():
                d["rows"][n-1][d["keys"].index(key)] = value
        for us in (239869, 239870, 239874):
            d = copy.deepcopy(original)
            change(d, 10, permit=10, dispatch=us, send=us, ack=us, release=240342)
            d["audit"]["halt"].update(issued=10, sent=10)
            with self.assertRaises(ValueError):
                checks.fault(d)
        for n, t in ((9,239871), (8,239871), (1,239891)):
            d = copy.deepcopy(original)
            change(d, n, release=t)
            with self.assertRaises(ValueError):
                checks.fault(d)

    def test_wrong_revision_or_dependency(self):
        lock = gate.registration()
        def source(*cmd):
            rev = cmd[-1].split(":")[0]
            record = next(lock[k] for k in ("baseline", "retired", "candidate") if lock[k]["commit"] == rev)
            if cmd[-1].endswith(":Cargo.lock"):
                return b"locked"
            return (record["parent"]+" "+record["tree"]).encode()
        with patch.object(gates, "git", source):
            with self.assertRaises(ValueError):
                gate.chain(lock)  # synthetic Cargo.lock
            lock["cargo"] = gate.hashlib.sha256(b"locked").hexdigest()
            gate.chain(lock)
            for k, v in (("commit",gates.CANDIDATE), ("sha256",lock["retired"]["sha256"]),
                         ("parent",gates.prior.RUNTIME), ("parent",gates.CANDIDATE+" "+gates.prior.RUNTIME)):
                bad = copy.deepcopy(lock)
                bad["candidate"][k] = v
                with self.assertRaises(ValueError):
                    gate.chain(bad)
            with patch.object(gates, "git", return_value=b"wrong parent"):
                with self.assertRaises(ValueError):
                    gate.chain(lock)

    def test_swapped_missing_and_wrong_versions(self):
        lock = gate.registration()
        with tempfile.TemporaryDirectory() as name, patch.object(gates, "read_output") as execute:
            path = Path(name).resolve()
            for k in ("baseline", "candidate"):
                r = lock[k]
                binary, receipt = path/k, path/(k+".txt")
                binary.write_text(k)
                r["sha256"] = gates.digest_file(binary)
                receipt.write_text("\n".join((r["commit"], r["tree"], lock["cargo"]+"  Cargo.lock",
                                   "cargo build --release --frozen --offline -p hocketd -j 2",
                                   r["version"]+" SHA-256 "+r["sha256"])))
                r["build_sha256"] = gates.digest_file(receipt)
            base, new = path/"baseline", path/"candidate"
            for a, b in ((base,base), (new,base), (base,path/"absent")):
                with self.assertRaises(ValueError):
                    gate.releases(lock, path, a, b)
            execute.assert_not_called()
            execute.return_value = b"hocketd 0.0.1"
            with self.assertRaises(ValueError):
                gate.releases(lock, path, base, new)
            execute.return_value = b"hocketd 0.1.0"
            gate.releases(lock, path, base, new)
            receipt.write_text("wrong receipt")
            with self.assertRaises(ValueError):
                gate.releases(lock, path, base, new)

    def test_refusal_before_worker(self):
        with tempfile.TemporaryDirectory() as name, patch.object(run, "dispatch") as dispatch, \
                patch.object(run.legacy, "install") as install:
            path = Path(name)
            args = ["--pair",name,"--wheels",name,"--candidate",name,"--baseline",name]
            (path/"manifest.json").write_text('{"scope":"preflight-only"}')
            for i, checkout in enumerate((gates.CANDIDATE, "0"*40)):
                output = path/str(i)
                with patch.object(gates, "git", side_effect=[b"0"*40, b""]), self.assertRaises(SystemExit):
                    run.main(["probe",str(output),"--checkout",checkout]+args)
                report = json.loads((output/"series.json").read_text())
                self.assertEqual(report["state"], "stopped")
                self.assertEqual(report["records"], run.plan("probe"))
            dispatch.assert_not_called()
            install.assert_not_called()

    def test_no_followup_on_lost_reply(self):
        with tempfile.TemporaryDirectory() as name, patch.object(gate, "admit", return_value={}), \
                patch.object(run.legacy, "install"), patch.object(run.legacy, "settle"), \
                patch.object(run.session_guard, "bounded", side_effect=subprocess.TimeoutExpired("worker", 90)) as stop:
            output = Path(name)/"stop"
            root = Path(name)/"own"
            root.mkdir()
            args = ["--pair",name,"--wheels",name,"--candidate",name,"--baseline",name]
            work = tempfile.TemporaryDirectory(dir=name)
            with patch.object(run.tempfile, "TemporaryDirectory", return_value=work), \
                    patch.object(run.tempfile, "mkdtemp", return_value=str(root)), self.assertRaises(SystemExit):
                run.main(["smoke",str(output),"--checkout","0"*40]+args)
            stop.assert_called_once()
            report = json.loads((output/"series.json").read_text())
            self.assertEqual(report["planned"], 128)
            self.assertEqual([r["state"] for r in report["records"]], ["unknown"]+["unrun"]*3)
