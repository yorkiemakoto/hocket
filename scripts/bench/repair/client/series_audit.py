"""Standard-library replay of the qualification bundle. No Git or daemon."""
import argparse
import gzip
import json
from pathlib import Path
import sys

sys.path.insert(0, str(Path(__file__).resolve().parent))
import candidate as gates
from candidate import check, digest_file
import series_gate as gate
from series_gate import read
import series_run as run
from recheck_checks import strict, fault

REFUSALS = ("old-driver", "old-lock", "altered-build", "c761cda", "ac181b7", "7cf1975",
            "both-base", "swapped", "missing", "wheel-set")


def sums(root):
    return "".join(f"{digest_file(p)}  {p.relative_to(root).as_posix()}\n"
                   for p in sorted(root.rglob("*")) if p.is_file() and p != root/"SHA256SUMS")


def controls(root, checkout):
    for name in REFUSALS:
        expected = run.initial("probe", gate.registration()["history"] if name == "old-driver" else checkout)
        reason = {"old-driver": "wrong binding checkout", "old-lock": "wrong local manifest",
                  "altered-build": "wrong receipt", "wheel-set": "wheel set or hash"}
        expected.update(state="stopped", error="ValueError", reason=reason.get(name, "wrong executable"))
        check(strict(read(root/"refusals"/name/"series.json"), expected), "missed refusal or launched work")
    for mode in ("once", "persistent"):
        meta = read(root/"inventory"/mode/"series.json")
        expected = run.initial("smoke", checkout)
        expected.update(error="TimeoutExpired", state="stopped")
        # An instrumented controller calls the real supervisor on a synthetic
        # worker, with setup and runtime admission replaced. No SDK workload.
        result = None if mode == "persistent" else True
        s = dict(empty_before=result, empty_after=result, left_at_exit=None,
                 removed=result, delivery="unknown", listener_before=None, listener_after=None,
                 cleanup_confirmed=bool(result), enumeration_errors=["TimeoutExpired"])
        if mode == "persistent":
            s.update(cleanup_error="TimeoutExpired", enumeration_errors=["TimeoutExpired"]*3)
        expected["records"][0].update(state="unknown", session=s)
        check(strict(meta, expected), "lost inventory failure, delivery or suffix")


def audit(root, checkout):
    check((root/"SHA256SUMS").read_text() == sums(root), "archive checksum")
    deps, installed = gates.inputs()
    pin = read(gate.PIN)
    check(strict(pin, gate.binding(pin["driver"], pin["tree"])), "pin inputs")
    check(strict(read(root/"plan.json"), run.initial("full", "")), "wrong plan")
    controls(root, checkout)
    for mode in ("fault", "probe", "smoke"):
        folder = root/mode
        meta = read(folder/"series.json")
        template = run.initial(mode, checkout)
        jobs = template.pop("records")
        template.update(pin=pin, environment_removed=True,
                        state="expected-stop" if mode == "fault" else "passed",
                        **{k: deps[k] for k in ("sdk_wheel", "pip", "platform", "tools")})
        rows = meta.pop("records")
        check(strict(meta, template) and len(rows) == len(jobs), "coverage or pin")
        for i, (r, spec) in enumerate(zip(rows, jobs)):
            if mode == "fault" and i:
                check(strict(r, spec), "lost unrun suffix")
                continue
            spec["state"] = "injected-stop" if mode == "fault" else "passed"
            check(strict({k: r[k] for k in spec}, spec) and strict(r["installed"], installed)
                  and "mapping_error" not in r and "error" not in r
                  and gates.prior.healthy(r["guards"][-1]), "job, environment or guards")
            run.session(r["session"], r["role"])
            if mode == "probe":
                check(r["created_by"] == run.probes.functional(r, i), "functional attribution")
                continue
            path = folder/f"cell-{i+1:02d}.json.gz"
            check(r["file"] == path.name and digest_file(path) == r["sha256"], "cell bytes")
            data = json.loads(gzip.decompress(path.read_bytes()))
            check(data["outcome"] == r["outcome"] and strict(data["installed"], installed), "outcome")
            if mode == "fault":
                check(strict(r["counts"], fault(data)), "stop evidence")
            else:
                check(strict(run.validate(data, r, folder), r["verified"]), "smoke")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("folder", type=Path)
    parser.add_argument("--checkout", required=True)
    args = parser.parse_args()
    audit(args.folder, args.checkout)
    print("Replayed the plan, ten refusals, two inventory faults, first-error stop,"
          " seventeen functional probes and 128 ordinary smoke stages.")
