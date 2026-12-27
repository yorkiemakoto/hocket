"""Recompute the single authorized W4 series from sanitized local files, without an SDK."""
import argparse
from collections import defaultdict
from pathlib import Path
import sys

sys.path.insert(0, str(Path(__file__).resolve().parent))
import candidate as gates
from candidate import HERE, ROOT, check, digest_file, identity_report as stats
from recheck_checks import strict
import series_audit
import series_gate as gate
import series_run as run

BINDING = "15854e8d9f37d2a05d8ad7981d838b4740199c78"
DRIVER = "fa5e59aac8186f8f8a82c39121e0d4aa9e9bbf97"
APPROVAL = "812b9b4dfdbf785a1fbc3521f9c0e8cbfebc2896"
QUALIFICATION = ROOT/"docs/repair-series"
ARCHIVE = ROOT/"docs/repair-w4"
CONTRASTS = ("CA", "CB", "AB", "DC")
ARMS = {"A": "SDK + #37 auto", "B": "asyncio + Git CLI", "C": "SDK + #39 auto", "D": "SDK + #39 named"}
COLORS = {"A": "#934417", "B": "#525398", "C": "#007367", "D": "#436681"}


def inputs():
    pin = gate.read(gate.PIN)
    check(digest_file(gate.PIN) == "5ff303545bbdcb15bd7fb04b58587e2a80b9af0c1ea52204347f948ae51cfa13"
          and pin["driver"] == DRIVER and strict(pin, gate.binding(DRIVER, pin["tree"])), "driver pin")
    approval = ROOT/gate.APPROVAL
    check(digest_file(approval) == "cb71b42a1abb4239cb9917f187a74d3a8ba692f26dfcfaf7767786c8ef363518"
          and strict(gate.read(approval), dict(scope="one-w4-series", checkout=BINDING,
              candidate=gate.CANDIDATE, evidence=digest_file(QUALIFICATION/"SHA256SUMS"),
              runtime_review=gate.RUNTIME_REVIEW, driver_review=gate.SUPERVISOR_REVIEW)), "approval")
    series_audit.audit(QUALIFICATION, BINDING)
    return pin


def audit(folder):
    pin = inputs()
    deps, installed = gates.inputs()
    meta = gate.read(folder/"series.json")
    initial = run.initial("full", BINDING)
    jobs = initial.pop("records")
    records = meta["records"]
    complete = meta["state"] == "passed"
    check((complete or (meta["state"] == "stopped" and meta["error"]))
          and len(records) == len(jobs), "not a closed series")
    initial.update(state=meta["state"])
    if complete or "pin" in meta:
        initial.update(pin=pin, approval=APPROVAL,
                       **{k: deps[k] for k in ("sdk_wheel", "pip", "platform", "tools")})
    if complete:
        initial.update(environment_removed=True)
        check(set(meta) == set(initial) | {"records"}, "unexpected top-level fields")
    check(strict({k: meta[k] for k in initial}, initial), "series identity or denominators")
    stopped = False
    samples, files = [], []
    for i, (spec, r) in enumerate(zip(jobs, records), 1):
        state = r["state"]
        check(strict({k: r[k] for k in spec}, dict(spec, state=state)), "wrong arm, seed or plan")
        if stopped:
            check(strict(spec, r), "work after stop")
        data, rows = {}, {}
        if "file" in r:
            path = folder/f"cell-{i:02d}.json.gz"
            files.append(path)
            check(path.name == r["file"] and digest_file(path) == r["sha256"], "cell digest")
            data = stats.unpack(path)
            check(data["outcome"] == r["outcome"] and strict(data["installed"], installed), "reply")
        if state == "passed":
            check(not stopped and "error" not in r and "mapping_error" not in r and
                  gates.prior.healthy(r["guards"][-1]) and strict(r["installed"], installed),
                  "invalid job or guard")
            run.session(r["session"], spec["role"])
            check(strict(run.validate(data, spec, folder), r["verified"]), "verification")
            rows = stats.receipt_map(data)
            stats.observe(data, rows)
            outcome = "complete"
        else:
            check(not complete, "success without a complete cell")
            stopped = True
            if data:
                if data["outcome"] == "complete":
                    run.validate(data, spec, folder)
                else:
                    gates.verify.loss(data, spec["case"])
                rows = stats.receipt_map(data)
            outcome = "untouched" if state == "unrun" else data.get("outcome", "unknown")
            if outcome == "complete":
                outcome = "unconfirmed cleanup"
        samples.append(dict(cell=i, case=spec["case"], arm=spec["arm"], outcome=outcome,
                            rows=rows, data=data, session=r.get("session", {})))
    check(files == sorted(folder.glob("cell-*.json.gz")), "unexpected raw file")
    return samples, complete


