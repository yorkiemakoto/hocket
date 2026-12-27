"""Offline supplement for the stopped 36-cell archive. Never launches a child."""
import argparse
import csv
import gzip
import io
import json
import math
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import verify
from audit import check, digest, percentile

ROOT = verify.ROOT / "docs/repair-paired"


def read(path):
    return json.loads(gzip.decompress(path.read_bytes()))


def preflight(folder, meta):
    plan = json.loads((folder/"plan.json").read_bytes())
    schedule = plan.pop("plan")
    check(schedule == verify.cases("pair-full") and all(meta[k] == v for k, v in plan.items()),
          "different plan or build")
    for name in ("smoke", "constructor", "lost-reply"):
        run = folder/name
        for line in (run/"SHA256SUMS").read_text().splitlines():
            expected, file = line.split("  ")
            check(digest((run/file).read_bytes()) == expected, "preflight checksum")
        header, complete = verify.verify(run)
        check(header["mode"] == "pair-smoke" and all(header[k] == v for k, v in plan.items()
              if k != "mode"), "different smoke setup")
        if name == "smoke":
            check(len(complete) == 6 and not header["losses"], "smoke")
        else:
            first, *rest = header["losses"]
            check(not complete and first["stages"]["planned"] == 32 and len(rest) == 5
                  and first["stages"]["unsent"] == (32 if name == "constructor" else None)
                  and all(r["outcome"] == "not-started" for r in rest), "fault suffix")
    failure = read(folder/"failure.json.gz")
    loss = verify.loss(failure, failure["case"])
    check(failure["installed"] == meta["installed"] and loss["failed"] == 1
          and failure["removed"] and failure["audit"]["daemon_exit"] == 0
          and not loss["after_failure"] and loss["stages"]["unresolved"] == 1
          and loss["stages"]["unsent"] == 30, "exit-7 evidence")
    return schedule


def phase(rows, keys, plan):
    def delta(key, begin, end):
        item = rows.get(key, {})
        t = item.get(end)
        if t is None or (end == "done" and item.get("ok") is not True):
            return math.inf
        return t - (plan[key] if begin == "due" else item[begin])

    values = {"planned": len(keys)}
    for begin, end in (("due", "start"), ("submit", "start"), ("due", "done"), ("submit", "done")):
        times = [delta(k, begin, end) for k in keys]
        for p in (50, 95, 99):
            values[f"{begin}_{end}_p{p}_us"] = percentile(times, p)
        values[f"{begin}_{end}_lt_1s"] = sum(t < 1_000_000 for t in times)
    values["verified"] = sum(math.isfinite(delta(k, "due", "done")) for k in keys)
    # Stage diagnostics are conditional on observing both endpoints.
    for begin, end in (("submit", "dispatch"), ("dispatch", "start"),
                       ("start", "exit"), ("exit", "done")):
        times = [delta(k, begin, end) for k in keys if rows.get(k, {}).get(end) is not None]
        values[f"{begin}_{end}_n"] = len(times)
        values[f"{begin}_{end}_p95_us"] = percentile(times, 95)
    return values


def reduce_archive():
    meta, complete = verify.verify(ROOT)
    schedule = preflight(ROOT/"preflight", meta)
    check(meta["state"] == "arm-stop" and len(complete) == 9 and len(meta["losses"]) == 27,
          "wrong archive")
    ledger, phases = [], []
    for i, case in enumerate(schedule, 1):
        code, n, seed, width = case
        plan = verify.plan(n)
        data = read(ROOT/f"cell-{i:02}.json.gz") if i <= len(meta["order"]) else {}
        rows = {(r[0], r[1]): dict(zip(data["keys"], r)) for r in data.get("rows", [])}
        label = dict(cell=i, arm=code, seed=seed, sources=width, outcome=data.get("outcome", "not-started"))
        counts = verify.delivery(list(rows.values()), 2*n+len(plan), code.upper() == "G")
        fixes = [r["done"] for r in rows.values() if r["kind"] == "fix" and r["ok"] is True]
        cutoff = max(fixes) if len(fixes) == n else math.inf
        busy = [k for k, t in plan.items() if k[0] == "git" and k[1] and t < cutoff]
        zero = rows.get(("git", 0), {})
        ledger.append(dict(**label, **counts, repairs=len(fixes), planned_repairs=n,
                           timed_git=sum(k[0] == "git" and k[1] > 0 for k in plan), removed=data.get("removed"),
                           **{"zero_"+k: zero.get(k) for k in
                              ("receipt", "permit", "submit", "dispatch", "start", "done")}))
        if data:
            for name, keys in (("busy", busy), ("burst", [k for k in busy if k[1] <= 40]),
                               ("steady", [k for k in busy if k[1] > 40])):
                phases.append(dict(**label, phase=name, **phase(rows, keys, plan)))
    return ledger, phases


