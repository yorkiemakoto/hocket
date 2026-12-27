"""Verify the frozen small checks without installing the SDK or launching processes."""
import gzip
import json
from pathlib import Path
import sys

sys.path.insert(0, str(Path(__file__).resolve().parent))
import candidate as gates
import candidate_probe as probe
from candidate import check, digest_file

ROOT = gates.ROOT/"docs/repair-candidate"
DRIVER = "133313692cd60bc31e9ee9a4003998121bb76233"
FIRST = "ab34fb541b357bb18638ecc504032bcdcc77d4d9"
NEW = "ecbfc20859f08a2de23479bfba4ded075a23fe5427474440166d2b0394a45a24"


def functional(r, expected, installed):
    check(r["installed"] == installed and r["initial_fixture"] ==
          gates.prior.environment(r["variant"] == "configured"), "functional fixture")
    check(r["confirmed"] == probe.assess(r), "functional result")
    warning = expected["variant"] in ("partial", "invalid-date") or (
        expected["role"] == "baseline" and expected["backend"] == "auto")
    check(r["fallbacks"] == dict(create=int(warning), head_reflog=int(warning), remove=0, unknown=0)
          and r["fallback_permits"] == dict(create=[1] if warning else [], remove=[]),
          "functional fallback")
    if r["debug"]:
        expected = {k: [1] if n else [] for k, n in r["created"].items()}
        check(r["create_events"] == expected and sum(r["created"].values()) == 1,
              "wrong debug event coverage")
    else:
        check(r["create_events"] is None and r["created"] == dict(gix=0, cli=0, failed=0, unknown=1),
              "unmeasured info primary")


def audit(root):
    lock, installed = gates.inputs()
    check(json.loads((root/"plan.json").read_bytes()) == gates.plan(), "dry run")
    for name, mode, state in (("rejected", "probe", "stopped"), ("functional", "probe", "passed"),
                              ("fault", "fault", "expected-stop"), ("smoke", "smoke", "passed")):
        folder = root/name
        meta = json.loads((folder/"series.json").read_bytes())
        check(meta["scope"] == "qualification-only" and meta["mode"] == mode
              and meta["registration"] == gates.REGISTRATION and meta["lock_sha256"] == gates.LOCK_SHA
              and meta["pair_sha256"] == gates.PAIR_SHA and meta["state"] == state
              and meta["platform"] == lock["platform"] and meta["tools"] == lock["tools"]
              and meta["releases"] == dict(baseline=gates.prior.BINARY, candidate=NEW), "wrong release")
        records = meta["records"]
        check(len(records) == (len(probe.PROBES) if mode == "probe" else 4), "plan size")
        if name == "rejected":
            check(meta["driver"] == FIRST and meta["error"] == "ValueError"
                  and all(r["state"] == "unrun" for r in records), "rejected environment")
            continue
        check(meta["driver"] == DRIVER and meta["pip"] == lock["pip"]
              and meta["sdk_wheel"] == lock["sdk_wheel"]
              and meta["scripts"] == {k:digest_file(gates.HERE/k) for k in
                  ("candidate.py", "candidate_probe.py", "candidate_events.py")}, "driver drift")
        for i, r in enumerate(records):
            expected = probe.workload(mode, i)
            check(all(r[k] == v for k, v in expected.items()), "wrong role or debug scope")
            if mode == "fault" and i:
                check(r["state"] == "unrun" and "file" not in r, "stop suffix")
                continue
            check(gates.prior.healthy(r["guards"][-1]) and r["removed"] is True, "guard or cleanup")
            if mode == "probe":
                check(r["state"] == "passed", "probe")
                functional(r, expected, installed)
                continue
            path = folder/f"cell-{i+1:02d}.json.gz"
            check(r["file"] == path.name and digest_file(path) == r["sha256"], "cell digest")
            data = json.loads(gzip.decompress(path.read_bytes()))
            check(data["installed"] == installed and r["outcome"] == data["outcome"]
                  and "mapping_error" not in r, "SDK, outcome or warning mapping")
            if mode == "fault":
                counts = {}
                probe.exercise_fault(data, counts)
                check(r["state"] == "injected-stop" and all(r[k] == v for k, v in counts.items()),
                      "stop denominators")
            else:
                check(r["state"] == "passed" and
                      gates.validate_smoke(data, r["arm"], folder) == r["verified"] == 32, "smoke")
    sums = "".join(f"{digest_file(p)}  {p.relative_to(root).as_posix()}\n"
                   for p in sorted(root.rglob("*")) if p.is_file() and p.name != "SHA256SUMS")
    check((root/"SHA256SUMS").read_text() == sums, "archive checksums")


if __name__ == "__main__":
    audit(ROOT)
    print("Checked rejected setup, seven controls, injected stop and 128 smoke stages. No full run.")
