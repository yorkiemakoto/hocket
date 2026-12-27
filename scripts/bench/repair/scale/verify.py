"""Offline verifier. Reconstruct plans, rows and decisions without importing any runner."""
import argparse
import gzip
import json
import math
import sys
from collections import defaultdict
from functools import lru_cache
from pathlib import Path

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE.parent))
from audit import COLUMNS, FIXTURE, METRICS, PROTOCOL, check, digest, exports, manifest, percentile, source

V3 = "bff5b9ee0f7851e67443ccef33a917dbeec387c3c2b32cd7bd80017ee43ca470"
EXTRA = "b6d08066eb2398091f17d3223cda066d2757d5177866f358e4f748259233f93c"
REMEDY = "224ae4befe6e74c7c93e8ec37da5dd53214969abf5938ae165c70869b8ac8b6b"
EXTENSION = "2a3ddafd3739c3fb643f15aa5d7f2d167f80b9d747043cbd57da24bc2619a063"
FIELDS = COLUMNS + "source dispatch slot exit suspend cleanup release submitted_no permit_no".split()
ARMS = ("async", "hocket", "fixed")
END = {16: 1, 128: 8, 2048: 64, 4096: 128, 10000: 320}
WATCH = {16: 60, 128: 120, 2048: 650, 4096: 500, 10000: 900}


def verify_sources(supplement=False, remedy=False):
    sdk = HERE.parents[3] / "sdk/python/src/hocket"
    previous = PROTOCOL.encode() + b"".join((HERE.parent / "fair" / name).read_bytes()
        for name in ("PROTOCOL.md", "trial.py", "series.py", "payload.py"))
    prior = digest(previous + (sdk / "admission.py").read_bytes())
    current = prior.encode() + (sdk / "batches.py").read_bytes()
    current += b"".join((HERE / f).read_bytes() for f in ("PROTOCOL.md", "workload.py", "series.py"))
    check(digest(current) == V3, "v3 code or protocol changed")
    if supplement:
        check(digest(V3.encode() + (HERE/"MAPPING.md").read_bytes()
                     + (HERE/"mapping.py").read_bytes()) == EXTRA, "supplement changed")
    if remedy:
        files = ("REMEDY.md", "remedy.py", "calls.py")
        check(digest(V3.encode()+b"".join((HERE/f).read_bytes() for f in files)) == REMEDY,
              "contention experiment changed")


@lru_cache(maxsize=3)
def waits(seed):
    raw = source()
    values = []
    for block in range(4):
        key = 81000 + seed*100 + block
        ids = sorted(range(3072), key=lambda i: digest(f"warm-{key}/{i}".encode()))
        values.extend(raw[i] for i in ids)
    return values


def schedule(n, seed, width):
    times = ([i*40000 for i in range(13)] if n == 16 else
             [i*100000 for i in range(41)] + list(range(4250000, END[n]*1000000+1, 250000)))
    events = [("git", i, t) for i, t in enumerate(times)]
    for j, due in enumerate(times[4::4]):
        events.append(("digest", j, due + (20000 if n == 16 else 50000)))
    return {(k, i): (t, f"dev{(i+seed)%width}") for k, i, t in sorted(events, key=lambda e: e[2])}


def matrix(through, supplement, remedy=False):
    if remedy:
        return [[a, 128, 0, "calls", w] for w, order in
                ((4, ("hocket", "fixed", "async")), (16, ("fixed", "async", "hocket"))) for a in order]
    if supplement:
        rules = [("direct", "ab"), ("source", "ab"), ("source", "ba"), ("source", "aa"),
                 ("batch", "aa"), ("batch", "ba"), ("batch", "ab")]
        return [[ARMS[(i+j)%3], 128, 0, p, 2, key] for i, (p, key) in enumerate(rules)
                for j in range(3)]
    if through == 16:
        return [[a, 16, 0, p, 4] for p in ("source", "direct", "batch") for a in ARMS]
    cases = [[ARMS[(i+j)%3], 128, 0, p, w] for i, (p, w) in enumerate(
        [("source", 1), ("source", 4), ("direct", 4), ("batch", 1), ("batch", 4), ("batch", 16)])
        for j in range(3)]
    cases.extend([[arm, 2048, 1, p, 1] for arm, p in
                  [("async", "source"), ("hocket", "source"), ("hocket", "batch"), ("async", "batch")]])
    for n in (2048, 4096, 10000):
        if n <= through:
            a, b = ("hocket", "async") if n == 4096 else ("async", "hocket")
            cases.extend([[arm, n, s, "batch", 4] for arm, s in
                          [(a, 1), (b, 1), ("fixed", 1), (b, 2), (a, 2)]])
    return cases


