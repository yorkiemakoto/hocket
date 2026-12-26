"""Two new SDK plain cells after the registered Git backend stop."""
import argparse
import hashlib
import json
import sys
from pathlib import Path

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))
import series


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("output", type=Path)
    parser.add_argument("--prior", type=Path, default=series.ROOT/"docs/repair-client")
    parser.add_argument("--continue-after-host-stop", action="store_true")
    args = parser.parse_args()
    raw = (args.prior/"series.json").read_bytes()
    prior = json.loads(raw)
    binary = series.ROOT/"target/release/hocketd"
    series.require(prior["state"] == "auto-rejected" and prior["installed"] == series.installed()
                   and prior["daemon"] == hashlib.sha256(binary.read_bytes()).hexdigest()
                   and prior["protocol"] == series.fingerprint(), "wrong parent")
    controls = [i["case"][0] for i in prior["order"] if i["outcome"] == "complete"
                and i["case"][1:] == [128, 0, 16]]
    series.require(controls == ["A", "a"], "incomplete controls")
    signature = hashlib.sha256((HERE/"CROSSOVER.md").read_bytes()+Path(__file__).read_bytes()).hexdigest()
    context = dict(protocol=signature, prior=hashlib.sha256(raw).hexdigest())
    extra = args.output/"cross.json"
    sys.argv[1:] = [str(args.output), "--mode", "full", "--binary", str(binary)]
    if args.continue_after_host_stop:
        series.require(json.loads(extra.read_bytes()) == context, "wrong prefix")
        sys.argv.append("--continue-after-host-stop")
    else:
        series.require(not args.output.exists(), "use a new directory")
    # Only change the list of cells, locally to this process.
    series.cases = lambda mode: [[a, 128, 0, 16] for a in "pP"]
    try:
        series.main()
    finally:
        if args.output.is_dir() and not extra.exists():
            extra.write_text(json.dumps(context, indent=2)+"\n")


if __name__ == "__main__":
    main()
