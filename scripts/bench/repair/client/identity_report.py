"""Recompute the identity blocks, preflight and negative controls offline."""
import argparse
import collections
import csv
import gzip
import io
import json
import math
from pathlib import Path
import sys

sys.path.insert(0, str(Path(__file__).resolve().parent))
import identity_plan as plan
from identity_plan import check
import verify
from audit import percentile as rank

FROZEN = "5303880c49eb0a40a028f45f5a4c943d8aa21c2e"
REJECTED = "e9b21ab05a03ab4ddc1a1c97cab4921f60c2baf0"
FIRST_PARSER = "a4efe23dc07238d13e54708b12627e396676b4543e9268332e242cb46a6a88ed"
PAIRS = ("CA", "DB", "AB", "CD")


def unpack(path):
    return json.loads(gzip.decompress(path.read_bytes()))


def receipt_map(data):
    items = [dict(zip(data["keys"], raw)) for raw in data["rows"]]
    return {(r["kind"], r["id"]): r for r in items}


def observe(data, rows):
    if data["case"][0] == "g":
        counts = data["audit"]["fallbacks"]
        check(set(counts) == {"create", "remove", "unknown", "head_reflog"} and
              all(type(v) is int and v >= 0 for v in counts.values()), "warning schema")
        for r in rows.values():
            marks = data["snapshots"][str(r["permit"])]
            check(set(marks) <= {"admitted", "provisioning", "running"}, "unexpected state")
            times = [marks[k] for k in ("admitted", "provisioning", "running") if k in marks]
            check(times == sorted(times) and all(type(t) is int and
                  r["headers"] <= t <= r["terminal"] for t in times), "snapshot order")
            r.update(marks)
    else:
        for event in data["audit"]["operations"]:
            op = event["op"]
            if op in ("add", "remove"):
                r = rows[event["kind"], event["id"]]
                for k in ("ready", "begin", "end"):
                    r[op+"_"+k] = event[k]
        for r in rows.values():
            check(r["slot"] <= r["add_ready"] <= r["add_end"] <= r["start"]
                  and r["exit"] <= r["cleanup"] <= r["remove_ready"] <=
                  r["remove_end"] <= r["done"], "worktree clocks")


def audit(folder, mode, history, rejected=False):
    meta = json.loads((folder/"series.json").read_bytes())
    protocol = plan.inputs()
    if rejected:
        protocol["scripts/bench/repair/client/identity_plan.py"] = FIRST_PARSER
    check(meta["inputs"] == protocol and meta["protocol_commit"] == plan.PROTOCOL
          and meta["driver_commit"] == (REJECTED if rejected else FROZEN)
          and meta["runtime_commit"] == plan.RUNTIME and meta["daemon"] == plan.BINARY
          and meta["driver"] == "3.12.16" and meta["payload"] == "3.9.6"
          and meta["system"] == "Darwin" and meta["cpu"] == 12
          and meta["git"].startswith("git version 2.54."), "input or build mismatch")

    modules = {Path(p).name: sha for p, sha in protocol.items() if p.startswith("sdk/python/src/hocket/")}
    check(modules == meta["installed"]["files"] and meta["runtime_version"] == "hocketd 0.1.0",
          "SDK or daemon version")
    planned = plan.schedule("full" if mode == "plan" else mode)
    check(meta["mode"] == mode and planned == meta["plan"], "registered schedule")
    order = meta["order"]
    if mode == "plan":
        check(not order and meta["state"] == "planned", "dry-run")
    else:
        check((meta["state"] == "finished" and len(order) == len(planned)
               and all(e["outcome"] == "complete" for e in order)) or
              (meta["state"] == "stopped" and 0 < len(order) <= len(planned)
               and all(e["outcome"] == "complete" for e in order[:-1])
               and order[-1]["outcome"] != "complete"), "prefix")
    check({p.name for p in folder.glob("*.json.gz")} ==
          {e["file"] for e in order if "file" in e}, "unexpected cell file")
    result, last = [], 0
    for i, cell in enumerate(planned, 1):
        entry = order[i-1] if i <= len(order) else {"outcome": "untouched"}
        status = entry["outcome"]
        sample = dict(cell=i, **cell, outcome=status, rows={}, data={})
        result.append(sample)
        if status == "untouched":
            continue
        check(entry["index"] == i and entry["arm"] == cell["arm"], "execution order")
        if status == "host-stop" and "file" not in entry:
            check(not plan.healthy(entry["guards"][-1]), "unjustified host stop")
            continue
        if "file" not in entry:
            check(status in ("preflight", "active"), "missing cell")
            continue
        path = folder/entry["file"]
        check(entry["file"] == f"cell-{i:02d}.json.gz" and plan.digest_file(path) == entry["sha256"]
              and plan.healthy(entry["guards"][-1]) and last <= entry["start"] < entry["end"],
              "order, guard or checksum")
        last = entry["end"]
        data = unpack(path)
        sample["data"] = data
        if "missing_report" in data:
            check(status == data["outcome"] != "complete", "missing reply")
            continue
        check(data["installed"] == meta["installed"] and data["case"] == cell["case"]
              and data["arm"] == cell["arm"] and data["injected"] is (mode == "fault"),
              "child mismatch")
        if status == "complete":
            plan.qualify(data, cell, meta["installed"], smoke=mode == "smoke")
            rows = verify.check_paired(data, cell["case"], history, owners=True)
            observe(data, rows)
            verify.exported(folder)
        elif status == "invalid-evidence":
            rows = receipt_map(data)
            if rejected:
                verify.check_paired(data, cell["case"], history, owners=True)
                check(data["audit"]["fallbacks"]["create"] == 32
                      and not data["fallback_permits"]["create"], "wrong rejected precheck")
        else:
            check(status == data["outcome"], "stop mismatch")
            verify.loss(data, cell["case"], history)
            rows = receipt_map(data)
            if "operations" in data["audit"]:
                verify.operations(data, rows)
            if mode == "fault":
                bad, = [e for e in data["audit"]["operations"] if e["error"] == "ValueError"]
                check(bad["op"] == "remove" and bad["git"] == ["commondir"] and bad["code"] == 128
                      and bad["failed_us"] <= data["audit"]["halt"]["us"] <= bad["end"]
                      and data["removed"] and "private-example" not in str(data), "fault evidence")
        sample["rows"] = rows
    return meta, result


