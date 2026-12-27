"""Recompute the stopped-cell and small-sample diagnostics without an SDK."""
import collections
import gzip
import json
import math
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import verify
from audit import check, digest, percentile

ROOT = verify.ROOT/"docs/repair-diagnosis"
OLD = verify.ROOT/"docs/repair-paired"


def read(path):
    return json.loads(gzip.decompress(path.read_bytes()))


def rows(data):
    records = [dict(zip(data["keys"], raw)) for raw in data["rows"]]
    return {(r["kind"], r["id"]): r for r in records}


def interval(group, a, b):
    return [r[b]-r[a] for r in group if r.get(a) is not None and r.get(b) is not None]


def occupancy(records):
    end = max(r["done"] for r in records.values())
    total = [sum(min(end, r[b])-r[a] for r in records.values())
             for a, b in (("dispatch", "start"), ("start", "exit"), ("exit", "release"))]
    uncovered = 2*end - sum(total)
    check(uncovered >= 0, "invalid permit budget")
    return [*total, uncovered, end]


def partition(records, keys):
    values = [sum(interval(records.values(), a, b)) for a, b in zip(keys, keys[1:])]
    check(all(r.get(k) is not None for r in records.values() for k in keys)
          and sum(values) == occupancy(records)[0], "incomplete pre-entry partition")
    return values


def explain_window(records):
    slow = records["git", 34]
    left, right = slow["submit"], slow["dispatch"]
    timeline = sorted((r for r in records.values() if r["dispatch"] < right and r["release"] > left),
                      key=lambda r: r["permit"])
    points = sorted({left, right} | {r[k] for r in timeline for k in ("dispatch", "release")
                                    if left < r[k] < right})
    coverage = collections.Counter()
    for a, b in zip(points, points[1:]):
        coverage[sum(r["dispatch"] <= a < r["release"] for r in timeline)] += b-a
    check(set(coverage) <= {0, 1, 2} and sum(coverage.values()) == right-left, "invalid occupancy")
    print("Git 34 wall us by permits held", dict(coverage))
    table = ["permit,kind,id,dispatch_us,start_us,exit_us,release_us,overlap_us"]
    for r in timeline:
        fields = [r[k] for k in ("permit", "kind", "id", "dispatch", "start", "exit", "release")]
        fields.append(min(right, r["release"])-max(left, r["dispatch"]))
        table.append(",".join(map(str, fields)))
    check((ROOT/"git-34.csv").read_text().splitlines() == table, "wrong permit timeline")


def compare_archive(complete):
    for data, records in complete[3:6]:
        arm = data["case"][0]
        print(arm, "pre-entry, payload, return, uncovered (permit us), batch (wall us)",
              occupancy(records))
        keys = ("dispatch", "send", "ack", "slot", "start") if arm == "g" else (
            "dispatch", "slot", "start")
        print("  pre-entry", keys, partition(records, keys))
        print("  short backlog at 4 s", sum(r["kind"] in ("git", "digest") and
              r["submit"] <= 4_000_000 < r["dispatch"] for r in records.values()))
        if arm == "g":
            explain_window(records)
        if arm == "d":
            r = records["git", 34]
            print("  CLI Git 34", [r[k] for k in ("due", "submit", "dispatch", "start", "exit", "done")])
    sdk, cli = [occupancy(records) for _, records in complete[4:6]]
    diff = [x-y for x, y in zip(sdk, cli)]
    check(sum(diff[:4]) == 2*diff[4], "wall time mismatch")
    print("  SDK minus CLI, permit us then wall us", diff)


def describe(data, records):
    repairs = [r for r in records.values() if r["kind"] == "fix"]
    reads = [r for r in records.values() if r["kind"] == "read"]
    git = [r for r in records.values() if r["kind"] == "git" and r["id"]]
    busy = [r for r in git if r["due"] < max(x["done"] for x in repairs)]
    busy.sort(key=lambda r: r["done"]-r["due"])
    slow = busy[math.ceil(len(busy)*.95)-1]
    print(data["case"], data.get("variant", "archive"), "busy", len(busy),
          "under", sum(t < 1_000_000 for t in interval(busy, "due", "done")),
          "busy/all/actual-busy p95", percentile(interval(busy, "due", "done"), 95),
          percentile(interval(git, "due", "done"), 95), percentile(interval(busy, "submit", "done"), 95),
          "repairs/s", round(len(repairs)*1e6/max(r["done"] for r in records.values()), 3),
          "last read", max(r["start"] for r in reads), "max fix wait", max(interval(repairs, "submit", "start")))
    changes = data.get("snapshots", {})
    for r in git:
        r.update(changes.get(str(r["permit"]), {}))
    keys = ("due submit dispatch send ack headers first slot provisioning running start exit "
            "terminal closed done release").split()
    print("  same Git", slow["id"], "permit", slow["permit"],
          {k: slow.get(k) for k in keys if slow.get(k) is not None})
    t0, t1 = slow["submit"], slow["dispatch"]
    held = collections.Counter()
    for r in records.values():
        held[r["kind"]] += max(0, min(r["release"], t1) - max(t0, r["dispatch"]))
    print("  held permit-us", dict(held), "of", 2*(t1-t0), "other short calls queued at receipt",
          sum(r["kind"] in ("git", "digest") and r["submit"] < t0 < r["dispatch"]
              for r in records.values()))
    audit = data["audit"]
    if data["case"][0] == "g" and changes:
        for r in records.values():
            r.update(changes.get(str(r["permit"]), {}))
        keys = ("dispatch", "send", "ack", "provisioning", "running", "start")
        print("  pre-entry permit us", keys, partition(records, keys))
    if "fallbacks" in audit:
        counts = audit["fallbacks"]
        check(all(type(x) is int and x >= 0 for x in counts.values())
              and counts["head_reflog"] <= counts["create"] <= len(records), "invalid warning counts")
        print("  fallback warnings", counts)
    print("  all timed Git n/p95", end="")
    for a, b in [("submit", "dispatch"), ("send", "ack"), ("dispatch", "start"),
                 ("provisioning", "running"), ("running", "start"), ("start", "exit"),
                 ("exit", "terminal"), ("exit", "done")]:
        v = interval(git, a, b)
        if v:
            print(f" {a}-{b} {len(v)}/{percentile(v,95)}", end="")
    print()
    if "operations" in audit:
        ops = audit["operations"]
        adds = {e["permit"]: e for e in ops if e["op"] == "add"}
        for r in records.values():
            add = adds[r["permit"]]
            r.update(ready=add["ready"], begin=add["begin"], registered=add["end"])
        keys = ("dispatch", "slot", "ready", "begin", "registered", "start")
        print("  pre-entry permit us", keys, partition(records, keys))
        waits = interval(ops, "ready", "begin")
        print("  registry wait n/p95/sum", len(waits), percentile(waits, 95), sum(waits),
              "command overlaps", sum(op["op"] == "command" and
                  any(ops[k-1]["op"] == "command" for k in op["peers"]) for op in ops))


