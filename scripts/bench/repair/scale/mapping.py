"""Supplementary two-producer trials. Remap only keys at the queue interface."""
import argparse
import asyncio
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

import workload
from workload import HERE, RecordingQueue, Scale, fingerprint
from protocol import ROOT, require
from run import ENV


class Remapped(RecordingQueue):
    def __init__(self, policy, rows, mapping):
        super().__init__(policy, rows)
        self.keys = dict(zip(("dev0", "dev1"), mapping))

    def put_batch(self, source, keys):
        super().put_batch(self.keys[source], keys)

    def put_nowait(self, source, key, *, continuation=False):
        super().put_nowait(self.keys[source], key, continuation=continuation)


def signature():
    return hashlib.sha256(fingerprint().encode() + (HERE/"MAPPING.md").read_bytes()
                          + (HERE/"mapping.py").read_bytes()).hexdigest()


def child(args):
    # Keep the v3 fixture, clocks, trial, checks and failure writer verbatim.
    # This substitution is local to a fresh child process.
    class MappingTrial(Scale):
        def __init__(self, *params):
            super().__init__(*params)
            self.queue = Remapped(self.policy, self.rows, args.mapping)

        def snapshot(self, outcome):
            return dict(super().snapshot(outcome), mapping=args.mapping, supplement=signature())

    workload.Scale = MappingTrial
    asyncio.run(workload.main(args.output, args.binary, args.payload, args.arm, 128, 0,
                              args.policy, 2))


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("output", type=Path)
    parser.add_argument("--payload", default="/usr/bin/python3")
    parser.add_argument("--binary", type=Path, default=ROOT/"target/release/hocketd")
    parser.add_argument("--continue-after-host-stop", action="store_true")
    for flag in ("--arm", "--mapping", "--policy"):
        parser.add_argument(flag, help=argparse.SUPPRESS)
    args = parser.parse_args()
    if args.arm:
        return child(args)
    require(resource.getrlimit(resource.RLIMIT_NOFILE)[0] >= 1200, "insufficient descriptors")
    folder = args.output.resolve()
    folder.mkdir(parents=True, exist_ok=args.continue_after_host_stop)
    binary = args.binary.resolve()
    payload = subprocess.check_output([args.payload, "-I", "-B", "-c",
        "import sys,platform; print(sys.executable); print(platform.python_version())"],
        text=True, env=ENV).splitlines()
    meta = dict(protocol=signature(), daemon=hashlib.sha256(binary.read_bytes()).hexdigest(),
                driver=platform.python_version(), payload=payload[1], cpu=os.cpu_count(),
                machine=platform.machine(), system=platform.system(), kernel=platform.release(),
                order=[], state="running")
    path = folder / "series.json"
    if args.continue_after_host_stop:
        old = json.loads(path.read_bytes())
        require(old["state"] == "host-stop" and all(old[k] == v for k, v in meta.items()
                if k not in ("order", "state")), "resume mismatch")
        meta = old
        meta.setdefault("pauses", []).append(meta.pop("stop"))

    def save(state):
        meta["state"] = state
        path.write_text(json.dumps(meta, indent=2) + "\n")

    order = ["async", "hocket", "fixed"]
    rules = [("direct", "ab"), ("source", "ab"), ("source", "ba"), ("source", "aa"),
             ("batch", "aa"), ("batch", "ba"), ("batch", "ab")]
    for i, (policy, mapping) in enumerate(rules):
        for j, arm in enumerate(order[i%3:]+order[:i%3]):
            case = [arm, 128, 0, policy, 2, mapping]
            name = f"128-0-{policy}-2-{arm}-{mapping}"
            archive = folder / (name+".json.gz")
            if 3*i+j < len(meta["order"]):
                require(meta["order"][3*i+j]["case"] == case and archive.is_file(), "prefix")
                continue
            require(not archive.exists() and signature() == meta["protocol"]
                    and hashlib.sha256(binary.read_bytes()).hexdigest() == meta["daemon"],
                    "changed measurement")
            start = time.monotonic()
            while os.getloadavg()[0] > 8 and time.monotonic()-start < 300:
                time.sleep(10)
            free = shutil.disk_usage(tempfile.gettempdir()).free
            if os.getloadavg()[0] > 8 or free < 10*1024**3:
                meta["stop"] = dict(name=name, free=free, load=os.getloadavg())
                save("host-stop")
                return
            save("running")
            info = dict(case=case, start=time.time_ns(), load=os.getloadavg(), free=free)
            print("Starting", name, flush=True)
            raw = subprocess.check_output([sys.executable, "-E", "-s", "-B", str(HERE/"mapping.py"),
                str(folder), "--binary", str(binary), "--payload", payload[0], "--arm", arm,
                "--policy", policy, "--mapping", mapping], env=ENV)
            info.update(end=time.time_ns(), load_end=os.getloadavg())
            archive.write_bytes(gzip.compress(raw, mtime=0))
            info["outcome"] = json.loads(raw)["outcome"]
            meta["order"].append(info)
            if info["outcome"] != "complete":
                save("arm-stop")
                return
            save("running")
    save("finished")


if __name__ == "__main__":
    main()
