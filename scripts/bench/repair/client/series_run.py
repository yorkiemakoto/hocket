"""Run one qualification mode or the separately authorized, single-use W4 series."""
import argparse
import asyncio
import gzip
import json
import os
from pathlib import Path
import re
import sys
import tempfile
from unittest.mock import patch

sys.path.insert(0, str(Path(__file__).resolve().parent))
import candidate as gates
from candidate import check, digest_file, read_output
import candidate_probe as legacy
from recheck_checks import fault, strict
import series_gate as gate
import series_probe as probes
import session_guard


REASONS = {"wrong binding checkout", "wrong local manifest", "wrong receipt",
           "wrong executable", "wheel set or hash", "no separate launch approval",
           "wrong independent reviews", "wrong qualification", "approval mismatch",
           "session cleanup", "host guard", "worker error", "dirty checkout"}


def plan(mode):
    if mode == "probe":
        return [dict(probes.job(i), planned=1, state="unrun") for i in range(len(probes.PROBES))]
    check(mode in ("full", "smoke", "fault"), "unknown mode")
    jobs = gates.plan()["plan"] if mode == "full" else [
        gates.cell(a, 0, 8) for a in ("BDAC" if mode == "fault" else "ABDC")]
    return [dict(role=j["runtime"], arm=j["arm"], case=j["case"], debug=False, state="unrun",
                 planned=2249 if mode == "full" else 32) for j in jobs]


def initial(mode, checkout):
    records = plan(mode)
    result = dict(mode=mode, state="preflight", records=records,
                  checkout=checkout if re.fullmatch("[0-9a-f]{40}", checkout) else None,
                  planned=sum(r["planned"] for r in records))
    if mode == "full":
        result.update(windows=gates.plan()["windows"], repairs=16384, timed_git=2560)
    return result


def session(s, role):
    listener = True if role else None
    check(strict(s, dict(left_at_exit=0, empty_before=True, empty_after=True,
                         listener_before=listener, listener_after=listener, removed=True,
                         returncode=0, delivery="reported", cleanup_confirmed=True)), "session cleanup")


def validate(data, record, folder):
    arm = record["arm"]
    _, n, seed, _ = record["case"]
    spec = gates.cell(arm, seed, n)
    check(strict(data["case"], spec["case"]) and strict(data["fixture"], gates.prior.environment(
          spec["identity"])) and data["injected"] is False, "wrong case")
    if n == 8:
        count = gates.validate_smoke(data, arm, folder)
    else:
        check(n == 1024 and spec in gates.plan()["plan"], "invalid series cell")
        if arm != "B":
            check(set(data["fallback_permits"]) == {"create", "remove"}
                  and all(type(row[data["keys"].index("permit")]) is int for row in data["rows"]),
                  "warning or permit schema")
        gates.prior.qualify(data, spec, gates.inputs()[1])
        rows = gates.verify.check_paired(data, spec["case"], gates.verify.source(), owners=True)
        gates.identity_report.observe(data, rows)
        gates.verify.exported(folder)
        count = len(rows)
    check(count == record["planned"], "missing commands")
    return count


def worker(args):
    result = dict(state="failed")
    try:
        root = Path(os.environ["TMPDIR"])
        check(os.getsid(0) == os.getppid() and (root/"reply").is_file(), "private session required")
        work = plan(args.mode)[args.index]
        check(args.index >= 0 and strict(gate.read(root/"dispatch"), [args.index, work]),
              "unexpected worker")
        gate.admit(args)
        result["installed"] = gate.installed(args.wheels)
        import identity_run
        binary = {"baseline": args.baseline, "candidate": args.candidate, None: None}[work["role"]]
        with session_guard.command_groups(root):
            if args.mode == "probe":
                result.update(work)
                asyncio.run(asyncio.wait_for(probes.probe(root, binary, result), 60))
            else:
                def info(logs, local):
                    try:
                        return legacy.reconcile(logs, local)["fallback_permits"]
                    except ValueError:
                        result["mapping_error"] = True
                        return dict(create=[], remove=[])
                _, n, seed, _ = work["case"]
                spec = gates.cell(work["arm"], seed, n)
                payload = read_output("/usr/bin/python3", "-IB", "-c", "import sys;print(sys.executable)")
                with patch.object(identity_run.plan, "fallback_permits", info):
                    result["data"] = identity_run.child(spec, args.output, binary, payload.decode().strip(),
                                                        args.mode == "fault")
        result["state"] = "returned"
    except Exception as exc:
        result["error"] = type(exc).__name__
    print(json.dumps(result), flush=True)