def table(rows):
    buf = io.StringIO()
    writer = csv.DictWriter(buf, fieldnames=list(rows[0]), lineterminator="\n")
    writer.writeheader()
    writer.writerows(rows)
    return buf.getvalue()


def chart(phases):
    """Compare clocks on one common scale. Never stack marginal percentiles."""
    rows = {(r["arm"], r["sources"]): r for r in phases
            if r["phase"] == "busy" and r["outcome"] == "complete"}
    out = ['<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 940 504" role="img">',
           '<title>Busy Git p95, nine completed cells of a stopped comparison</title>',
           '<rect width="940" height="504" fill="#f8fafc"/>',
           '<g font-family="system-ui, sans-serif" font-size="14" fill="#172554">']

    def label(x, y, value, attrs=""):
        out.append(f'<text x="{x}" y="{y}" {attrs}>{value}</text>')

    label(22, 32, "Busy Git p95 · planned arrival to verified success (ms)", 'font-size="21" font-weight="700"')
    label(22, 56, "Seed 1 only  /  160 timed checks per completed cell  /  1,024 repairs")
    for t in (0, 500, 1000, 1500):
        x = 294 + t*0.35
        color = "#9f1239" if t == 1000 else "#cbd5e1"
        out.append(f'<path d="M{x} 95v344" stroke="{color}" stroke-dasharray="4 3"/>')
        label(x, 84, t, 'text-anchor="middle"')
    names = {"A": "Empty dir", "D": "Git CLI", "G": "SDK auto"}
    colors = {"A": "#64748b", "D": "#0369a1", "G": "#aa4215"}
    for j, (width, arms) in enumerate([(4, "ADG"), (4, "adg"), (1, "adg")]):
        y = 116 + 122*j
        label(22, y, f"{width} source" + ("s" if width == 4 else ""), 'font-weight="700"')
        label(22, y+22, "BatchQueue" if j == 0 else "CallQueue")
        for i, arm in enumerate(arms):
            value = rows[arm, width]["due_done_p95_us"]/1000
            h = y+33*i
            label(166, h, names[arm.upper()])
            out.append(f'<rect x="294" y="{h-13}" width="{value*0.35:.3f}" height="15" '
                       f'rx="2" fill="{colors[arm.upper()]}"/>')
            label(910, h, f"{value:,.3f}", 'text-anchor="end" font-weight="600"')
    label(22, 470, "Native asyncio controls in grey and blue. The dashed red line marks the 1,000 ms target.")
    label(22, 491, "Cell 10 stopped during overlapping Git CLI operations. 26 cells unstarted. No three-round verdict.")
    return "\n".join(out+["</g></svg>", ""])


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--write", action="store_true", help="rebuild derived files only")
    args = parser.parse_args()
    ledger, phases = reduce_archive()
    for name, text in (("coverage.csv", table(ledger)), ("phases.csv", table(phases)),
                       ("busy.svg", chart(phases))):
        if args.write:
            (ROOT/name).write_text(text)
        check((ROOT/name).read_text() == text, name+" mismatch")
    for field in ("planned", "received", "sent", "verified", "unsent", "planned_repairs", "repairs"):
        print(field, sum(row[field] for row in ledger))
    print("Planned timed Git", sum(r["timed_git"] for r in ledger))
    for field in ("verified", "due_done_lt_1s", "submit_done_lt_1s"):
        print("Timed Git", field, sum(r[field] for r in phases if r["phase"] == "busy"))
    print("Archive reproduced. Series stopped. No three-round verdict.")


if __name__ == "__main__":
    main()