def qualification(folder, history, rejected=False, main=None):
    last = 0
    for mode, state, n in (("plan", "planned", 0), ("fault", "stopped", 1),
                           ("smoke", "stopped" if rejected else "finished", 1 if rejected else 4)):
        header, cells = audit(folder/mode, mode, history, rejected)
        if main is None:
            main = header
        check(header["state"] == state and len(header["order"]) == n
              and all(header[k] == main[k] for k in
                      ("daemon", "driver", "installed", "machine", "git", "runtime_version")),
              "wrong preflight")
        if n:
            check(header["order"][0]["start"] >= last, "preflight order")
            last = header["order"][-1]["end"]
        if mode == "fault":
            check(cells[0]["outcome"] == "ValueError", "missing injected remove failure")
    return last


def verify_preflight(root, history, main):
    first = qualification(root/"preflight/first", history, rejected=True, main=main)
    end = qualification(root/"preflight/accepted", history, main=main)
    check(first < end <= main["order"][0]["start"], "qualification must precede load")
    check((root/"preflight/build.txt").read_bytes() ==
          (plan.ROOT/"docs/repair-paired/build.txt").read_bytes(), "runtime build declaration")


def clock(row, origin, endpoint):
    if (row.get(origin) is None or row.get(endpoint) is None or
            (endpoint == "done" and row.get("ok") is not True)):
        return math.inf
    return row[endpoint]-row[origin]


def segment_rows(sample):
    rows = sample["rows"]
    fixes = [r["done"] for r in rows.values() if r["kind"] == "fix" and r["ok"] is True]
    cutoff = max(fixes) if len(fixes) == 1024 and sample["outcome"] == "complete" else math.inf
    for (kind, i), due in verify.plan(1024).items():
        r = dict(rows.get((kind, i), {}), due=due, cell=sample["cell"], id=i, kind=kind)
        if kind == "digest":
            yield "digest", r
        elif i == 0:
            yield "first", r
        else:
            yield "timed", r
            yield "burst" if i <= 40 else "steady", r
            if due < cutoff:
                yield "busy", r


