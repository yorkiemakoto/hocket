"""Independent capacity series. Reuse the frozen v3 runner and its guard unchanged."""
import argparse
import hashlib
import json
import os
import sys
import time
from pathlib import Path

import series
from workload import HERE, fingerprint
from protocol import ROOT, require


def signature():
    return hashlib.sha256(fingerprint().encode() + (HERE/"EXTENSION.md").read_bytes()
                          + (HERE/"extension.py").read_bytes()).hexdigest()


def cases(through):
    for arm, n, seed, policy, width in series_cases(through):
        if n >= 4096:
            yield arm, n, seed+2, policy, width


series_cases = series.sequence
capacity_gate = series.gate


def main():
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("output", type=Path)
    p.add_argument("--prior", type=Path, default=ROOT/"docs/repair-scale")
    p.add_argument("--through", type=int, choices=(4096, 10000), default=10000)
    args, rest = p.parse_known_args()
    base = (args.prior/"series.json").read_bytes()
    prior = json.loads(base)
    require(prior["protocol"] == fingerprint() and capacity_gate(prior["order"], 4096),
            "2,048 capacity gate")
    context = dict(protocol=signature(), prior_sha256=hashlib.sha256(base).hexdigest())
    path = args.output/"extension.json"
    if "--continue-after-host-stop" in rest:
        saved = json.loads(path.read_bytes())
        require(all(saved[k] == value for k, value in context.items()), "different extension")
    else:
        require(not args.output.exists(), "use a new directory")
        readings = []
        for i in range(61):
            readings.append(os.getloadavg()[0])
            if len(readings) >= 3 and max(readings[-3:]) <= 6:
                break
            if i == 60:
                raise SystemExit("No quiet start. No trial executed.")
            time.sleep(10)
        context["initial_load"] = readings
    series.sequence = cases
    series.gate = lambda observed, n: capacity_gate(prior["order"] if n == 4096 else observed, n)
    sys.argv[1:] = [str(args.output), "--through", str(args.through), *rest]
    try:
        series.main()
    finally:
        if args.output.is_dir() and not path.exists():
            path.write_text(json.dumps(context, indent=2)+"\n")


if __name__ == "__main__":
    main()