def filename(case):
    arm, n, seed, policy, width, *mapping = case
    return "-".join(map(str, [n, seed, policy, width, arm, *mapping]))+".json.gz"


def resources(data, count, interrupted):
    arm, n = data["arm"], data["n"]
    last = -1
    check(data["samples"] and data["health"] and data["sample_keys"] == METRICS, "missing telemetry")
    for sample in data["samples"]:
        check(all(type(i) is int and i >= 0 for i in sample), "sample value")
        t, waiting, active, queued, cpu, io, streams, waiters, rss = sample
        check(last < t <= WATCH[n]*1e6 and waiting <= count and queued <= active <= count
              and cpu <= 2 and io <= 2 and streams <= (2 if arm == "fixed" else 16)
              and waiters <= n and 0 < rss < 512*1024, "resource guard")
        last = t
    last, high = -1, 0
    for pos, (t, one, five, fifteen, free) in enumerate(data["health"]):
        high = high+1 if one > 18 else 0
        check(last < t <= WATCH[n]*1e6 and min(one, five, fifteen) >= 0
              and (high < 30 or (interrupted and pos == len(data["health"])-1))
              and free > 8*1024**3, "host guard")
        last = t
    if interrupted:
        check(high == 30, "expected 30 consecutive load readings above 18")


def validate(data, case, interrupted=False):
    arm, n, seed, policy, width, *mapping = case
    plan = schedule(n, seed, width)
    cutoff = (END[n]+15)*1000000 if arm == "fixed" and n > 2048 else None
    censored = cutoff is not None
    expected = "censored" if censored else "complete"
    if interrupted:
        check(data["error"] == "host pressure" and not censored, "unknown stop")
        expected = "ValueError"
    check([data[k] for k in ("arm", "n", "seed", "policy", "width")] == case[:5]
          and data["protocol"] == V3 and data["fixture"] == FIXTURE
          and data["launcher"] == ("daemon" if arm == "hocket" else "native")
          and data["keys"] == FIELDS and data["removed"] is True
          and data["leases_left"] == (None if interrupted else 0) and data["outcome"] == expected
          and data["cutoff_us"] == cutoff, "header or outcome")
    if mapping:
        check(data["mapping"] == mapping[0] and data["supplement"] == EXTRA, "mapping mismatch")
    if policy == "calls":
        check(data["remedy"] == REMEDY, "remedy mismatch")
    resources(data, len(data["rows"]), interrupted)
    records, tickets, checks = {}, [], []
    last = 0
    for pos, raw in enumerate(data["rows"], 1):
        check(len(raw) == len(FIELDS), "stage width")
        r = dict(zip(FIELDS, raw))
        kind, i = key = r["kind"], r["id"]
        check(type(i) is int and key not in records and r["submitted_no"] == pos
              and r["submit"] >= last and 0 <= r["due"] <= r["submit"], "receipt order")
        last = r["submit"]
        if pos <= n+1:
            check(key == (("read", pos-1) if pos <= n else ("git", 0)), "initial order")
        if kind in ("read", "fix"):
            check(0 <= i < n and r["source"] == f"dev{(i*width//n+seed)%width}", "owner")
            if kind == "read":
                check(r["due"] == 0, "read due")
            else:
                check(r["due"] == records["read", i]["done"], "fix dependency")
                if r["done"] is not None:
                    check(type(r["export"]) is int and r["export"] == i%2, "fix result")
        else:
            check(key in plan and (r["due"], r["source"]) == plan[key], "ad hoc plan")
            checks.append(key)
        records[key] = r
        if r["done"] is None:
            if interrupted:
                check(kind in ("read", "fix") and r["ok"] is None and r["export"] is None,
                      "interrupted stage marked successful")
                if r["permit_no"] is not None:
                    check(r["submit"] <= r["dispatch"] <= r["release"], "interrupted ticket")
                    tickets.append(r)
                else:
                    check(r["dispatch"] is None, "missing dispatch number")
                continue
            check(censored and kind != "fix" and all(r[k] is None for k in FIELDS
                  if k not in ("kind", "id", "due", "submit", "source", "submitted_no")),
                  "unexpected incomplete work")
            continue
        check(r["ok"] is True and r["submit"] <= r["dispatch"] <= r["send"] <= r["ack"] <= r["done"]
              <= WATCH[n]*1e6 and r["send"] <= r["start"] <= r["exit"] <= r["done"]
              and r["exit"] <= r["release"], "unsuccessful command or invalid clock")
        if arm != "hocket":
            check(r["dispatch"] == r["ack"] <= r["slot"] <= r["start"]
                  and r["exit"] <= r["cleanup"] <= r["done"], "local permit")
        else:
            check(r["slot"] is None or r["ack"] <= r["slot"] <= r["done"], "SSE slot")
        if kind == "read":
            check(r["delay_ms"] == waits(seed)[i] and r["exit"] <= r["on"] <= r["off"] <= r["done"]
                  and (r["cleanup"] is None or r["off"] <= r["cleanup"] <= r["done"]), "replay")
            if arm == "fixed":
                check(r["suspend"] is None and r["done"] <= r["release"], "fixed suspension")
            else:
                check(r["exit"] <= r["suspend"] <= r["release"] <= r["on"], "suspension")
        else:
            check(all(r[k] is None for k in ("on", "off", "suspend", "delay_ms"))
                  and r["done"] <= r["release"], "unexpected wait")
        check(kind == "fix" or r["export"] is None, "unexpected export")
        if arm == "fixed" and kind == "fix":
            check(r["permit_no"] is None and r["release"] <= records["read", i]["release"],
                  "inline permit")
        else:
            check(type(r["permit_no"]) is int, "missing ordinal")
            if censored:
                check(r["dispatch"] < cutoff, "new permit after cutoff")
            tickets.append(r)
    check(checks == list(plan), "lost, reordered or unsent check")
    completed = {i for (kind, i), r in records.items() if kind == "read" and r["done"] is not None}
    correct = sum(k == "fix" and r["ok"] is True for (k, _), r in records.items())
    check(completed == {i for kind, i in records if kind == "fix"} and correct == data["correct"]
          and len(records) == n+len(plan)+len(completed)
          and data["pending"] == sum(r["dispatch"] is None for r in records.values()), "coverage")
    if interrupted:
        check(correct < n, "host stop lacks pending repairs")
    elif censored:
        check(0 < len(completed) < n and max(r["done"] or 0 for r in records.values()) >= cutoff,
              "censored window")
    else:
        check(len(completed) == n and not data["pending"], "missing repairs")
    verify_dispatch(tickets, records, arm, policy, mapping, width, n)
    return records


