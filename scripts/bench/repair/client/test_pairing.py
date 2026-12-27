"""No SDK, Git or daemon processes. Exercise paired scheduling and failure evidence."""
import contextlib
import gzip
import io
import json
import math
import shutil
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path
from types import SimpleNamespace
from unittest.mock import patch

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))
import pairing
import verify
from readout import combine, table

# Exercise the serial launcher without importing its installed-SDK worker.
stub = SimpleNamespace(ENV={}, EXAMPLES=verify.ROOT/"sdk/python/examples",
                       ROOT=verify.ROOT, require=verify.check, installed=None)
with patch.dict(sys.modules, measure=stub):
    import series


class Pairing(unittest.TestCase):
    def test_balanced_positions_and_source_pairs(self):
        cells = series.cases("pair-full")
        self.assertEqual(len(cells), 36)
        self.assertEqual(["".join(r[0] for r in cells[i:i+6]) for i in range(0, 36, 6)],
                         ["AGDagd", "dgaDGA", "GaAdDg", "gDdAaG", "DdgGAa", "aAGgdD"])
        for i in range(6):
            self.assertCountEqual([r[0] for r in cells[i::6]], "AGDagd")
        for arm in "AGDagd":
            self.assertCountEqual([row[1:] for row in cells if row[0] == arm],
                                  [[1024, s, w] for s in (1, 2, 3) for w in (1, 4)])
        self.assertEqual(series.fingerprint(), verify.CURRENT)

    def test_build_identity_and_smoke_exception(self):
        build = dict(driver_commit="1"*40, declared_runtime_commit="unverified",
                     expected_sha256="a"*64, runtime_version="hocketd 0.1", git_version="git version 2")
        meta = dict(mode="pair-full", combination=build, daemon="a"*64, driver="3.12.16",
                    cpu=12, system="Darwin")
        pairing.validate_build(meta, dry_run=True)
        pairing.validate_build(dict(meta, mode="pair-smoke"))
        with self.assertRaises(ValueError):
            pairing.validate_build(meta)
        build["declared_runtime_commit"] = "b"*40
        pairing.validate_build(meta)
        with self.assertRaises(ValueError):
            pairing.validate_build(dict(meta, daemon="c"*64))

    def test_pools_never_mix_widths(self):
        runs = [dict(n=1024, path="g", width=w, v={"busy": [w]*100}, ok=True, elapsed=1,
                     missing=0, late=0, missed=0) for w in (4, 1) for _ in range(3)]
        pools = list(combine(runs, paired=True))
        self.assertEqual(len(pools), 2)
        for w, pool in zip((1, 4), pools):
            self.assertEqual(pool["v"]["busy"], [w]*300)
            self.assertIn(f"W{w}", pool["label"])

    def test_missing_child_reply_preserves_unknowns_and_suffix(self):
        for failure in (OSError(), subprocess.CalledProcessError(1, []), b"not json", b"{}"):
            with self.subTest(failure=failure):
                self.exercise_stop(failure)

    def test_paired_auto_error_aborts_every_backend(self):
        self.exercise_stop()

    def exercise_stop(self, failure=None):
        # Adapt one archived control in memory to supply a complete prefix.
        # The next cell is synthetic, with one ACK and an invalid completion.
        archive = verify.ROOT/"docs/repair-client"
        installed = json.loads((verify.ROOT/"docs/repair-client-example/series.json").read_bytes())["installed"]
        observed = []

        def process(cmd, **kwargs):
            if "-c" in cmd:
                return "/usr/bin/python3\n3.9.6\n"
            if "--version" in cmd:
                return "git version 2" if cmd[0] == "/usr/bin/git" else "hocketd 0.1"
            if "rev-parse" in cmd:
                return "b"*40
            if "status" in cmd:
                return ""
            case = json.loads(cmd[4])
            observed.append(case)
            active = json.loads((Path(cmd[5])/"series.json").read_bytes())["active"]
            self.assertEqual(active["case"], case)
            if isinstance(failure, Exception):
                raise failure
            if failure is not None:
                return failure
            if case[0] == "A":
                with gzip.open(archive/"cell-01.json.gz") as f:
                    data = json.load(f)
                data["installed"] = installed
                data["keys"] = verify.CURRENT_FIELDS
                for r in data["rows"]:
                    r.append(None)
                data["audit"].update(live_after_join=0, registrations_clear=True, owners_clear=True)
                for f in archive.iterdir():
                    if f.name.startswith(("0.", "1.")):
                        shutil.copyfile(f, Path(cmd[5])/f.name)
            else:
                self.assertEqual(case, ["G", 1024, 1, 4])
                row = dict(kind="read", id=0, source=1, due=0, receipt=1, submit=1, permit=1,
                           dispatch=2, send=3, ack=4, watch=5, headers=6, first=7, terminal=7,
                           state="completed", clear=False, close_attempt=8, closed=9, release=10)
                data = dict(installed=installed, case=case, outcome="ValueError", removed=True,
                            keys=verify.CURRENT_FIELDS, commit=verify.FIXTURE,
                            rows=[[row.get(k) for k in verify.CURRENT_FIELDS]],
                            diagnostics={"1": ["unknown"]},
                            audit=dict(live_after_join=0, daemon_exit=0, unconfirmed_closes=0,
                                       halt=dict(us=7, issued=1, sent=1)))
            return json.dumps(data).encode()

        with tempfile.TemporaryDirectory() as tmp, contextlib.ExitStack() as stack:
            target = Path(tmp)/"output"
            binary = Path(tmp)/"binary"
            binary.write_bytes(b"synthetic")
            args = ["series.py", str(target), "--mode", "pair-full", "--binary", str(binary),
                    "--runtime-commit", "c"*40, "--runtime-sha256", verify.digest(binary.read_bytes())]
            stack.enter_context(patch.dict(sys.modules, series=series))
            stack.enter_context(patch.object(sys, "argv", args))
            for name, result in (("installed", installed), ("resource.getrlimit", (2048, 2048)),
                                 ("os.getloadavg", (0, 0, 0)), ("os.cpu_count", 12),
                                 ("platform.system", "Darwin"), ("platform.python_version", "3.12.16"),
                                 ("shutil.disk_usage", SimpleNamespace(free=20*1024**3))):
                stack.enter_context(patch("series."+name, return_value=result))
            stack.enter_context(patch("series.subprocess.check_output", side_effect=process))
            name = "cell-02" if failure is None else "cell-01"
            with self.assertRaisesRegex(SystemExit, name), contextlib.redirect_stdout(io.StringIO()):
                series.main()
            meta, complete = verify.verify(target)
            self.assertEqual(meta["state"], "arm-stop")
            if failure is not None:
                self.assertEqual(len(observed), 1)
                self.assertFalse(complete)
                unknown, *suffix = meta["losses"]
                self.assertEqual(unknown["stages"]["planned"], 2249)
                self.assertIsNone(unknown["stages"]["sent"])
                self.assertIsNone(unknown["stages"]["unsent"])
                self.assertIsNone(unknown["repairs"])
                self.assertEqual(unknown["busy"], [math.inf]*160)
                self.assertEqual(len(suffix), 35)
                self.assertTrue(all(d["stages"]["unsent"] == 2249 for d in suffix))
                self.assertIn("cleanup are unknown", table(meta, complete))
                return
            self.assertEqual(len(observed), 2)
            self.assertEqual(len(complete), 1)
            failure, *suffix = meta["losses"]
            self.assertEqual(failure["invalid_completed"], 1)
            self.assertEqual(failure["busy"], [math.inf]*160)
            self.assertEqual(failure["entry"], [math.inf]*160)
            self.assertEqual(len(suffix), 34)
            self.assertTrue(all(d["outcome"] == "not-started" for d in suffix))
            summary = table(meta, complete)
            self.assertIn("Incomplete paired cells", summary)
            self.assertIn("No receipt / unfinished short", summary)
            self.assertIn("| 0 / 0 / 1 | 2248 / 0 | 0 / 0 |", summary)
            self.assertNotIn("None", summary)
            self.assertNotIn("| pass |", summary)


if __name__ == "__main__":
    unittest.main()
