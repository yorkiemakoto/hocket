"""Recheck the qualification archive using only Python's standard library."""
import gzip
import json
from pathlib import Path
import sys

sys.path.insert(0, str(Path(__file__).resolve().parent))
import candidate as gates
from candidate import check, digest_file
import recheck as runner
from recheck_checks import strict, functional, fault
import recheck_gate as gate

ARCHIVE = gates.ROOT/"docs/repair-recheck"
CHECKOUT = "0dea5f740b34b911b71a5de47d9162960f7d202f"
DRIVER = "c9d401293b0fe2b3052a6a499bb9d2ece74b90c6"
PIN_SHA = "138561a3288199dd359eadc6f4b96361ce2c9ed35a57ff78c95c0e7cbc39b143"
REFUSALS = ("old-driver", "old-lock", "altered-build", "retired", "both-base", "swapped",
            "missing", "wheel-set")


def read(path):
    return json.loads(path.read_bytes())


def session(r, listener, exitcode=0, survivors=False):
    check(strict(r.get("returncode"), exitcode) and r["delivery"] == "reported"
          and type(r["left_at_exit"]) is int and r["left_at_exit"] >= 0
          and (r["left_at_exit"] > 0) == survivors and "cleanup_error" not in r
          and "anchor_timeout" not in r and "reply_error" not in r
          and all(r[k] is True for k in ("removed", "empty_before", "empty_after"))
          and r["listener_before"] is r["listener_after"] is listener, "invalid owned cleanup")


def controls(root):
    check(strict(read(root/"legacy.json"), dict(bound_ms=450, started=True, root_deleted=True,
                                               wrote_after_cleanup=True)), "old control")
    reports = read(root/"session-controls.json")
    for mode, rc in (("timeout", None), ("crash", 8), ("normal", 0)):
        session(reports[mode], True, rc, mode != "normal")
        check(strict(reports[mode]["reply"], {"partial": 1}), "lost partial reply")
    for name in REFUSALS:
        checkout = "133313692cd60bc31e9ee9a4003998121bb76233" if name == "old-driver" else CHECKOUT
        check(strict(read(root/"refusals"/name/"series.json"),
                     dict(scope="recheck-only", mode="probe", state="stopped", planned=10,
                          error="ValueError", checkout=checkout, records=runner.plan("probe"))),
              "refusal admitted work or changed the plan")


def audit(root):
    gate.registration()
    deps, installed = gates.inputs()
    gates.plan()
    pin = read(gate.PIN)
    check(digest_file(gate.PIN) == PIN_SHA and pin["driver"] == DRIVER and pin["lock"] == gate.LOCK
          and pin["formal_enabled"] is False and pin["registration"] == gate.REGISTRATION
          and pin["scripts"] == {k: digest_file(gates.HERE/k) for k in gate.SCRIPTS}, "pin")
    controls(root)
    for mode in ("fault", "probe", "smoke"):
        folder = root/mode
        meta = read(folder/"series.json")
        plan = runner.plan(mode)
        check(meta["checkout"] == CHECKOUT and meta["scope"] == "recheck-only"
              and meta["mode"] == mode and meta["environment_removed"] is True
              and meta["state"] == ("expected-stop" if mode == "fault" else "passed")
              and strict(meta["pin"], pin) and len(meta["records"]) == len(plan)
              and meta["planned"] == sum(r["planned"] for r in plan)
              and all(strict(meta[k], deps[k]) for k in ("platform", "tools", "sdk_wheel", "pip")),
              "series identity or coverage")
        for i, (r, spec) in enumerate(zip(meta["records"], plan)):
            if mode == "fault" and i:
                check(strict(r, spec), "lost unrun suffix")
                continue
            spec["state"] = "injected-stop" if mode == "fault" else "passed"
            check(strict({k:r[k] for k in spec}, spec) and r["installed"] == installed
                  and "mapping_error" not in r and "error" not in r
                  and gates.prior.healthy(r["guards"][-1]), "job, guard or install")
            session(r["session"], True if r["role"] else None)
            if mode == "probe":
                check(r["created_by"] == functional(r, i), "functional attribution")
                # The three recorded Boolean failures happened before add.
                # Check the published observation separately from admission.
                if i >= 7:
                    check(r["cli_add"] == [] and strict(r["other_git_errors"], [128])
                          and r["fallbacks"]["head_reflog"] == 0, "boolean evidence")
                continue
            path = folder/f"cell-{i+1:02d}.json.gz"
            check(r["file"] == path.name and digest_file(path) == r["sha256"], "cell bytes")
            data = json.loads(gzip.decompress(path.read_bytes()))
            check(data["outcome"] == r["outcome"] and data["installed"] == installed, "outcome")
            if mode == "fault":
                check(strict(r["counts"], fault(data)), "fault evidence")
            else:
                check(gates.validate_smoke(data, r["arm"], folder) == r["verified"] == 32, "smoke")
    sums = "".join(f"{digest_file(p)}  {p.relative_to(root).as_posix()}\n"
                   for p in sorted(root.rglob("*")) if p.is_file() and p.name != "SHA256SUMS")
    check((root/"SHA256SUMS").read_text() == sums, "archive digest")


if __name__ == "__main__":
    audit(ARCHIVE)
    print("Checked private session controls, eight refusals, injected stop, ten probes and 128 smoke stages.")