def transport(sample):
    # Only for the old accounting functions, whose D meant native CLI.
    # Use the actual transport to select the math. Labels always use the
    # registered arm, including configured SDK D.
    return dict(sample, arm="B" if sample["case"][0] == "d" else "C")


def coverage(sample):
    counts = stats.coverage(transport(sample))
    counts["arm"] = sample["arm"]
    rows = list(sample["rows"].values())
    s = sample["session"]
    known = counts["delivery"] != "unknown"
    counts.update(entered=sum(r.get("start") is not None for r in rows) if known else None,
                  verified_fixes=sum(r["kind"] == "fix" and r.get("ok") is True for r in rows)
                  if known else None, cleanup_confirmed=s.get("cleanup_confirmed"),
                  session_delivery=s.get("delivery"), cleanup_error=s.get("cleanup_error"))
    return counts


def summarize(tables, group, label):
    # Reuse frozen nearest ranks, infinity for missing endpoints, busy cutoff,
    # actual p95 holder intersection, per-source progress and stage totals.
    stats.breakdown(tables, [transport(s) for s in group], label)
    for kind in ("read", "fix"):
        rows = [r for s in group for r in s["rows"].values() if r["kind"] == kind]
        if len(rows) == len(group)*1024 and all(r["ok"] is True for r in rows):
            tables["repairs"].append(dict(label, kind=kind, **stats.quantiles(rows)))
    if all(s["outcome"] == "complete" for s in group):
        summary = tables["summary"][-1]
        # Exploratory threshold, independent of the registered pass rule.
        summary["read_over_50s"] = sum(r["start"]-r["submit"] > 50000000 for s in group
                                      for r in s["rows"].values() if r["kind"] == "read")
        summary["worst_git_us"] = max(r["done"]-r["due"] for s in group for r in s["rows"].values()
                                      if r["kind"] == "git" and r["id"] != 0)
        for k in ("driver", "daemon"):
            summary[k+"_kib"] = max(row[s["data"]["sample_keys"].index(k+"_kib")]
                                    for s in group for row in s["data"]["samples"])
        summary["verified_fixes"] = sum(coverage(s)["verified_fixes"] for s in group)
        summary["unverified"] = sum(coverage(s)["missing_success"] for s in group)
        summary["cleanup_confirmed"] = sum(s["session"]["cleanup_confirmed"] for s in group)


def paired(tables, samples):
    summary = {(r["seed"], r["arm"]): r for r in tables["summary"]}
    cells = {(s["case"][2], s["arm"]): s for s in samples}
    seeds = [seed for seed, _ in gates.prior.BLOCKS]
    for seed in [*seeds, "all"]:
        for left, right in CONTRASTS:
            if (seed, left) not in summary or (seed, right) not in summary:
                continue
            a, b = summary[seed, left], summary[seed, right]
            contrast = dict(seed=seed, left=left, right=right, left_cell=a["cell"],
                            right_cell=b["cell"], left_busy=a["busy"], right_busy=b["busy"])
            delta = {k: a[k]-b[k] for k in ("planned_p95_us", "actual_p95_us", "lt_1s",
                     "wall_us", "last_read_us", "last_repair_us", "fix_wait_us", "rss_kib")}
            rate = lambda row: row["repairs"]*1000000/row["wall_us"]
            delta["repairs_per_s"] = round(rate(a)-rate(b), 6)
            tables["pairs"].append(dict(contrast, **delta))
            # Signed deltas between the same Git IDs, never differences
            # between unpaired marginal quantiles of component durations.
            matches = [(cells[k, left]["rows"]["git", i], cells[k, right]["rows"]["git", i])
                       for k in (seeds if seed == "all" else [seed]) for i in range(1, 161)]
            for start, end in (("due", "submit"), ("submit", "dispatch"), ("dispatch", "start"),
                               ("start", "exit"), ("exit", "done"), ("due", "done"), ("submit", "done")):
                diffs = [stats.clock(l, start, end)-stats.clock(r, start, end) for l, r in matches]
                tables["matched"].append(dict(contrast, start=start, end=end, n=len(diffs),
                    lower=sum(d < 0 for d in diffs), equal=diffs.count(0), higher=sum(d > 0 for d in diffs),
                    sum_us=sum(diffs), **{f"p{p}_us": stats.rank(diffs, p) for p in (50, 95, 99)}))


def compute(samples, complete):
    tables = defaultdict(list)
    for s in samples:
        tables["coverage"].append(coverage(s))
        summarize(tables, [s], stats.label_for(s))
    if complete:
        for arm in ARMS:
            group = [s for s in samples if s["arm"] == arm]
            check(len(group) == 4, "incomplete pool")
            summarize(tables, group, dict(cell="pool", seed="all", arm=arm))
    paired(tables, samples)
    return tables


