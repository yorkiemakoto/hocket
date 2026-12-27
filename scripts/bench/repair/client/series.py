"""Serial, resumable only before an unstarted cell."""
import argparse
import gzip
import hashlib
import json
import os
import platform
import resource
import shutil
import subprocess
import sys
import tempfile
import time
from pathlib import Path

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))
from measure import ENV, EXAMPLES, ROOT, installed, require


def fingerprint():
    files = [HERE/f for f in ("PROTOCOL.md", "bench.sh", "measure.py", "series.py")]
    files += [EXAMPLES/"repair_executor.py"]
    files += [HERE.parent/f for f in ("protocol.py", "run.py", "fair/trial.py", "fair/payload.py",
                                     "fixture/regression.py", "fixture/shipping.py", "fixture/oversize.py")]
    return hashlib.sha256(b"".join(f.read_bytes() for f in files)).hexdigest()


def cases(mode):
    if mode == "pilot":
        return [[a, 128, 0, 4] for a in "APG"]
    if mode == "full":
        return [[a, 1024, s, 4] for s, order in enumerate(("APGgpa", "pgaAGP", "GaPpAg"), 1)
                for a in order]+[[a, 128, 0, 16] for a in "GAag"]
    return [["G", 8, 0, 4]]


def main():
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("output", type=Path)
    p.add_argument("--mode", default="example", choices=("example", "pilot", "full"))
    p.add_argument("--binary", type=Path, default=ROOT/"target/release/hocketd")
    p.add_argument("--payload", default="/usr/bin/python3")
    p.add_argument("--continue-after-host-stop", action="store_true")
    args = p.parse_args()
    folder, binary = args.output.resolve(), args.binary.resolve()
    require(resource.getrlimit(resource.RLIMIT_NOFILE)[0] >= 1200, "need 1200 open files")
    payload, version = subprocess.check_output([args.payload, "-I", "-B", "-c",
        "import platform,sys;print(sys.executable);print(platform.python_version())"],
        env=ENV, text=True).splitlines()
    meta = dict(mode=args.mode, protocol=fingerprint(), installed=installed(),
                daemon=hashlib.sha256(binary.read_bytes()).hexdigest(), payload=version,
                driver=platform.python_version(), cpu=os.cpu_count(), kernel=platform.release(),
                machine=platform.machine(), system=platform.system())
    if args.mode == "full":
        meta["decision"] = hashlib.sha256((HERE/"DECISION.md").read_bytes()).hexdigest()
    folder.mkdir(parents=True, exist_ok=args.continue_after_host_stop)
    manifest = folder/"series.json"
    if args.continue_after_host_stop:
        old = json.loads(manifest.read_bytes())
        require(old["state"] == "host-stop" and all(old[k] == v for k, v in meta.items()),
                "only an unchanged pre-start pause can resume")
        meta = old
        meta.setdefault("pauses", []).append(meta.pop("stop"))
    else:
        meta.update(order=[], state="running")

    def save(state):
        meta["state"] = state
        manifest.write_text(json.dumps(meta, indent=2)+"\n")

    for j, case in enumerate(cases(args.mode)):
        name = f"cell-{j+1:02}.json.gz"
        if j < len(meta["order"]):
            prior = meta["order"][j]
            require(prior["case"] == case and (folder/name).is_file() ==
                    (prior["outcome"] != "not-started"), "invalid prefix")
            continue
        if case[0].upper() == "G" and "auto_stop" in meta:
            meta["order"].append(dict(case=case, outcome="not-started"))
            save("running")
            continue
        require(not (folder/name).exists() and installed() == meta["installed"] and
                fingerprint() == meta["protocol"] and
                hashlib.sha256(binary.read_bytes()).hexdigest() == meta["daemon"], "inputs changed")
        start = time.monotonic()
        while os.getloadavg()[0] > 8 and time.monotonic()-start < 300:
            time.sleep(10)
        info = dict(case=case, free=shutil.disk_usage(tempfile.gettempdir()).free,
                    load=os.getloadavg()[0], start=time.time_ns())
        if info["load"] > 8 or info["free"] < 10*1024**3:
            meta["stop"] = info
            save("host-stop")
            raise SystemExit("Host too busy or less than 10 GiB free")
        save("running")
        print("Starting", name, *case, flush=True)
        raw = subprocess.check_output([sys.executable, "-I", "-B", str(HERE/"measure.py"),
            json.dumps(case), str(folder), str(binary), payload], env=ENV)
        info["end"] = time.time_ns()
        (folder/name).write_bytes(gzip.compress(raw, mtime=0))
        data = json.loads(raw)
        info["outcome"] = data["outcome"]
        meta["order"].append(info)
        # A failed real Git task disqualifies auto. Leave the independently
        # isolated A/P comparison running in its original order.
        if (args.mode == "full" and case[0].upper() == "G" and data["outcome"] == "ValueError"
                and data["removed"] and data["installed"] == meta["installed"]
                and data.get("diagnostics") and data["audit"].get("daemon_exit") == 0
                and data["audit"].get("unconfirmed_closes") == 0):
            meta["auto_stop"] = name
            save("running")
            print("Auto backend rejected", name, data["diagnostics"], flush=True)
            continue
        if data["outcome"] != "complete" or not data["removed"] or data["installed"] != meta["installed"]:
            save("arm-stop")
            raise SystemExit(f"Stopped {name}: {data['outcome']}")
        rows = [dict(zip(data["keys"], r)) for r in data["rows"]]
        elapsed = max(r["done"] for r in rows)
        print(f"{case[1]} repairs validated in {elapsed/1e6:.3f}s, task directories and root removed",
              flush=True)
        save("running")
    save("auto-rejected" if "auto_stop" in meta else "finished")
    if "auto_stop" in meta:
        raise SystemExit("Auto backend stopped. Remaining A/P runs recorded.")
    if args.mode == "example":
        print("Read and fix verified. See 0.request, 0.answer, 0.patch, 0.report and case 1.")


if __name__ == "__main__":
    main()