def dispatch(py, args, argv, i, record, save):
    root = Path(tempfile.mkdtemp(prefix="w4-")).resolve()
    (root/"dispatch").write_text(json.dumps([i, plan(args.mode)[i]]))
    control = record["session"] = {}
    record["state"] = "unknown"
    save()
    try:
        session_guard.bounded([py, "-IB", __file__, *argv, "--index", str(i)], root, control,
                              timeout=360 if args.mode == "full" else 90)
    finally:
        reply = control.pop("reply", {})
        data = reply.pop("data", None)
        record.update(reply)
        if data is not None:
            path = args.output/f"cell-{i+1:02d}.json.gz"
            path.write_bytes(gzip.compress(json.dumps(data, separators=(",", ":")).encode(), mtime=0))
            record.update(file=path.name, sha256=digest_file(path), outcome=data.get("outcome"))
        save()
    session(control, record["role"])
    check(record["state"] == "returned" and not record.get("mapping_error")
          and "error" not in record and strict(record["installed"], gates.inputs()[1]), "worker error")
    return data


def run(args, manifest, save, argv):
    pin = gate.admit(args, reserve=True)
    deps, _ = gates.inputs()
    manifest.update(pin=pin, **{k: deps[k] for k in ("sdk_wheel", "pip", "platform", "tools")})
    if args.mode == "full":
        manifest["approval"] = args.approval
    save()
    with tempfile.TemporaryDirectory() as tmp:
        work = Path(tmp).resolve()
        py = legacy.install(work, args.wheels, deps)
        for i, record in enumerate(manifest["records"]):
            legacy.settle(py, record)
            gate.admit(args)
            data = dispatch(py, args, argv, i, record, save)
            if args.mode == "fault":
                record.update(counts=fault(data), state="injected-stop")
                break
            if args.mode == "probe":
                record["created_by"] = probes.functional(record, i)
            else:
                record["verified"] = validate(data, record, args.output)
            record["state"] = "passed"
            save()
    check(not work.exists(), "environment cleanup")
    manifest.update(environment_removed=True, state="expected-stop" if args.mode == "fault" else "passed")


def main(argv):
    if argv == ["plan"]:
        print(json.dumps(initial("full", ""), indent=2))
        return
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("mode", choices=("probe", "smoke", "fault", "full"))
    p.add_argument("output", type=Path)
    for name in ("pair", "baseline", "candidate", "wheels"):
        p.add_argument("--"+name, type=Path, required=True)
    p.add_argument("--checkout", required=True)
    p.add_argument("--approval")
    p.add_argument("--evidence", type=Path)
    p.add_argument("--index", type=int, help=argparse.SUPPRESS)
    args = p.parse_args(argv)
    if args.index is not None:
        return worker(args)
    manifest = initial(args.mode, args.checkout)
    args.output.mkdir(mode=0o700)

    def save():
        tmp = args.output/"series.tmp"
        tmp.write_text(json.dumps(manifest, indent=2)+"\n")
        tmp.replace(args.output/"series.json")

    save()
    try:
        run(args, manifest, save, argv)
    except BaseException as error:
        manifest.update(state="stopped", error=type(error).__name__)
        if type(error) is ValueError and str(error) in REASONS:
            manifest["reason"] = str(error)
        raise SystemExit("Stopped, see the local series.json") from None
    finally:
        save()
    print(args.mode, manifest["state"])


if __name__ == "__main__":
    main(sys.argv[1:])