def verify_dispatch(tickets, records, arm, policy, mapping, width, n):
    tickets.sort(key=lambda r: r["permit_no"])
    check(records["git", 0]["submit"] <= tickets[0]["dispatch"], "early dispatch")
    occupied, lanes = [], defaultdict(list)
    seen_reads = defaultdict(int)
    last_bulk, last_turn = {}, defaultdict(int)
    for number, r in enumerate(tickets, 1):
        check(r["permit_no"] == number and (number == 1 or
              tickets[number-2]["dispatch"] <= r["dispatch"]), "dispatch ordinal")
        if arm == "hocket" and number > 1:
            check(tickets[number-2]["ack"] <= r["send"], "overlapping POSTs")
        if policy != "direct":
            occupied = [t for t in occupied if t > r["dispatch"]]
            occupied.append(r["release"])
            check(len(occupied) <= 2, "admission overflow")
        label = r["source"]
        mapped = mapping[0][int(label[3:])] if mapping else label
        if policy == "direct":
            lane = "*"
        elif policy == "source":
            lane = mapped, r["kind"] == "fix"
        else:
            lane = (mapped, "bulk", label) if r["kind"] == "read" else (mapped, r["kind"] == "fix")
        lanes[lane].append(r["submitted_no"])
        if r["kind"] == "read":
            seen_reads[mapped] += 1
        if policy == "source" and r["kind"] in ("git", "digest"):
            size = n if mapping == ["aa"] else n//width
            check(seen_reads[mapped] == size, "fresh item overtook source backlog")
        if policy == "batch" and r["kind"] != "fix":
            # Each bulk tail rejoins its key's ring when the preceding
            # item leaves. Single-item calls join on receipt. Check the
            # observed turn order without importing the SDK scheduler.
            entered = r["submit"]
            if r["kind"] == "read":
                entered = last_bulk.get(label, entered)
                last_bulk[label] = r["dispatch"]
            check(last_turn[mapped] <= entered, "overtaken call in batch ring")
            last_turn[mapped] = entered
    check(all(seq == sorted(seq) for seq in lanes.values()), "FIFO violation within a lane")


