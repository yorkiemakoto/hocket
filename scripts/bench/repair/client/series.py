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
import pairing
import verify
from measure import ENV, EXAMPLES, ROOT, installed, require


def fingerprint():
    files = [HERE/f for f in ("PROTOCOL.md", "bench.sh", "measure.py", "series.py", "pairing.py", "PAIRED.md")]
    files += [EXAMPLES/"repair_executor.py"]
    files += [HERE.parent/f for f in ("protocol.py", "run.py", "fair/trial.py", "fair/payload.py",
                                     "fixture/regression.py", "fixture/shipping.py", "fixture/oversize.py")]
    return hashlib.sha256(b"".join(f.read_bytes() for f in files)).hexdigest()


def cases(mode):
    if mode in pairing.MODES:
        return pairing.schedule(mode)
    if mode == "pilot":
        return [[a, 128, 0, 4] for a in "APG"]
    if mode == "full":
        return [[a, 1024, s, 4] for s, order in enumerate(("APGgpa", "pgaAGP", "GaPpAg"), 1)
                for a in order]+[[a, 128, 0, 16] for a in "GAag"]
    return [["G", 8, 0, 4]]


def run_cell(cmd, case, paired, folder):
    """Never infer how far a child got from an absent or unreadable reply."""
    try:
        raw = subprocess.check_output(cmd, env=ENV)
    except (OSError, subprocess.CalledProcessError) as error:
        return dict(case=case, outcome="child-error", missing_report=type(error).__name__,
                    returncode=getattr(error, "returncode", None))
    try:
        data = json.loads(raw)
        require(data["case"] == case and isinstance(data["outcome"], str)
                and isinstance(data["rows"], list) and "removed" in data
                and "installed" in data and "keys" in data and "audit" in data, "invalid report")
    except (ValueError, KeyError, TypeError) as error:
        return dict(case=case, outcome="invalid-report", missing_report=type(error).__name__,
                    sha256=hashlib.sha256(raw).hexdigest())
    if paired and data["outcome"] == "complete":
        try:
            verify.check_paired(data, case, verify.source(), owners=True)
            verify.exported(folder)
        except (OSError, ValueError, KeyError, TypeError, IndexError) as error:
            # Keep the original evidence for inspection even if it fails verification.
            return dict(case=case, outcome="invalid-evidence", missing_report=type(error).__name__,
                        rejected_report=data)
    return data


def main():
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("output", type=Path)
    p.add_argument("--mode", default="example", choices=("example", "pilot", "full", *pairing.MODES))
    p.add_argument("--binary", type=Path)
    p.add_argument("--runtime-commit")
    p.add_argument("--runtime-sha256")
    p.add_argument("--dry-run", action="store_true")
    p.add_argument("--payload", default="/usr/bin/python3")
    p.add_argument("--continue-after-host-stop", action="store_true")
    args = p.parse_args()
    paired = args.mode in pairing.MODES
    if paired:
        require(args.binary and args.binary.is_absolute() and args.runtime_commit and
                args.runtime_sha256, "supply absolute --binary, --runtime-commit and --runtime-sha256")
    else:
        require(not (args.runtime_commit or args.runtime_sha256 or args.dry_run), "use --paired")
    folder = args.output.resolve()
    binary = (args.binary or ROOT/"target/release/hocketd").resolve()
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
    if paired:
        require(meta["daemon"] == args.runtime_sha256, "runtime SHA-256 mismatch")
        def output(*cmd):
            return subprocess.check_output(cmd, cwd=ROOT, env=ENV, text=True, timeout=10).strip()
        meta["combination"] = dict(
            driver_commit=output("/usr/bin/git", "rev-parse", "HEAD"),
            declared_runtime_commit=args.runtime_commit, expected_sha256=args.runtime_sha256,
            runtime_version=output(str(binary), "--version"),
            git_version=output("/usr/bin/git", "--version"))
        pairing.validate_build(meta, dry_run=args.dry_run)
        if args.dry_run:
            require(not args.continue_after_host_stop, "cannot resume a plan")
            folder.mkdir(parents=True)
            plan = cases(args.mode)
            (folder/"plan.json").write_text(json.dumps(dict(meta, plan=plan), indent=2)+"\n")
            print(f"Planned {len(plan)} cells, no arms started")
            return
        require(not output("/usr/bin/git", "status", "--porcelain", "--untracked-files=no"),
                "use a clean tracked driver checkout")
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
        staging = manifest.with_suffix(".tmp")
        staging.write_text(json.dumps(meta, indent=2)+"\n")
        staging.replace(manifest)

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
        if paired:
            require(hashlib.sha256(binary.read_bytes()).hexdigest() == args.runtime_sha256
                    and output("/usr/bin/git", "rev-parse", "HEAD") == meta["combination"]["driver_commit"]
                    and fingerprint() == meta["protocol"], "paired inputs changed during preflight")
        meta["active"] = info
        save("running")
        print("Starting", name, *case, flush=True)
        cmd = [sys.executable, "-I", "-B", str(HERE/"measure.py"),
               json.dumps(case), str(folder), str(binary), payload]
        data = run_cell(cmd, case, paired, folder)
        info["end"] = time.time_ns()
        raw = json.dumps(data, separators=(",", ":")).encode()
        (folder/name).write_bytes(gzip.compress(raw, mtime=0))
        del meta["active"]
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
