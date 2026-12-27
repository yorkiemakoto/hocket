"""Run one serial series. Supply another local driver interpreter with --modern."""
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

from trial import ENV, HERE, signature
from protocol import MIN_DISK, ORDER, ROOT, rank, require


def main():
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("output", type=Path)
    p.add_argument("--binary", type=Path, default=ROOT / "target/release/hocketd")
    p.add_argument("--modern", type=Path)
    p.add_argument("--full", action="store_true")
    args = p.parse_args()
    binary = args.binary.resolve()
    drivers = {"base": sys.executable}
    if args.modern:
        drivers["modern"] = str(args.modern.absolute())
    versions = {label: subprocess.check_output(
        [exe, "-I", "-B", "-c", "import asyncio,platform;print(platform.python_version())"],
        env=ENV, text=True).strip() for label, exe in drivers.items()}
    require(resource.getrlimit(resource.RLIMIT_NOFILE)[0] >= (1200 if args.full else 128),
            "insufficient descriptors")
    args.output.mkdir(parents=True)
    code = signature()
    binary_hash = hashlib.sha256(binary.read_bytes()).hexdigest()
    meta = dict(protocol=code, daemon=binary_hash, versions=versions,
                machine=platform.machine(), os=platform.system(), kernel=platform.release(),
                cpu_count=os.cpu_count(), full=args.full, order=[])

    def one(seed, arm, candidate, n, anchor=False):
        label, launcher = candidate.split("-")
        tag = ("fifo-" if anchor else "") + f"{seed}-{arm}-{candidate}"
        require(signature() == code and hashlib.sha256(binary.read_bytes()).hexdigest()
                == binary_hash, "changed executable or protocol")
        require(shutil.disk_usage(tempfile.gettempdir()).free > MIN_DISK, "disk guard")
        print(f"Starting {tag}, N={n}", flush=True)
        if anchor:
            cmd = [str(HERE.parent / "run.py"), str(args.output), "--binary", str(binary),
                   "--arm", arm, "--launcher", launcher, "--seed", str(seed), "--n", str(n)]
        else:
            cmd = [str(HERE / "trial.py"), str(args.output), str(binary), arm, launcher,
                   str(n), str(seed), sys.executable]
        info = dict(name=tag, start=int(time.time()), load_start=os.getloadavg())
        raw = subprocess.check_output([drivers[label], "-E", "-s", "-B"] + cmd, env=ENV)
        info.update(end=int(time.time()), load_end=os.getloadavg())
        (args.output / (tag + ".json.gz")).write_bytes(gzip.compress(raw, mtime=0))
        meta["order"].append(info)
        (args.output / "series.json").write_text(json.dumps(meta, indent=2) + "\n")
        data = json.loads(raw)
        require(anchor or data["protocol"] == code, "mixed revisions")
        rows = [dict(zip(data["keys"], r)) for r in data["rows"]]
        batch = max(r["done"] for r in rows)
        delays = [r["done"] - r["due"] for r in rows if r["kind"] == "git" and r["id"]]
        p95 = rank(delays, 95)
        print(f"Done {tag}, scheduled Git p95={p95/1000:.3f} ms, batch={batch/1e6:.3f} s",
              flush=True)
        return p95, batch

    candidates = [f"{label}-{launcher}" for label in drivers for launcher in ("thread", "native")]
    scores = {c: [] for c in candidates}
    small = 48 if args.full else 16
    for seed, order in ((101, candidates), (102, candidates[::-1])):
        for candidate in order:
            scores[candidate].append(one(seed, "async", candidate, small))
    winner = min(candidates, key=lambda c: tuple(map(sum, zip(*scores[c]))))
    meta["selected"] = winner
    print(f"Winner {winner}", flush=True)
    configs = dict(fixed=winner, async_=winner, hocket=winner.split("-")[0] + "-daemon")
    configs["async"] = configs.pop("async_")
    for arm in ("fixed", "hocket"):
        one(103, arm, configs[arm], small)
    for seed in (104, 105):
        for arm in ORDER[seed - 104]:
            one(seed, arm, configs[arm], small)
    for seed, order in enumerate(ORDER if args.full else ORDER[:1], 1):
        for arm in order:
            if seed == 2:
                one(seed, arm, "base-daemon" if arm == "hocket" else "base-thread", 1024, True)
            one(seed, arm, configs[arm], 1024 if args.full else 16)


if __name__ == "__main__":
    main()
