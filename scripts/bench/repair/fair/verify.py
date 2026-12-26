"""Recompute a v2 series without running a workload or importing the scheduler."""
import argparse
import gzip
import json
import math
from pathlib import Path
import sys

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE.parent))
from audit import (ARMS, COLUMNS, FIXTURE, METRICS, PROTOCOL, check, collect, delays,
                   describe, digest, exports, manifest, percentile, source, validate, values)

FIELDS = COLUMNS + "source dispatch slot exit suspend cleanup release".split()
SIGNATURE = "78bd0fb93fde642688b745d46a545353eea62601c33e1303dc14c5de8e9f8a0b"
V1 = HERE.parents[3] / "docs/repair-replay"


def verify_sources():
    raw = PROTOCOL.encode() + b"".join((HERE / f).read_bytes() for f in
        ("PROTOCOL.md", "trial.py", "series.py", "payload.py"))
    raw += (HERE.parents[3] / "sdk/python/src/hocket/admission.py").read_bytes()
    check(digest(raw) == SIGNATURE, "changed v2 protocol")
    return source()


def occupancy(intervals):
    count = peak = 0
    events = [(a, 1) for a, b in intervals] + [(b, -1) for a, b in intervals]
    for _, delta in sorted(events):
        count += delta
        peak = max(peak, count)
        check(count >= 0, "reversed interval")
    return peak


def validate_fair(data, seed, arm, launcher, n, durations, python):
    expected = dict(arm=arm, launcher=launcher, seed=seed, n=n, commit=FIXTURE,
                    protocol=SIGNATURE, keys=FIELDS, sample_keys=METRICS, removed=True,
                    exports=2*n, failures=0, retries=0, residual=0, leases_left=0, python=python)
    meta = {k: v for k, v in data.items() if k not in ("rows", "samples", "health")}
    check(json.dumps(meta, sort_keys=True) == json.dumps(expected, sort_keys=True), "header")
    schedule = ([i * 100_000 for i in range(41)] + list(range(4_250_000, 34_000_001, 250_000))
                if n == 1024 else [40_000*i for i in range(21)])
    waits = delays(durations, n, seed)
    stages = {"read": {}, "fix": {}, "git": {}}
    batch, periodic = {104: ("b", "a"), 105: ("a", "a")}.get(seed, ("a", "b"))
    previous, permits, lanes = 0, [], {}
    check(len(data["rows"]) == 2*n + len(schedule), "incomplete run")
    for pos, raw in enumerate(data["rows"]):
        check(len(raw) == len(FIELDS), "stage width")
        row = dict(zip(FIELDS, raw))
        kind, i = row["kind"], row["id"]
        group = "git" if kind == "digest" else kind
        check(group in stages and type(i) is int and 0 <= i < (len(schedule) if group == "git" else n)
              and i not in stages[group], "stage id")
        if pos <= n:
            check((kind, i) == (("read", pos) if pos < n else ("git", 0)), "initial backlog")
        check(row["source"] == (periodic if group == "git" else batch), "producer mismatch")
        check(row["ok"] is True and all(type(row[k]) is int for k in
              "due submit dispatch send ack start exit done release".split()), "missing outcome")
        check(0 <= row["due"] <= row["submit"] <= row["dispatch"] <= row["send"] <= row["ack"]
              <= row["done"] <= 600_000_000 and previous <= row["submit"], "admission clocks")
        previous = row["submit"]
        check(row["send"] <= row["start"] <= row["exit"] <= row["done"]
              and row["exit"] <= row["release"], "command clocks")
        if arm != "hocket":
            check(row["send"] == row["ack"] == row["dispatch"] <= row["slot"] <= row["start"]
                  and row["exit"] <= row["cleanup"] <= row["done"], "Python slot or cleanup")
        else:
            if row["slot"] is not None:
                check(row["ack"] <= row["slot"] <= row["done"], "SSE slot")
            if kind != "read":
                check(row["cleanup"] is None, "unexpected SSE observation")
        if kind == "read":
            check(row["due"] == 0 and row["delay_ms"] == waits[i]
                  and row["exit"] <= row["on"] <= row["off"] <= row["done"], "timer or replay")
            if row["cleanup"] is not None:
                check(row["off"] <= row["cleanup"] <= row["done"], "read cleanup")
            if arm != "fixed":
                check(row["exit"] <= row["suspend"] <= row["release"] <= row["on"],
                      "suspension or permit release")
            else:
                check(row["suspend"] is None, "fixed suspension")
        else:
            check(all(row[k] is None for k in ("on", "off", "delay_ms", "suspend"))
                  and row["done"] <= row["release"], "unexpected suspension or early release")
        if group == "git":
            control = seed in (104, 105) and i % 2
            check(kind == ("digest" if control else "git") and i == len(stages["git"])
                  and row["due"] == schedule[i], "schedule")
        if kind == "fix":
            read = stages["read"][i]
            check(row["due"] == read["done"] and type(row["export"]) is int
                  and row["export"] == i % 2, "dependency or artifact")
            if arm == "fixed":
                check(row["release"] <= read["release"], "fixed inline permit")
        else:
            check(row["export"] is None, "spurious export")
        if not (arm == "fixed" and kind == "fix"):
            permits.append((row["dispatch"], row["release"]))
            lane = row["source"], kind == "fix"
            check(lanes.get(lane, 0) <= row["dispatch"], "per-lane FIFO")
            lanes[lane] = row["dispatch"]
        stages[group][i] = row
    check(occupancy(permits) <= 2, "window overflow")
    check([len(stages[k]) for k in ("read", "fix", "git")] == [n, n, len(schedule)],
          "incomplete scheduled work")
    check(stages["git"][0]["submit"] <= min(a for a, _ in permits), "premature dispatch")
    if arm == "hocket":
        posts = sorted((r["send"], r["ack"]) for g in stages.values() for r in g.values())
        check(all(a[1] <= b[0] for a, b in zip(posts, posts[1:])), "overlapping posts")
    last = -1
    check(data["samples"] and data["health"], "missing samples")
    for sample in data["samples"]:
        check(len(sample) == len(METRICS) and all(type(v) is int and v >= 0 for v in sample),
              "sample width or type")
        t, pending, active, queued, cpu, io, streams, waiters, rss = sample
        check(last < t <= 600_000_000 and queued <= active <= len(data["rows"])
              and pending <= len(data["rows"]) and max(cpu, io) <= 2
              and streams <= (2 if arm == "fixed" else 16) and waiters <= n
              and 0 < rss < 524288, "resource limits")
        last = t
    last = -1
    for t, one, five, fifteen, free in data["health"]:
        check(last < t <= 600_000_000 and all(math.isfinite(v) and v >= 0
              for v in (one, five, fifteen)) and free > 4*1024**3, "health")
        last = t
    result = describe(stages, data["samples"])
    result.update(health=data["health"], permits=[occupancy(permits)])
    return result


