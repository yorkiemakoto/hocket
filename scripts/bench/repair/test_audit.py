"""Offline corruption checks against a synthetic first round."""
import gzip
import json
import shutil
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

import audit
import protocol
import synthetic


class Verification(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.folder = synthetic.temporary(cls)
        synthetic.replay(cls.folder)
        cls.durations = audit.source()
        cls.launcher, _, cls.runs = audit.collect(cls.folder)

    def test_counts(self):
        for arm in audit.ARMS:
            pooled = self.runs[arm, "pool"]
            self.assertEqual(len(pooled["timed"]), 480)
            self.assertEqual(len(pooled["long"]), 3072)
            self.assertEqual(len(pooled["busy"]) + len(pooled["idle"]), 480)
            self.assertEqual(len(pooled["first"]), 3)

    def test_damage(self):
        for arm in audit.ARMS:
            launcher = "daemon" if arm == "hocket" else self.launcher
            raw = gzip.decompress((self.folder / f"1-{arm}-{launcher}.json.gz").read_bytes())
            for case in ("duplicate", "missing", "failure", "delay", "probe", "lease", "export"):
                with self.subTest(arm=arm, damage=case):
                    data = json.loads(raw)
                    rows = data["rows"]
                    if case == "duplicate":
                        rows[3] = rows[2]
                    elif case == "missing":
                        rows.pop()
                    elif case == "failure":
                        rows[0][-1] = False
                    elif case == "delay":
                        rows[27][audit.COLUMNS.index("delay_ms")] += 1
                    elif case == "probe":
                        rows[1024][audit.COLUMNS.index("due")] = 1
                    elif case == "lease":
                        data["leases_left"] = 1
                    elif case == "export":
                        next(r for r in rows if r[0] == "fix")[-2] = None
                    with self.assertRaises(ValueError):
                        audit.validate(data, 1, arm, launcher, 1024, self.durations)

    def test_rank_and_strict_boundary(self):
        self.assertEqual(audit.percentile(range(20, 0, -1), 95), 19)
        self.assertEqual(audit.percentile(range(21, 0, -1), 95), 20)
        from report import hit
        self.assertEqual(hit([dict(submit=0, done=t) for t in (999999, 1000000)]), "1/2")


class Payload(unittest.TestCase):
    def test_unrecognized_input_and_output(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            files = root / "artifacts"
            files.mkdir()
            (files / "0.request").write_text("{}")
            with self.assertRaises(ValueError):
                protocol.replay(files, 0, [protocol.artifacts(0)])
            self.assertFalse((files / "0.answer").exists())
            shutil.copytree(audit.HERE / "fixture", root / "fixture")
            tree = root / "work"
            tree.mkdir()
            for answer in (b'{"rule":"strict"}', b'{"rule":"inclusive","extra":1}',
                           b'{"rule":"inclusive"}' + b' ' * 128):
                (files / "0.answer").write_bytes(answer)
                child = subprocess.run([sys.executable, "-I", "-B", "-S",
                                        str(audit.HERE / "worker.py"), str(root), "fix", "0"],
                                       cwd=tree, env={"PATH": "/usr/bin:/bin"},
                                       stderr=subprocess.PIPE, timeout=10)
                self.assertNotEqual(child.returncode, 0)
                self.assertFalse((files / "0.patch").exists())
                self.assertFalse((files / "0.report").exists())
                self.assertEqual((tree / "shipping.py").read_bytes(),
                                 (root / "fixture/shipping.py").read_bytes())


if __name__ == "__main__":
    unittest.main()