def failure(data, op, code, guarded=True):
    record = verify.loss(data, data["case"])
    verify.operations(data, rows(data), guarded=guarded)
    audit = data["audit"]
    bad, = [e for e in audit["operations"] if e["error"] == "ValueError"]
    check(bad["op"] == op and bad["code"] == code and data["removed"] is True
          and bad["failed_us"] <= audit["halt"]["us"] <= bad["end"]
          and audit["live_after_join"] == 0, "invalid first failure")
    if op == "add":
        check(bad["git"] == ["commondir"] and any(audit["operations"][k-1]["op"] == "add"
              for k in bad["at_failure"]), "missing overlap")
    print("failure", bad, record["stages"], "verified repairs", record["repairs"])


def controls(folder):
    for op in ("add", "remove"):
        for mode in ("serial", "unlocked", "guarded"):
            x = read(folder/f"{mode}-{op}.json.gz")
            start, end = x["window"]
            events = x["audit"]["operations"]
            probe = events[1 if op == "add" else 2]
            check(x["removed"] and probe["op"] == op and x["planned"] == 4, "control")
            if mode == "unlocked":
                check(probe["code"] == 128 and probe["git"] == ["commondir"]
                      and start <= probe["begin"] <= x["halt"]["us"] <= end
                      and events[-1] == probe, "missing injected error")
            else:
                check(len(events) == 4 and all(e["code"] == 0 for e in events) and x["clear"]
                      and not x["halt"] and end <= probe["begin"], "unsafe registry")
                if mode == "guarded":
                    check(start <= probe["ready"] <= end, "operation never waited")
            print("marker", op, mode, probe["code"], len(events), "of", x["planned"])
    for op, code in [("command", 7), ("result", None)]:
        failure(read(folder/f"{op}.json.gz"), op, code)


def main():
    for line in (ROOT/"SHA256SUMS").read_text().splitlines():
        sha, name = line.split("  ")
        check(digest((ROOT/name).read_bytes()) == sha, name)
    old, complete = verify.verify(OLD)
    check(old["protocol"] == verify.PAIRED and old["state"] == "arm-stop", "wrong parent")
    print("Timings in microseconds")
    describe(*complete[4])
    compare_archive(complete)
    stopped = read(OLD/"cell-10.json.gz")
    for r in rows(stopped).values():
        if r["permit"] in (475, 476):
            print("old", r["permit"], r["kind"], r["id"], r["slot"], r["exit"],
                  r["cleanup"], stopped["audit"]["halt"]["us"], r["release"])
    controls(ROOT/"controls")
    controls(ROOT/"controls/recheck")
    first = ROOT/"exploration"
    for name in ("serial", "overlap"):
        x = read(first/f"{name}.json.gz")
        check(x["removed"] and x["clear"] and len(x["log"]) == x["planned"]
              and all(e["code"] == 0 for e in x["log"]), "initial registry check")
        print(name, x["planned"], "operations, overlapped at launch", sum(bool(e["active"]) for e in x["log"]))
    for name, count in (("cold", 1), ("prefix", 3)):
        plan = json.loads((first/f"{name}-plan.json").read_bytes())["plan"]
        print(name, count, "of", len(plan), "planned")
        for i in range(1, count+1):
            d = read(first/f"{name}-sample-{i}.json.gz")
            check([d["case"], d["variant"]] == plan[i-1], "exploratory order")
            if i == 3:
                failure(d, "add", 128, guarded=False)
            else:
                verify.check_paired(d, d["case"], verify.source(), owners=True)
    for name in ("warnings", "anonymous", "identified", "classified"):
        d = read(first/f"{name}.json.gz")
        verify.check_paired(d, d["case"], verify.source(), owners=True)
    folder = ROOT/"matrix"
    verify.exported(folder)
    plan = json.loads((folder/"plan.json").read_bytes())
    check(plan["binary"] == old["daemon"] and plan["sdk"] == old["installed"]
          and len(plan["plan"]) == 9, "build mismatch")
    for i, (case, variant) in enumerate(plan["plan"], 1):
        data = read(folder/f"sample-{i}.json.gz")
        check(case[1:] == [128, 1, 4] and data["installed"] == plan["sdk"]
              and data["variant"] == variant, "sample mismatch")
        records = verify.check_paired(data, case, verify.source(), owners=True)
        describe(data, records)


if __name__ == "__main__":
    main()