def stopped(data):
    plan = schedule(data["n"], data["seed"], data["width"])
    rows = [dict(zip(data["keys"], row)) for row in data["rows"]]
    records = {(r.get("kind"), r.get("id")): r for r in rows}
    def success(r):
        return r.get("ok") is True and type(r.get("done")) is int

    def checks(kind):
        scheduled, unsent, missing = [], 0, 0
        for key, (due, _) in plan.items():
            if key[0] != kind:
                continue
            r = records.get(key, {})
            unsent += r.get("submit") is None
            missing += r.get("done") is None
            scheduled.append(r["done"]-due if success(r) and r["done"] >= due else math.inf)
        failed = scheduled.count(math.inf)
        return (f"{sum(t<1e6 for t in scheduled)}/{len(scheduled)} under 1s, "
                f"p95 {percentile(scheduled,95)} us, {unsent} unsent, "
                f"{failed-unsent} submitted without success, {missing} missing done")

    n = data["n"]
    reads = [records.get(("read", i), {}) for i in range(n)]
    fixes = [records.get(("fix", i), {}) for i in range(n)]
    correct = sum(map(success, fixes))
    fields = "submit dispatch send ack slot start exit suspend on off cleanup done release".split()
    events = [(r[k], k) for r in rows for k in fields if type(r.get(k)) is int]
    events.extend((x[0], k) for k in ("samples", "health") for x in data.get(k, []) if x)
    stamp = "%d us (%s)" % max(events) if events else "unknown"
    latest = max((r["done"] for r in rows if success(r)), default="unknown")
    state = "Censored" if data["outcome"] == "censored" else (
        f"Rejected {data['outcome']} ({data.get('error', 'cause unknown')})")
    return (f"{state}, Git including N+1 {checks('git')}. Digest {checks('digest')}. "
            f"Repairs {correct}/{n}, {n-correct} incomplete repairs, "
            f"{sum(r.get('start') is None for r in reads)} without first entry, "
            f"{sum(r.get('dispatch') is None for r in reads)} without first dispatch, "
            f"{sum(not r for r in fixes)} missing fix rows, "
            f"{sum(r.get('done') is None for r in fixes)} missing fix completion. "
            f"Last success (us) {latest}, latest observation {stamp}, "
            "exact stop and outstanding final waits unknown.")


def long_waits(data):
    rows = [dict(zip(data["keys"], raw)) for raw in data["rows"]]
    reads = [r for r in rows if r["kind"] == "read"]
    return tuple(sum(r["start"]-r[key] > 480000000 for r in reads)
                 for key in ("due", "submit"))