def quantiles(items):
    result = dict(n=len(items), received=sum(r.get("submit") is not None for r in items),
                  late=sum(r.get("submit") is not None and r["submit"]-r["due"] > 10000 for r in items),
                  entered=sum(r.get("start") is not None for r in items),
                  verified=sum(r.get("ok") is True for r in items))
    for a in ("due", "submit"):
        for b in ("start", "done"):
            values = [clock(r, a, b) for r in items]
            for p in (50, 95, 99):
                result[f"{a}_{b}_p{p}_us"] = rank(values, p)
            result[f"{a}_{b}_lt_1s"] = sum(t < 1000000 for t in values)
    return result


def split(records, x, y):
    return [r[y]-r[x] for r in records if r.get(x) is not None and r.get(y) is not None
            and r[y] >= r[x]]


def service(samples, segments):
    # Keep each pair of permits on its own clock before combining cells.
    rows, end = [], 0
    occupied = [0, 0, 0]
    for sample in samples:
        current = list(sample["rows"].values())
        limit = max(r["done"] for r in current)
        for i, (a, b) in enumerate((("dispatch", "start"), ("start", "exit"), ("exit", "release"))):
            occupied[i] += sum(min(limit, r[b])-r[a] for r in current)
        rows.extend(current)
        end += limit
    residual = 2*end - sum(occupied)
    check(min(residual, *occupied) >= 0, "permit budget")
    timing = dict(wall_us=end, pre_entry_us=occupied[0], payload_us=occupied[1],
                  return_us=occupied[2], uncovered_us=residual)
    if samples[0]["arm"] in "AC":
        start = "dispatch send ack provisioning running start"
        finish = "exit terminal closed done"
    else:
        start = "dispatch slot add_ready add_begin add_end start"
        finish = "exit cleanup remove_ready remove_begin remove_end done"
        for action in ("add", "remove"):
            timing[action+"_held_us"] = sum(split(rows, action+"_begin", action+"_end"))
            timing[action+"_wait_us"] = sum(split(rows, action+"_ready", action+"_begin"))
            timing[action+"_permit_wait_us"] = sum(max(0, min(r["release"], r[action+"_begin"])
                    - r[action+"_ready"]) for r in rows)
    for scope, subset in (("all", rows), ("timed", segments["timed"])):
        for chain in ("due submit dispatch", start, "dispatch start exit", finish):
            fields = chain.split()
            for a, b in zip(fields, fields[1:]):
                values = split(subset, a, b)
                key = f"{scope}_{a}_{b}"
                timing[key+"_n"] = len(values)
                timing[key+"_sum_us"] = sum(values) if values else None
                timing[key+"_p95_us"] = rank(values, 95)
    return timing


