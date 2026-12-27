"""Run only the registered serial order and retain every terminal or stopped arm."""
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

from workload import HERE, fingerprint
from protocol import ROOT, rank, require
from run import ENV


def sequence(through):
    if through == 16:
        for policy in ("source", "direct", "batch"):
            for arm in ("async", "hocket", "fixed"):
                yield arm, 16, 0, policy, 4
        return
    for i, (policy, width) in enumerate([("source", 1), ("source", 4), ("direct", 4),
                                           ("batch", 1), ("batch", 4), ("batch", 16)]):
        arms = ["async", "hocket", "fixed"]
        j = i % 3
        for arm in arms[j:]+arms[:j]:
            yield arm, 128, 0, policy, width
    for policy, order in (("source", ["async", "hocket"]), ("batch", ["hocket", "async"])):
        for arm in order:
            yield arm, 2048, 1, policy, 1
    for n in (2048, 4096, 10000):
        if n > through:
            break
        order = ["async", "hocket"] if n != 4096 else ["hocket", "async"]
        for arm in order:
            yield arm, n, 1, "batch", 4
        yield "fixed", n, 1, "batch", 4
        for arm in reversed(order):
            yield arm, n, 2, "batch", 4


def gate(previous, n):
    # Conservative extrapolations only for deciding whether to start, never results.
    if n <= 2048:
        return True
    lower = {4096: 2048, 10000: 4096}[n]
    prior = [t for t in previous if t["case"][1] == lower and t["case"][0] != "fixed"
             and t["case"][4] == 4]
    return (len(prior) == 4 and all(t["outcome"] == "complete" and t["rate"] >= 14
            and t["rss_kib"]*n/lower < 450*1024 for t in prior))


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("output", type=Path)
    parser.add_argument("--through", choices=[16, 2048, 4096, 10000], type=int, default=16)
    parser.add_argument("--binary", type=Path, default=ROOT/"target/release/hocketd")
    parser.add_argument("--payload", default="/usr/bin/python3")
    parser.add_argument("--continue-after-host-stop", action="store_true")
    args = parser.parse_args()
    require(resource.getrlimit(resource.RLIMIT_NOFILE)[0] >= 1200, "raise file descriptor limit")
    binary = args.binary.resolve()
    folder = args.output.resolve()
    payload = subprocess.check_output([args.payload, "-I", "-B", "-c",
        "import sys,platform; print(sys.executable); print(platform.python_version())"],
        text=True, env=ENV).splitlines()
    folder.mkdir(parents=True, exist_ok=args.continue_after_host_stop)
    code = fingerprint()
    daemon = hashlib.sha256(binary.read_bytes()).hexdigest()
    meta = dict(through=args.through, protocol=code, daemon=daemon, driver=platform.python_version(),
                payload=payload[1], cpu=os.cpu_count(), system=platform.system(),
                kernel=platform.release(), machine=platform.machine(), order=[], state="running")

    if args.continue_after_host_stop:
        previous = json.loads((folder / "series.json").read_bytes())
        require(previous["state"] == "host-stop" and all(previous[k] == v
                for k, v in meta.items() if k not in ("order", "state")), "cannot resume series")
        meta = previous
        meta.setdefault("pauses", []).append(meta.pop("stop"))

    def save(state):
        meta["state"] = state
        (folder / "series.json").write_text(json.dumps(meta, indent=2) + "\n")

    for pos, case in enumerate(sequence(args.through)):
        arm, n, seed, policy, width = case
        name = f"{n}-{seed}-{policy}-{width}-{arm}"
        if pos < len(meta["order"]):
            require(tuple(meta["order"][pos]["case"]) == case and (folder / (name+".json.gz")).is_file(),
                    "incomplete prefix")
            continue
        require(not (folder / (name+".json.gz")).exists(), "would overwrite a trial")
        if not gate(meta["order"], n):
            save("capacity-stop")
            print(f"Capacity gate before {name}", flush=True)
            return
        require(fingerprint() == code and hashlib.sha256(binary.read_bytes()).hexdigest() == daemon,
                "measurement code or daemon changed")
        start = time.monotonic()
        while os.getloadavg()[0] > 8 and time.monotonic() - start < 300:
            time.sleep(10)
        free = shutil.disk_usage(tempfile.gettempdir()).free
        if os.getloadavg()[0] > 8 or free < 10*1024**3:
            meta["stop"] = dict(name=name, load=os.getloadavg(), free=free)
            save("host-stop")
            print(f"Host guard before {name}", flush=True)
            return
        info = dict(case=case, start=time.time_ns(), load=os.getloadavg(), free=free)
        print(f"Starting {name}", flush=True)
        cmd = [sys.executable, "-E", "-s", "-B", str(HERE/"workload.py"), str(folder),
               str(binary), payload[0], *map(str, case)]
        save("running")
        raw = subprocess.check_output(cmd, env=ENV)
        info.update(end=time.time_ns(), load_end=os.getloadavg())
        (folder / (name+".json.gz")).write_bytes(gzip.compress(raw, mtime=0))
        data = json.loads(raw)
        require(data["protocol"] == code, "mixed code")
        rows = [dict(zip(data["keys"], row)) for row in data["rows"]]
        batch = max((r["done"] or 0 for r in rows), default=0)
        rate = data["correct"]*1e6/batch if batch else 0
        rss = max((s[-1] for s in data["samples"]), default=0)
        info.update(rate=rate, rss_kib=rss, outcome=data["outcome"])
        meta["order"].append(info)
        if data["outcome"] not in ("complete", "censored"):
            save("arm-stop")
            print(f"Stopped {name}: {data['outcome']}", flush=True)
            return
        save("running")
        git = [r["done"]-r["due"] if r["done"] else float("inf")
               for r in rows if r["kind"] == "git" and r["id"]]
        print(f"{name} {data['outcome']} {data['correct']}/{n} {batch/1e6:.3f}s "
              f"all timed p95={rank(git,95)/1000:.3f}ms peak={rss/1024:.1f}MiB", flush=True)
    save("finished")


if __name__ == "__main__":
    main()