def aggregate(runs, seeds):
    for s in seeds:
        length = min(len(runs[a, s]["busy"]) for a in ARMS)
        for a in ARMS:
            runs[a, s]["common"] = runs[a, s]["busy"][:length]
    for a in ARMS:
        group = [runs[a, s] for s in seeds]
        runs[a, "pool"] = {k: [x for r in group for x in r[k]] for k in group[0]}


def series(folder):
    check(not (folder / "incomplete.json").exists(), "partial evidence")
    meta = json.loads((folder / "series.json").read_bytes())
    check(meta["protocol"] == SIGNATURE and type(meta["full"]) is bool, "invalid series")
    check(len(meta["daemon"]) == 64 and int(meta["daemon"], 16) > 0, "daemon fingerprint")
    full, versions = meta["full"], meta["versions"]
    check(list(versions) in (["base"], ["base", "modern"]), "driver candidates")
    durations = verify_sources()
    exports(folder)
    small = 48 if full else 16
    used, warm, controls, anchors, runs = [], {}, {}, {}, {}

    def one(seed, arm, candidate, n, anchor=False):
        label, launcher = candidate.split("-")
        name = ("fifo-" if anchor else "") + f"{seed}-{arm}-{candidate}"
        used.append(name)
        data = json.loads(gzip.decompress((folder / (name + ".json.gz")).read_bytes()))
        try:
            if anchor:
                stages = validate(data, seed, arm, launcher, n, durations)
                return describe(stages, data["samples"])
            return validate_fair(data, seed, arm, launcher, n, durations, versions[label])
        except (KeyError, TypeError, ValueError) as exc:
            raise ValueError(f"{name}: {exc}") from exc

    candidates = [f"{label}-{launcher}" for label in versions for launcher in ("thread", "native")]
    for seed, order in ((101, candidates), (102, candidates[::-1])):
        for candidate in order:
            warm[candidate, seed] = one(seed, "async", candidate, small)

    def score(candidate):
        pair = [warm[candidate, s] for s in (101, 102)]
        return (sum(percentile(values(r["timed"], "done", "due"), 95) for r in pair),
                sum(r["batch"][0] for r in pair))

    selected = min(candidates, key=score)
    check(selected == meta["selected"], "warm score")
    config = {"async": selected, "fixed": selected, "hocket": selected.split("-")[0]+"-daemon"}
    for arm in ("fixed", "hocket"):
        warm[arm, 103] = one(103, arm, config[arm], small)
    for seed, order in ((104, ARMS), (105, ("async", "hocket", "fixed"))):
        for arm in order:
            controls[arm, seed] = one(seed, arm, config[arm], small)
    seeds = [1, 2, 3] if full else [1]
    for s in seeds:
        for arm in ARMS[s-1:] + ARMS[:s-1]:
            if s == 2:
                prior = "base-daemon" if arm == "hocket" else "base-thread"
                anchors[arm] = one(s, arm, prior, 1024, True)
            runs[arm, s] = one(s, arm, config[arm], 1024 if full else 16)
    aggregate(runs, seeds)
    check(used == [info["name"] for info in meta["order"]], "run order")
    last = 0
    for info in meta["order"]:
        check(last <= info["start"] <= info["end"], "overlap between arms")
        last = info["end"]
    check({f.name for f in folder.glob("*.json.gz")} == {f"{x}.json.gz" for x in used},
          "mixed series")
    return meta, warm, controls, anchors, runs


