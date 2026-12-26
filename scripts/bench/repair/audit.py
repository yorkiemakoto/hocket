#!/usr/bin/env python3
"""Offline replay verification, independent of the runner and its percentile code."""
import argparse
import difflib
import gzip
import hashlib
import json
from pathlib import Path

HERE = Path(__file__).resolve().parent
COLUMNS = "kind id due submit send ack start done on off delay_ms export ok".split()
METRICS = "us pending active queued cpu io streams stream_queue rss_kib".split()
ARMS = ("fixed", "async", "hocket")
PROTOCOL = "8b66082d0cf590aea01f3990dd22c606c5584096b3d1c0fe664064fff0b59497"
FIXTURE = "e3c4ceb37443ef7e7e76d4eaef21a3246ebc4bc5"


def check(ok, reason):
    if not ok:
        raise ValueError(reason)


def digest(data):
    return hashlib.sha256(data).hexdigest()


def source():
    files = ("run.py", "daemon.py", "worker.py", "protocol.py", "fixture/shipping.py",
             "fixture/oversize.py", "fixture/regression.py")
    check(digest(b"".join((HERE / f).read_bytes() for f in files)) == PROTOCOL,
          "wrong protocol revision")
    raw = (HERE.parents[2] / "docs/deepseek-intervals.jsonl").read_bytes()
    check(digest(raw) == "f3110d6b09478bfb724840d7ceb555f03f544069e127832396138bd0611df6d3",
          "wrong source distribution")
    durations = []
    for record in map(json.loads, raw.splitlines()):
        if (record["arm"], record["n"]) == ("release", 1024):
            for values in record["calls"]:
                call = dict(zip(record["fields"], values))
                durations.append((call["eof_us"] - call["flushed_us"] + 500) // 1000)
    check(len(durations) == 3072, "wrong source count")
    return durations


def delays(durations, n, seed):
    prefix = "repair-v1" if seed < 100 else f"warm-{seed}"
    pairs = sorted((digest(f"{prefix}/{i}".encode()), t) for i, t in enumerate(durations))
    offset = 0 if seed >= 100 else (seed - 1) * n
    return [t for _, t in pairs[offset:offset+n]]


def exports(folder):
    for i, (name, old, new) in enumerate([("shipping", " > ", " >= "),
                                          ("oversize", " >= ", " > ")]):
        path = name + ".py"
        data = (HERE / "fixture" / path).read_text()
        after = data.replace(old, new)
        diff = "".join(difflib.unified_diff(data.splitlines(True), after.splitlines(True),
                                            "a/" + path, "b/" + path))
        check((folder / f"{i}.patch").read_text() == diff, "incorrect patch")
        check(json.loads((folder / f"{i}.report").read_bytes()) ==
              {"module": name, "passed": 3, "failed": 0}, "incorrect test report")


def validate(data, seed, arm, launcher, n, durations):
    expected = dict(arm=arm, launcher=launcher, seed=seed, n=n, commit=FIXTURE,
                    protocol=PROTOCOL, keys=COLUMNS, sample_keys=METRICS, removed=True,
                    exports=2*n, failures=0, retries=0, residual=0, leases_left=0)
    metadata = {k: v for k, v in data.items() if k not in ("rows", "samples")}
    check(json.dumps(metadata, sort_keys=True) == json.dumps(expected, sort_keys=True),
          "header, resources or outcomes")
    schedule = ([i * 100_000 for i in range(41)] + list(range(4_250_000, 34_000_001, 250_000))
                if n == 1024 else [40_000*i for i in range(21)])
    waits = delays(durations, n, seed)
    stages = {"read": {}, "git": {}, "fix": {}}
    previous = 0
    for pos, values in enumerate(data["rows"]):
        check(len(values) == len(COLUMNS), "stage width")
        row = dict(zip(COLUMNS, values))
        kind, i = row["kind"], row["id"]
        check(kind in stages and type(i) is int and 0 <= i < (len(schedule) if kind == "git" else n)
              and i not in stages[kind], "duplicate or invalid local ID")
        if pos <= n:
            check((kind, i) == (("read", pos) if pos < n else ("git", 0)), "submission order")
        check(row["ok"] is True and all(type(row[k]) is int for k in COLUMNS[2:8]),
              "unsuccessful or missing stage")
        check(0 <= row["due"] <= row["submit"] <= row["send"] <= row["ack"] <= row["done"]
              <= 600_000_000 and row["send"] <= row["start"] <= row["done"]
              and previous <= row["submit"], "clock order")
        previous = row["submit"]
        if arm != "hocket":
            check(row["ack"] == row["submit"], "unexpected control traffic")
        if kind == "read":
            check(row["due"] == 0 and all(type(row[k]) is int for k in ("on", "off", "delay_ms"))
                  and row["start"] <= row["on"] <= row["off"] <= row["done"]
                  and row["delay_ms"] == waits[i], "replay evidence")
        else:
            check(all(row[k] is None for k in ("on", "off", "delay_ms")), "unexpected wait")
        if kind == "git":
            check(i == len(stages[kind]) and row["due"] == schedule[i], "probe order or arrival")
        if kind == "fix":
            check(row["due"] == stages["read"][i]["done"] and type(row["export"]) is int
                  and row["export"] == i % 2, "repair dependency or export")
        else:
            check(row["export"] is None, "unexpected export")
        stages[kind][i] = row
    check([len(stages[k]) for k in ("read", "fix", "git")] == [n, n, len(schedule)],
          "incomplete run")
    last = -1
    check(data["samples"], "missing resource samples")
    for sample in data["samples"]:
        check(len(sample) == len(METRICS) and all(type(v) is int and v >= 0 for v in sample),
              "sample width or type")
        t, pending, active, queued, cpu, io, streams, waiters, rss = sample
        check(last < t <= 600_000_000 and queued <= active <= len(data["rows"])
              and pending <= len(data["rows"]) and max(cpu, io) <= 2
              and streams <= (2 if arm == "fixed" else 16) and waiters <= n
              and 0 < rss < 524288, "invalid snapshot")
        last = t
    return stages


def percentile(values, p):
    if not values:
        return None
    return sorted(values)[(p * len(values) + 99) // 100 - 1]


def values(rows, end="done", begin="submit"):
    return [r[end] - r[begin] for r in rows]


def describe(stages, samples):
    reads, fixes, git = (stages[k] for k in ("read", "fix", "git"))
    last = max(r["done"] for r in fixes.values())
    timed = list(git.values())[1:]
    busy = [r for r in timed if r["due"] < last]
    return dict(timed=timed, busy=busy, idle=timed[len(busy):], burst=timed[:40], paced=timed[40:],
                first=[git[0]], batch=[max(last, max(r["done"] for r in git.values()))],
                finish=[last], samples=samples, read=list(reads.values()),
                fix=list(fixes.values()),
                long=[fixes[i]["done"] - r["submit"] for i, r in reads.items()])


def collect(folder, smoke=False):
    durations = source()
    exports(folder)
    used = set()

    def one(seed, arm, launcher, n):
        name = f"{seed}-{arm}-{launcher}.json.gz"
        used.add(name)
        data = json.loads(gzip.decompress((folder / name).read_bytes()))
        try:
            stages = validate(data, seed, arm, launcher, n, durations)
        except ValueError as error:
            raise ValueError(f"{name}: {error}") from error
        return describe(stages, data["samples"])

    warm, runs = {}, {}
    for seed, names in [(101, ("native", "thread")), (102, ("thread", "native"))]:
        for name in names:
            warm[seed, name] = one(seed, "async", name, 16 if smoke else 48)

    def score(name):
        sets = [warm[s, name] for s in (101, 102)]
        return (sum(percentile(values(r["timed"]), 95) for r in sets),
                sum(r["batch"][0] for r in sets))

    chosen = min(("native", "thread"), key=score)
    for arm in ("fixed", "hocket"):
        warm[103, arm] = one(103, arm, chosen if arm == "fixed" else "daemon", 16 if smoke else 48)
    for seed in ([1] if smoke else [1, 2, 3]):
        group = [one(seed, a, "daemon" if a == "hocket" else chosen, 16 if smoke else 1024)
                 for a in ARMS]
        common = min(len(r["busy"]) for r in group)
        for arm, run in zip(ARMS, group):
            run["common"] = run["busy"][:common]
            runs[arm, seed] = run
    check(used == {p.name for p in folder.glob("*.json.gz")} and
          not (folder / "incomplete.json").exists(), "mixed or incomplete series")
    if not smoke:
        for arm in ARMS:
            group = [runs[arm, s] for s in (1, 2, 3)]
            runs[arm, "pool"] = {k: [x for r in group for x in r[k]] for k in group[0]}
    return chosen, warm, runs


def manifest(folder):
    files = sorted([*folder.glob("*.json.gz"), *folder.glob("*.report"), *folder.glob("*.patch")])
    return "".join(f"{digest(p.read_bytes())}  {p.name}\n" for p in files)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("folder", type=Path)
    parser.add_argument("--smoke", action="store_true", help="require the small series")
    mode = parser.add_mutually_exclusive_group()
    mode.add_argument("--write", action="store_true", help="write full tables, figures and hashes")
    mode.add_argument("--check", action="store_true", help="compare saved tables, figures and hashes")
    args = parser.parse_args()
    chosen, warm, runs = collect(args.folder, args.smoke)
    print(f"Verified all stages and exports. Selected launcher: {chosen}")
    for (arm, seed), r in runs.items():
        p = percentile(values(r["busy"]), 95)
        result = f"{p/1000:.3f} ms" if p is not None else "n/a"
        status = "smoke" if args.smoke else ("pass" if len(r["busy"]) >= 100 and p < 1e6 else "miss")
        print(f"{arm} {seed}: n={len(r['busy'])} busy Git p95 {result}, {status}")
    if args.check or args.write:
        check(not args.smoke, "publish full series only")
        from report import render
        outputs = render(chosen, warm, runs)
        outputs["SHA256SUMS"] = manifest(args.folder)
        for name, content in outputs.items():
            path = args.folder / name
            if args.write:
                path.write_text(content)
            else:
                check(path.read_bytes() == content.encode(), f"{name} differs")


if __name__ == "__main__":
    main()
