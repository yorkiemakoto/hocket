"""Six predeclared runs of an experimental first-turn service queue."""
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
from workload import HERE, Scale, fingerprint
from calls import CallQueue
from protocol import ROOT, require
from run import ENV


def signature():
    files = ("REMEDY.md", "remedy.py", "calls.py")
    return hashlib.sha256(fingerprint().encode()+b"".join((HERE/f).read_bytes() for f in files)).hexdigest()


class Recording(workload.RecordingQueue):
    def put_batch(self, source, keys):
        self.inner.put_batch_nowait(source, keys)


class Experiment(Scale):
    def __init__(self, *params):
        super().__init__(*params)
        self.policy = "calls"
        self.queue = Recording("batch", self.rows)
        self.queue.inner = CallQueue(2)

    def snapshot(self, outcome):
        return dict(super().snapshot(outcome), remedy=signature())


def main():
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("output", type=Path)
    p.add_argument("--binary", type=Path, default=ROOT/"target/release/hocketd")
    p.add_argument("--payload", default="/usr/bin/python3")
    p.add_argument("--continue-after-host-stop", action="store_true")
    p.add_argument("--child", nargs=2, help=argparse.SUPPRESS)
    args = p.parse_args()
    folder = args.output.resolve()
    binary = args.binary.resolve()
    if args.child:
        workload.Scale = Experiment
        arm, width = args.child
        return asyncio.run(workload.main(folder, binary, args.payload, arm, 128, 0, "batch", width))
    require(resource.getrlimit(resource.RLIMIT_NOFILE)[0] >= 1200, "descriptors")
    folder.mkdir(parents=True, exist_ok=args.continue_after_host_stop)
    py, version = subprocess.check_output([args.payload, "-I", "-B", "-c",
        "import sys,platform; print(sys.executable); print(platform.python_version())"],
        env=ENV, text=True).splitlines()
    meta = dict(protocol=signature(), daemon=hashlib.sha256(binary.read_bytes()).hexdigest(),
                driver=platform.python_version(), payload=version, cpu=os.cpu_count(),
                system=platform.system(), machine=platform.machine(), kernel=platform.release(),
                state="running", order=[])
    path = folder / "series.json"
    if args.continue_after_host_stop:
        old = json.loads(path.read_bytes())
        require(old["state"] == "host-stop" and all(old[k] == v for k, v in meta.items()
                if k not in ("order", "state")), "resume mismatch")
        meta = old
        meta.setdefault("pauses", []).append(meta.pop("stop"))

    def save(state):
        meta["state"] = state
        path.write_text(json.dumps(meta, indent=2)+"\n")

    trials = [(4, a) for a in ("hocket", "fixed", "async")]+[(16, a) for a in ("fixed", "async", "hocket")]
    for pos, (width, arm) in enumerate(trials):
        name = f"128-0-calls-{width}-{arm}"
        case = [arm, 128, 0, "calls", width]
        archive = folder/(name+".json.gz")
        if pos < len(meta["order"]):
            require(meta["order"][pos]["case"] == case and archive.is_file(), "prefix")
            continue
        require(not archive.exists() and signature() == meta["protocol"]
                and hashlib.sha256(binary.read_bytes()).hexdigest() == meta["daemon"], "changed inputs")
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
        raw = subprocess.check_output([sys.executable, "-E", "-s", "-B", str(HERE/"remedy.py"),
            str(folder), "--payload", py, "--binary", str(binary), "--child", arm, str(width)], env=ENV)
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