def verify(folder, prior=None):
    meta = json.loads((folder/"series.json").read_bytes())
    remedy = meta["protocol"] == REMEDY
    supplement = "through" not in meta and not remedy
    verify_sources(supplement, remedy)
    check(meta["protocol"] == (EXTRA if supplement else REMEDY if remedy else V3)
          and len(meta["daemon"]) == 64, "fingerprint")
    cases = matrix(meta.get("through"), supplement, remedy)
    extension = (folder/"extension.json").exists()
    if extension:
        context = json.loads((folder/"extension.json").read_bytes())
        original = prior or HERE.parents[3]/"docs/repair-scale"
        check(context["prior_sha256"] == digest((original/"series.json").read_bytes())
              and context["protocol"] == EXTENSION
              and digest(V3.encode() + (HERE/"EXTENSION.md").read_bytes()
                         + (HERE/"extension.py").read_bytes()) == EXTENSION
              and len(context["initial_load"]) >= 3 and max(context["initial_load"][-3:]) <= 6,
              "extension eligibility or inputs")
        check(not (original/"extension.json").exists(), "nested extension")
        old, earlier = verify(original)
        check(all(old[k] == meta[k] for k in ("daemon", "payload", "driver", "cpu", "machine", "kernel"))
              and old["order"][-1]["end"] <= meta["order"][0]["start"], "host or overlap")
        cases = [[a, n, s+2, p, w] for a, n, s, p, w in cases if n >= 4096]
        meta["extension"] = True
    history = meta["order"]
    check(meta["state"] in ("finished", "capacity-stop", "arm-stop", "host-stop"), "series in progress")
    check([h["case"] for h in history] == cases[:len(history)], "registered order")
    check({p.name for p in folder.glob("*.json.gz")} == {filename(x["case"]) for x in history},
          "mixed or missing archives")
    if meta["state"] == "finished":
        check(len(cases) == len(history), "truncated series")
    # A stop can precede creation of any export. Preserve the plan and partial
    # outcomes in diagnostics even when strict validation will reject the run.
    if meta["state"] == "arm-stop" and history:
        last_data = json.loads(gzip.decompress((folder/filename(history[-1]["case"])).read_bytes()))
        print(stopped(last_data), flush=True)
    exports(folder)
    last = 0
    from summarize import summarize
    result = []
    for info in history:
        case = info["case"]
        name = filename(case)
        check(last <= info["start"] <= info["end"] and info["free"] >= 10*1024**3
              and info["load"][0] <= 8, "overlap or host guard")
        last = info["end"]
        data = json.loads(gzip.decompress((folder/name).read_bytes()))
        interrupted = data["outcome"] not in ("complete", "censored")
        if interrupted:
            check(info == history[-1] and meta["state"] == "arm-stop" and
                  data.get("error") == "host pressure", name+" "+stopped(data))
        try:
            records = validate(data, case, interrupted)
        except (TypeError, KeyError, ValueError) as error:
            evidence = stopped(data)+" " if interrupted or data["outcome"] == "censored" else ""
            raise ValueError(f"{name}: {evidence}{error}") from error
        r = summarize(data, records)
        check(info["outcome"] == data["outcome"], "series outcome")
        if "through" in meta:
            check(info["rss_kib"] == r["peaks"][-1] and
                  math.isclose(info["rate"], data["correct"]*1e6/r["elapsed"]), "recorded capacity")
        result.append(r)
    if "through" in meta:
        for lower, upper in ((2048, 4096), (4096, 10000)):
            observed = earlier if extension and lower == 2048 else result
            prev = [r for r in observed if r["n"] == lower and r["width"] == 4 and r["arm"] != "fixed"]
            eligible = len(prev) == 4 and all(r["outcome"] == "complete"
                and r["correct"]*1e6/r["elapsed"] >= 14 and
                r["peaks"][-1]*upper/lower < 450*1024 for r in prev)
            if any(r["n"] == upper for r in result):
                check(eligible, "skipped capacity guard")
            if meta["state"] == "capacity-stop" and len(prev) == 4 and result[-1]["n"] == lower:
                check(not eligible, "early capacity stop")
    check(meta["state"] in ("finished", "capacity-stop") or
          (meta["state"] == "arm-stop" and result[-1]["outcome"] == "rejected"),
          "interrupted or paused series")
    return meta, result


def main():
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("folder", type=Path)
    p.add_argument("--prior", type=Path)
    mode = p.add_mutually_exclusive_group()
    mode.add_argument("--check", action="store_true")
    mode.add_argument("--write", action="store_true")
    args = p.parse_args()
    folder = args.folder
    meta, result = verify(folder, args.prior)
    print(f"Verified {len(result)} trials ({meta['state']})")
    if meta.get("through") == 16:
        print("Smoke only")
        return
    tails = []
    for entry in meta["order"]:
        case = entry["case"]
        if entry["outcome"] == "censored":
            print(stopped(json.loads(gzip.decompress((folder/filename(case)).read_bytes()))))
        if case[0:2] == ["hocket", 10000] and entry["outcome"] == "complete":
            counts = long_waits(json.loads(gzip.decompress((folder/filename(case)).read_bytes())))
            tails.append(counts[0])
            print(f"Seed {case[2]} Hocket first entry >480 s, "
                  f"{counts[0]}/10000 planned, {counts[1]}/10000 from receipt")
    if len(tails) == 2:
        print(f"Two complete Hocket rounds above 480 s: {sum(tails)}/20000 ({sum(tails)/200:.3f}%)")
    from summarize import render
    files = render(meta, result)
    files["SHA256SUMS"] = manifest(folder)+digest((folder/"series.json").read_bytes())+"  series.json\n"
    if meta.get("extension"):
        files["SHA256SUMS"] += digest((folder/"extension.json").read_bytes())+"  extension.json\n"
    for name, data in files.items():
        if args.write:
            (folder/name).write_text(data)
        elif args.check:
            check((folder/name).read_bytes() == data.encode(), name+" differs")
    if meta["state"] == "arm-stop":
        print("Archive verified. Performance series stopped.")
        if not args.check and not args.write:
            raise SystemExit(1)


if __name__ == "__main__":
    main()