def waiting(sample, ordered, label, holders):
    r = ordered[(95*len(ordered)+99)//100 - 1]
    left, right = r["submit"], r["dispatch"]
    others = sorted((x for x in sample["rows"].values()
                     if x["dispatch"] < right and x["release"] > left), key=lambda x: x["permit"])
    events = collections.Counter()
    events[left] = events[right] = 0
    for other in others:
        a, b = max(left, other["dispatch"]), min(right, other["release"])
        events[a] += 1
        events[b] -= 1
        holders.append(dict(label, held_by=other["permit"], kind=other["kind"], id=other["id"],
                            dispatch_us=other["dispatch"], release_us=other["release"], overlap_us=b-a))
    previous, level, durations = left, 0, collections.Counter()
    for t, delta in sorted(events.items()):
        durations[level] += t-previous
        previous, level = t, level+delta
    check(set(durations) <= {0, 1, 2} and not level, "overlap")
    fields = ("id receipt permit due submit dispatch send ack slot provisioning running add_ready "
              "add_begin add_end start exit cleanup remove_begin remove_end terminal closed done release")
    return dict(label, origin_cell=r["cell"], **{k: r.get(k) for k in fields.split()},
                wait_us=right-left, planned_us=r["done"]-r["due"], actual_us=r["done"]-left,
                both_us=durations[2], one_us=durations[1], idle_us=durations[0],
                held_permit_us=2*durations[2]+durations[1])


def coverage(sample):
    data, rows = sample["data"], list(sample["rows"].values())
    sdk = sample["arm"] in "AC"
    n = sample["case"][1]
    planned = n*2 + len(verify.plan(n))
    outcome = sample["outcome"]
    label = dict(cell=sample["cell"], seed=sample["case"][2], arm=sample["arm"], status=outcome,
                 repairs=n, timed=len([i for k, i in verify.plan(n) if k == "git" and i]))
    if "rows" not in data and (data or outcome not in ("untouched", "host-stop", "preflight")):
        return dict(label, planned=planned, delivery="unknown")
    counts = verify.delivery(rows, planned, sdk)
    counts["verified"] = sum(r.get("ok") is True and r.get("done") is not None for r in rows)
    halt = data.get("audit", {}).get("halt", {}).get("error")
    last = [r[k] for r in rows for k in ("submit", "dispatch", "send", "ack", "start", "exit",
            "release", "terminal", "closed", "done") if r.get(k) is not None]
    return dict(label, **counts, unreceived=planned-counts["received"],
                missing_success=planned-counts["verified"], delivery="recorded" if data else "unrun",
                failed_terminal=sum(r.get("state") in ("failed", "cancelled", "timed_out")
                                    for r in rows) if sdk else None,
                first_error=halt, timeout_observed=int("timeout" in str(halt or outcome).lower()),
                last_stage_us=max(last, default=None), removed=data.get("removed"))


def label_for(sample):
    i = sample["cell"]
    seed, order = plan.BLOCKS[(i-1)//4]
    return dict(cell=i, seed=seed, order=order, position=(i-1)%4+1, arm=sample["arm"])


def stage_totals(samples):
    logs = [s["data"]["audit"] for s in samples]
    if samples[0]["arm"] in "BD":
        return {action:sum(log[action] for log in logs) for action in ("git_add", "git_remove")}
    # This measures warning-bearing attempts. Successful primary operations
    # are conditional inference only, never a separate observed counter.
    counts = {k:sum(log["fallbacks"][k] for log in logs)
              for k in ("create", "remove", "unknown", "head_reflog")}
    return {"warn_"+k: v for k, v in counts.items()}


def summary(samples, busy):
    logs = [s["data"] for s in samples]
    rows = [r for s in samples for r in s["rows"].values()]
    reads = [r for r in rows if r["kind"] == "read"]
    fixes = [r for r in rows if r["kind"] == "fix"]
    cpu = [item for data in logs for item in data["samples"]]
    verified = [max(r["done"] for r in s["rows"].values()) for s in samples]
    wall = sum(verified)
    worst = max(r["start"] for r in reads)
    return dict(stages=len(rows), repairs=len(fixes), busy=busy["n"], late=busy["late"],
                verified_busy=busy["verified"], planned_p95_us=busy["due_done_p95_us"],
                actual_p95_us=busy["submit_done_p95_us"], lt_1s=busy["due_done_lt_1s"],
                wall_us=wall, repairs_per_s=round(len(fixes)*1000000/wall, 6),
                last_read_us=worst, read_wait_us=max(r["start"]-r["submit"] for r in reads),
                fix_wait_us=max(r["start"]-r["submit"] for r in fixes),
                repair_p50_us=rank([r["done"] for r in fixes], 50),
                repair_p95_us=rank([r["done"] for r in fixes], 95),
                repair_p99_us=rank([r["done"] for r in fixes], 99),
                last_repair_us=max(r["done"] for r in fixes),
                max_live=max(d["peak_live"] for d in logs), sample_waiting=max(x[5] for x in cpu),
                load=max(x[1] for x in cpu), min_free_bytes=min(x[2] for x in cpu),
                rss_kib=max(x[3]+x[4] for x in cpu),
                cleanup_us=sum(d["removed_us"]-t for d, t in zip(logs, verified)),
                removed=sum(d["removed"] for d in logs), **stage_totals(samples))


def progress(label, sample):
    for source in range(4):
        rows = [r for r in sample["rows"].values() if r["source"] == source]
        reads = [r for r in rows if r["kind"] == "read"]
        fixes = [r for r in rows if r["kind"] == "fix"]
        check(len(fixes) == len(reads) == 256, "source count")
        yield dict(label, source=source, read_by_34s=sum(r["start"] <= 34000000 for r in reads),
                   fix_by_34s=sum(r["done"] <= 34000000 for r in fixes),
                   verified=len(fixes), last_read_us=max(r["start"] for r in reads),
                   last_repair_us=max(r["done"] for r in fixes),
                   worst_fix_wait_us=max(r["start"]-r["submit"] for r in fixes))


def breakdown(tables, samples, label):
    segments = collections.defaultdict(list)
    for sample in samples:
        for segment, row in segment_rows(sample):
            segments[segment].append(row)
    for key, group in segments.items():
        values = quantiles(group)
        tables["latency"].append(dict(label, window=key, **values))
        if key == "busy":
            busy = values
    if any(s["outcome"] != "complete" for s in samples):
        return
    data = summary(samples, busy)
    passes = busy["n"] >= 100 and busy["due_done_p95_us"] < 1000000
    if len(samples) > 1:
        passes &= all(r["pass_target"] for r in tables["summary"] if r["arm"] == label["arm"])
    tables["summary"].append(dict(label, pass_target=passes, **data))
    ordered = sorted(segments["busy"], key=lambda r: clock(r, "due", "done"))
    chosen = ordered[(95*len(ordered)+99)//100-1]
    origin = next(x for x in samples if x["cell"] == chosen["cell"])
    slow = waiting(origin, ordered, label, tables["holders"])
    check(slow["planned_us"] == data["planned_p95_us"] and
          slow["both_us"]+slow["one_us"]+slow["idle_us"] == slow["wait_us"], "p95 row")
    tables["slow"].append(slow)
    tables["service"].append(dict(label, **service(samples, segments)))
    if len(samples) == 1:
        first, = segments["first"]
        tables["nplus1"].append(dict(label, **{k:first[k] for k in
             ("source", "receipt", "submit", "permit", "dispatch", "start", "done", "release")},
             actual_entry_us=first["start"]-first["submit"], actual_done_us=first["done"]-first["submit"]))
        tables["progress"].extend(progress(label, samples[0]))


def comparisons(tables):
    cells = {(r["seed"], r["arm"]): r for r in tables["summary"]}
    for seed, order in plan.BLOCKS:
        for left, right in PAIRS:
            if (seed, left) not in cells or (seed, right) not in cells:
                continue
            a, b = cells[seed, left], cells[seed, right]
            if a["busy"] != b["busy"]:
                # No substitution of a retrospectively matched denominator.
                window = "different busy windows"
            else:
                window = "same prefix"
            delta = {k:a[k]-b[k] for k in ("planned_p95_us", "actual_p95_us", "lt_1s",
                    "wall_us", "last_read_us", "last_repair_us", "fix_wait_us")}
            delta["repairs_per_s"] = round(1024000000/a["wall_us"]-1024000000/b["wall_us"], 6)
            yield dict(seed=seed, order=order, left=left, right=right, left_cell=a["cell"],
                       right_cell=b["cell"], left_n=a["busy"], right_n=b["busy"], window=window, **delta)


def compute(samples):
    tables = collections.defaultdict(list)
    for s in samples:
        tables["coverage"].append(coverage(s))
        if s["data"] and "rows" in s["data"]:
            breakdown(tables, [s], label_for(s))
    if len(samples) == 16 and all(s["outcome"] == "complete" for s in samples):
        for arm in "ABCD":
            group = [s for s in samples if s["arm"] == arm]
            check(len(group) == 4, "pool coverage")
            breakdown(tables, group, dict(cell="pool", seed="all", arm=arm))
    tables["pairs"].extend(comparisons(tables))
    return tables


def chart(summary_rows):
    """Common axis, every measured block and arm, no averaging across arms."""
    rows = {(r["seed"], r["arm"]): r for r in summary_rows}
    size = max([1500]+[math.ceil(r["planned_p95_us"]/500000)*500 for r in summary_rows])
    scale = 565/size
    colors = dict(A="#a03929", B="#c47c16", C="#116865", D="#28619a")
    names = ["A   SDK absent", "B   CLI absent", "C   SDK local", "D   CLI local"]
    parts = ['<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 930 602" role="img">',
             '<title>Busy Git scheduled completion p95 by seed in milliseconds</title>',
             '<rect width="930" height="602" fill="#fff"/>',
             '<g font-family="Arial, sans-serif" fill="#192c3d" font-size="15">',
             '<text x="20" y="29" font-size="21" font-weight="bold">Busy Git p95, scheduled to verified (ms)</text>',
             '<text x="20" y="54">1,024 repairs per cell · four mixed sources · lower is faster · strict target under 1,000 ms</text>']
    for value in range(0, size+1, 500):
        x = 249 + scale*value
        color = "#282d35" if value == 1000 else "#d6dee5"
        parts.append(f'<path d="M{x:.2f} 96v472" stroke="{color}" stroke-dasharray="4 3"/>')
        parts.append(f'<text x="{x:.2f}" y="87" text-anchor="middle">{value:,}</text>')
    for i, (seed, order) in enumerate(plan.BLOCKS):
        y = 117 + 119*i
        parts.append(f'<text x="20" y="{y}" font-weight="bold">Seed {seed}</text>')
        parts.append(f'<text x="20" y="{y+24}">{order}</text>')
        for j, arm in enumerate("ABCD"):
            top = y + 25*j
            parts.append(f'<text x="120" y="{top}">{names[j]}</text>')
            r = rows.get((seed, arm))
            if r:
                ms = r["planned_p95_us"]/1000
                width = scale*ms
                parts.append(f'<rect x="249" y="{top-12}" width="{width:.2f}" height="14" fill="{colors[arm]}"/>')
                parts.append(f'<text x="{257+width:.2f}" y="{top}">{ms:,.3f}</text>')
            else:
                parts.append(f'<text x="257" y="{top}">No validated cell</text>')
        parts.append(f'<path d="M20 {y+96}h886" stroke="#d6dee5"/>')
    parts.append('<text x="20" y="590">Local = synthetic fixture identity. CLI holds each add/remove gate through process exit.</text>')
    return ("\n".join(parts)+"\n</g></svg>\n").encode()


def to_csv(records):
    output = io.StringIO()
    fields = list(dict.fromkeys(k for record in records for k in record))
    writer = csv.DictWriter(output, fields, lineterminator="\n")
    writer.writeheader()
    writer.writerows(records)
    return output.getvalue().encode()


def check_excluded(root, history):
    # Two isolated diagnostics. No performance or backend inference.
    blank = unpack(root/"preflight/environment.json.gz")
    check(blank["case"] == ["g", 8, 0, 4] and blank["audit"]["fallbacks"]["create"] == 0,
          "unexpected blank environment control")
    verify.check_paired(blank, blank["case"], history, owners=True)
    quoted = json.loads((root/"preflight/format.json").read_bytes())
    check(quoted["parse"]["quoted"] and not quoted["parse"]["match"] and
          quoted["parse"]["dequoted"] and quoted["fallbacks"]["create"] == 1 and
          quoted["terminal"] == "completed" and quoted["exit"] == 0 and quoted["removed"],
          "unexpected quoting control")


def report(root, write=False, replication=False):
    history = verify.source()
    if replication:
        root = root/"full"
    header, samples = audit(root, "full", history)
    if replication:
        end = qualification(root.parent, history, main=header)
        check(end <= header["order"][0]["start"], "preflight after measurement")
    else:
        verify_preflight(root, history, header)
        check_excluded(root, history)
    tables = compute(samples)
    files = {name+".csv":to_csv(records) for name, records in tables.items()}
    files["scheduled.svg"] = chart(tables["summary"])
    for name, buf in files.items():
        if write:
            (root/name).write_bytes(buf)
        else:
            check((root/name).read_bytes() == buf, "stale result " + name)
    sums = "".join(f"{plan.digest_file(p)}  {p.relative_to(root).as_posix()}\n"
                   for p in sorted(root.rglob("*")) if p.is_file() and p.name != "SHA256SUMS")
    if write:
        (root/"SHA256SUMS").write_text(sums)
    else:
        check((root/"SHA256SUMS").read_text() == sums, "archive manifest")
    total = sum(r.get("verified", 0) for r in tables["coverage"])
    print(f"{header['state']}, {total}/35984 stages verified, preflight and controls checked")
    for r in tables["summary"]:
        if r["cell"] == "pool":
            print(f"{r['arm']}  {r['planned_p95_us']/1000:.3f} ms  "
                  f"{r['lt_1s']}/{r['busy']} below 1 s  pass={r['pass_target']}")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("root", type=Path)
    parser.add_argument("--write", action="store_true", help="generate tables, figure and manifest")
    group = parser.add_mutually_exclusive_group()
    group.add_argument("--qualify", action="store_true", help="check a new plan/fault/smoke folder only")
    group.add_argument("--replication", action="store_true", help="check a new plan/fault/smoke/full folder")
    args = parser.parse_args()
    if args.qualify:
        qualification(args.root, verify.source())
        print("Qualified plan, fault and four-arm smoke")
    else:
        report(args.root, args.write, args.replication)
