"""Cross-check final files from a retained run against the patch-based replay."""

import json
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile


def recheck(root):
    if not __debug__ or sys.platform != "darwin":
        raise SystemExit("Use the macOS test host with assertions enabled")
    counts = {a: [] for a in "NPA"}
    for case in json.loads((root / "plan.json").read_text()):
        n = case["pr"]
        for arm in case["order"]:
            key = f"{n}-{arm}"
            data = json.loads((root / "results" / (key + ".result.json")).read_text())
            winner = data["winner"]
            if not winner:
                continue
            with tempfile.TemporaryDirectory(dir=root / "tmp") as tmp:
                copy = shutil.copytree(root / "src" / n, Path(tmp) / "check")
                for name in case["targets"]:
                    shutil.copyfile(root / "run" / n / arm / name, copy / name)
                if n == "3677":
                    shutil.copyfile(root / "mapping.py", copy / "test_mapping.py")
                command = [
                    root.parent / "checks/bin/python",
                    "-IB",
                    Path(__file__).resolve().with_name("gate.py"),
                    n,
                    "junit",
                    root,
                ]
                actual = json.loads(
                    subprocess.check_output(command, cwd=copy, timeout=50)
                )
                expected = data["checks"][winner]
                assert actual["passed"] == expected["ok"], key
                assert actual["count"] == len(expected["outcomes"]), key
                counts[arm].append(actual["count"])
    for arm, cases in counts.items():
        print(arm, len(cases), "deliveries,", sum(cases), "checks")


if __name__ == "__main__":
    recheck(Path(sys.argv[1]).resolve())