def partial(path):
    data = json.loads(path.read_bytes())
    if set(data) == {"arm", "seed", "rows", "samples"}:
        # Only full round 2 uses v1's four-field failure format in this series.
        if data["seed"] != 2 or data["arm"] not in ARMS:
            return "Rejected unknown FIFO partial record. Scheduled counts unavailable."
        n = 1024
        planned = [100000*i for i in range(41)] + list(range(4250000, 34000001, 250000))
        error = f"v1 FIFO {data['arm']} anchor 2 (plan inferred, original error unrecorded)"
    elif all(k in data for k in ("planned", "n", "rows", "error")):
        planned, n, error = data["planned"], int(data["n"]), data["error"]
    else:
        return "Rejected unrecognized partial record. Scheduled counts unavailable."
    probes, repairs = {}, set()
    for row in data["rows"]:
        kind, i = row["kind"], row["id"]
        if kind in ("git", "digest"):
            if type(i) is not int or not 0 <= i < len(planned) or i in probes:
                return "Rejected inconsistent probe IDs in partial record."
            probes[i] = row
        elif kind == "fix" and row.get("ok") is True and type(row.get("done")) is int:
            if i in repairs or not 0 <= i < n:
                return "Rejected inconsistent repair IDs in partial record."
            repairs.add(i)
    ok = {i: r for i, r in probes.items() if r.get("ok") is True and
          type(r.get("done")) is int and r["done"] >= planned[i]}
    times = [ok[i]["done"] - due if i in ok else math.inf for i, due in enumerate(planned)]
    return (f"Rejected {error}, including N+1: {sum(t < 1e6 for t in times)}/{len(times)} "
            f"under 1 s, p95={percentile(times,95)} us, {len(planned)-len(probes)} unsent, "
            f"{len(probes)-len(ok)} unsuccessful or pending, {n-len(repairs)}/{n} repairs incomplete, "
            f"{len(ok)} checks and {len(repairs)} repairs recorded successful")


def passed(r):
    return len(r["busy"]) >= 100 and percentile(values(r["busy"], "done", "due"), 95) < 1e6


def main():
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("folder", type=Path)
    mode = p.add_mutually_exclusive_group()
    mode.add_argument("--write", action="store_true")
    mode.add_argument("--check", action="store_true")
    args = p.parse_args()
    folder = args.folder
    if (folder / "incomplete.json").exists():
        raise SystemExit(partial(folder / "incomplete.json"))
    meta, warm, controls, anchors, runs = series(folder)
    print("Verified", len(meta["order"]), "trials. Selected", meta["selected"])
    if not meta["full"]:
        check(not args.check, "use --check on full publications only")
        print("Smoke only")
        return
    for (arm, s), r in runs.items():
        p95 = percentile(values(r["busy"], "done", "due"), 95)
        print(arm, s, len(r["busy"]), p95, "us", "pass" if passed(r) else "miss")
    if args.write or args.check:
        from tables import render
        old = collect(V1)[2]
        outputs = render(meta, warm, controls, anchors, runs, old)
        outputs["SHA256SUMS"] = manifest(folder) + digest((folder / "series.json").read_bytes()) + "  series.json\n"
        for name, content in outputs.items():
            if args.write:
                (folder / name).write_text(content)
            else:
                check((folder / name).read_bytes() == content.encode(), f"{name} differs")


if __name__ == "__main__":
    main()