def chart(rows):
    """Four block values next to each pooled nearest rank."""
    highest = max(r["planned_p95_us"] for r in rows)
    limit = max(1500000, (highest+499999)//500000*500000)
    x = lambda value: round(224+570*value/limit, 1)
    parts = ['<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 1040 430" role="img" '
             'aria-labelledby="title description">',
             '<title id="title">Busy Git completion in the W4 replay</title>',
             '<desc id="description">Each row shows four scheduled completion p95 values as open '
             'circles and one pooled p95 as a diamond. The vertical target is 1000 ms.</desc>',
             '<rect width="1040" height="430" rx="12" fill="#fafaf7"/>',
             '<g font-family="system-ui, sans-serif" font-size="15" fill="#20313b">',
             '<text x="28" y="38" font-size="23" font-weight="bold">Busy Git completion · scheduled p95</text>',
             '<text x="28" y="66">Open circles show four serial blocks in order from top to bottom. '
             'Diamonds pool their Git requests.</text>',
             '<text x="890" y="106" text-anchor="end">Pooled</text>',
             '<text x="1014" y="106" text-anchor="end">Under 1 s</text>']
    for value in range(0, limit+1, 500000):
        tick = x(value)
        ink = "#b74128" if value == 1000000 else "#cfd9dc"
        parts += [f'<path d="M{tick},118 V364" stroke="{ink}" stroke-dasharray="4 3"/>',
                  f'<text x="{tick}" y="106" text-anchor="middle">{value//1000}</text>']
    for i, (arm, title) in enumerate(ARMS.items()):
        color, y = COLORS[arm], 148+60*i
        group = [r for r in rows if r["arm"] == arm]
        pooled = group[-1]
        t = x(pooled["planned_p95_us"])
        parts += [f'<text x="28" y="{y+5}" font-weight="bold" fill="{color}">{arm} · {title}</text>',
                  f'<path d="M224,{y} H794" stroke="#d8dedc"/>']
        for j, r in enumerate(group[:-1]):
            ms = r["planned_p95_us"]/1000
            parts.append(f'<circle cx="{x(r["planned_p95_us"])}" cy="{y+(-21, -11, 11, 21)[j]}" r="4" '
                         f'fill="white" stroke="{color}" stroke-width="2"><title>'
                         f'Seed {r["seed"]} · {ms:.3f} ms</title></circle>')
        parts += [f'<path d="M{t},{y-6} l6,6 -6,6 -6,-6 z" fill="{color}"/>',
                  f'<text x="890" y="{y+5}" font-weight="bold" text-anchor="end">'
                  f'{pooled["planned_p95_us"]/1000:.1f} ms</text>',
                  f'<text x="1014" y="{y+5}" text-anchor="end">{pooled["lt_1s"]}/{pooled["busy"]}</text>']
    parts += ['<text x="28" y="398">Milliseconds from planned arrival to verified success. '
              'Shared queue, four sources, local replay. Only D has a fixture identity.</text>',
              '</g></svg>']
    return ("\n".join(parts)+"\n").encode()


def report(folder, write=False):
    samples, complete = audit(folder)
    tables = compute(samples, complete)
    files = {k+".csv": stats.to_csv(v) for k, v in tables.items() if v}
    if complete:
        files["scheduled.svg"] = chart(tables["summary"])
    for name, data in files.items():
        path = folder/name
        if write:
            with path.open("xb") as out:
                out.write(data)
        check(path.read_bytes() == data, "mismatched "+name)
    path = folder/"SHA256SUMS"
    if write:
        with path.open("x") as out:
            out.write(series_audit.sums(folder))
    check(path.read_text() == series_audit.sums(folder), "checksums")
    print("Planned stages", sum(r["planned"] for r in tables["coverage"]))
    if not complete:
        print("Stopped. No verdict.")
        return
    for r in tables["summary"]:
        print(r["cell"], r["arm"], r["planned_p95_us"], "us", r["lt_1s"], "/", r["busy"],
              "under 1 s", "pass" if r["pass_target"] else "miss")
    for arm in "AB":
        effects = [r["planned_p95_us"] for r in tables["pairs"] if r["left"] == "C" and r["right"] == arm]
        print("C lower than", arm, "in each block and pooled", len(effects) == 5 and max(effects) < 0)


if __name__ == "__main__":
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("folder", type=Path, nargs="?", default=ARCHIVE)
    p.add_argument("--write", action="store_true", help="Create derived tables once in a fresh archive")
    args = p.parse_args()
    report(args.folder, args.write)
