"""Reduce validated rows. Percentiles pool observations, never per-round ranks."""
import math
from collections import defaultdict
from itertools import chain

from audit import percentile

NAMES = {"A": "asyncio", "P": "SDK plain", "G": "SDK auto", "D": "asyncio Git CLI"}


def fmt(value, unit=1000):
    return "—" if value is None else "∞" if math.isinf(value) else f"{value/unit:.3f}"


def q(samples, p=95):
    return percentile(samples, p)


def triple(samples, unit=1000):
    return " / ".join(fmt(q(samples, p), unit) for p in (50, 95, 99))


def fraction(samples):
    return f"{sum(t < 1000000 for t in samples)}/{len(samples)}"


def title(code):
    return NAMES[code.upper()]+(" · batch" if code.isupper() else " · calls")


def collect(data, rows):
    path, n, seed, w = data["case"]
    label = f"{title(path)} · {seed} · W{w}"
    r = dict(path=path, n=n, width=w, label=label)
    repairs = [rows["fix", i]["done"] for i in range(n)]
    reads = [rows["read", i] for i in range(n)]
    git = [x for x in rows.values() if x["kind"] == "git" and x["id"]]
    busy = [x for x in git if x["due"] < max(repairs)]
    zero = rows["git", 0]
    elapsed = max(x["done"] for x in rows.values())
    values = dict(busy=[x["done"]-x["due"] for x in busy],
                  actual=[x["done"]-x["submit"] for x in busy],
                  entry=[x["start"]-x["due"] for x in busy],
                  actual_entry=[x["start"]-x["submit"] for x in busy],
                  inclusive=[zero["done"]]+[x["done"]-x["due"] for x in git],
                  timed=[x["done"]-x["due"] for x in git],
                  digest=[v["done"]-v["due"] for v in rows.values() if v["kind"] == "digest"],
                  lag=[v["submit"]-v["due"] for v in git],
                  firstwait=[v["start"] for v in reads],
                  fixes=[rows["fix", i]["start"]-rows["fix", i]["submit"] for i in range(n)],
                  repair=repairs)
    values.update(burst=values["timed"][:40], paced=values["timed"][40:])
    for a,b in (("submit","dispatch"), ("dispatch","send"), ("send","ack"),
                ("ack","slot"), ("slot","start"), ("start","exit"), ("exit","done"),
                ("ack","watch"), ("watch","headers"), ("headers","first"),
                ("exit","terminal"), ("terminal","closed"), ("closed","done")):
        values[a+"_"+b] = [v[b]-v[a] for v in busy if v[b] is not None and v[a] is not None]
    values["notice"] = [v["notice_us"] for v in busy if v["notice_us"] is not None]
    values["lag_read"] = [x["done"]-x["off"] for x in reads if x["off"] is not None]
    samples, audit = data["samples"], data["audit"]
    progress = [sum(v["source"] == j and v["kind"] == "fix" and v["done"] <= git[-1]["due"]
                    for v in rows.values()) for j in range(w)]
    r.update(v=values, elapsed=elapsed, ok=len(busy) >= 100 and q(values["busy"]) < 1000000,
             zero=zero, progress=progress, peak=data["peak_live"], audit=audit,
             removed=data["removed_us"], missing=sum(x["slot"] is None for x in busy),
             late=sum(t < 0 for t in values["slot_start"]),
             missed=sum(x["on"] is None for x in reads),
             load=(min(x[1] for x in samples), max(x[1] for x in samples)),
             free=min(x[2] for x in samples)/2**30,
             rss=max(x[3]+x[4] for x in samples)/1024, daemon=max(x[4] for x in samples)/1024,
             pending=max(x[5] for x in samples))
    return r


def combine(runs, paired=False):
    groups = defaultdict(list)
    for r in runs:
        if r["n"] == 1024:
            groups[r["path"], r["width"]].append(r)
    for code, width in sorted(groups, key=lambda x: ("AaPpDdGg".index(x[0]), x[1])):
        group = groups[code, width]
        if len(group) == 3:
            values = {k: list(chain.from_iterable(r["v"][k] for r in group)) for k in group[0]["v"]}
            label = title(code)+(f" · W{width}" if paired else "")+" · pool"
            result = dict(path=code, n=1024, label=label, v=values,
                          ok=len(group) == 3 and all(r["ok"] for r in group)
                          and q(values["busy"]) < 1000000)
            for key in ("elapsed", "missing", "late", "missed"):
                result[key] = sum(r[key] for r in group)
            yield result


def table(meta, records):
    runs = [collect(*x) for x in records]
    paired = "combination" in meta
    pools = list(combine(runs, paired))
    if paired and meta["state"] != "finished":
        pools = []
    combined = pools+runs
    out = ["# Installed client · "+meta["mode"], "",
           "[Methods and limits](https://github.com/yorkiemakoto/hocket/blob/a01981a68ea14ec3799307f0fcd70e77024fd3cd/docs/repair-client.md) · [Run order](series.json)", "",
           "Times in milliseconds unless marked s. Triples show p50 / p95 / p99. "
           "Labels give path, policy, seed and producer count. Pool uses all three N=1,024 "
           "rounds. Seed 0 uses N=128 except in the eight-repair example. "
           "A dash means unavailable."]

    if paired:
        build = meta["combination"]
        out[2] = "[Combination protocol](../../scripts/bench/repair/client/PAIRED.md) · [Run order](series.json)"
        out[-1] = out[-1].replace("Seed 0 uses N=128 except in the eight-repair example.",
                                  "Seed 0 is an eight-repair wiring check.")
        out.extend(["", f"Driver `{build['driver_commit']}` with separately supplied "
                    f"`{build['runtime_version']}`, declared source `{build['declared_runtime_commit']}`, "
                    f"SHA-256 `{meta['daemon']}`. Shared queue, simulated waits. "
                    "Asyncio Git CLI has real detached checkouts. Other asyncio rows use empty directories."])

    def row(*args):
        out.append("| "+" | ".join(map(str, args))+" |")

    def heading(name, note, fields):
        out.extend(["", "## "+name, "", note, ""])
        row(*fields.split("|"))
        row(":---", *(["---:"]*fields.count("|")))

    if meta["losses"]:
        short_label = "No receipt / unfinished short" if paired else "Unsent / unfinished short"
        heading("Rejected and unstarted plans", "Counts include the entire plan. Missing successful "
                "completions enter quantiles at infinity. Timed excludes Git 0. The short command "
                "counts include Git 0 and digests. Last is the latest observation, not a shutdown "
                "timestamp. Unknown task outcomes remain unresolved.",
                f"Case|Outcome|Repairs|No first entry|Failed states|{short_label}|Late Git|"
                "Git 0 permit / success|Timed planned|Timed actual|<1 s planned / actual|Digest <1 s|Last s")
        for d in meta["losses"]:
            path, n, seed, w = d["case"]
            if "missing_report" in d:
                row(f"{title(path)} · {seed} · W{w}", d["outcome"], f"?/{n}",
                    "?", "?", "? / ?", "?", "? / —", triple(d["timed"]), triple(d["actual"]),
                    fraction(d["timed"])+" · "+fraction(d["actual"]), fraction(d["digest"]), "—")
                continue
            row(f"{title(path)} · {seed} · W{w}", d["outcome"], f"{d['repairs']}/{n}",
                d["first_missing"], d["failures"], f"{d['missing']} / {d['incomplete']}", d["late"],
                f"{d['permit'] or '—'} / {fmt(d['zero'])}", triple(d["timed"]), triple(d["actual"]),
                fraction(d["timed"])+" · "+fraction(d["actual"]), fraction(d["digest"]), fmt(d["last"],1e6))
        out.extend(["", "No retry. The cause of a failure is unknown unless a category is recorded."])
        for d in meta["losses"]:
            if "missing_report" in d:
                out.extend(["", f"Unusable child report ({d['missing_report']}). "
                            "Delivery, outcomes and cleanup are unknown (?). No success credit."])
            for receipt, hints in d["diagnostics"].items():
                out.extend(["", f"Receipt {receipt} matched " + ", ".join(hints)+"."])
        if paired:
            heading("Incomplete paired cells", "Busy Git from plan and receipt. Missing endpoints count at infinity. "
                    "Delivery counts cover all stages, including conditional fixes. A confirmed request may lack "
                    "a terminal observation. A terminal observation may lack a confirmed stream exit.",
                    "Case|Entry planned|Entry actual|Success planned|Success actual|Failed / cancelled / invalid "
                    "completed|No send / sent without ACK|ACK without terminal / missing close|Repairs/s")
            for d in meta["losses"]:
                path, n, seed, w = d["case"]
                if "missing_report" in d:
                    row(f"{title(path)} · {seed} · W{w}", *(triple(d[key]) for key in
                        ("entry", "actual_entry", "busy", "busy_actual")), "?", "?", "?", "—")
                    continue
                stages = d["stages"]
                remote = ("—" if stages["unresolved"] is None else
                          f"{stages['unresolved']} / {d['unconfirmed_closes']}")
                row(f"{title(path)} · {seed} · W{w}", *(triple(d[key]) for key in
                    ("entry", "actual_entry", "busy", "busy_actual")),
                    f"{d['failed']} / {d['cancelled']} / {d['invalid_completed']}",
                    f"{stages['unsent']} / {stages['unconfirmed']}", remote, "—")
    if not records:
        return "\n".join(out)+"\n"
    out.extend(["", "## Completed cells", "", "The remaining tables cover only fully verified "
                "cells, with zero timeouts, retries, discards or residual task directories."])
    heading("Busy Git", "Successful completion from planned arrival and actual outer receipt. "
            "Both include admission. Only complete three-round pools receive a verdict.",
            "Case|Planned|Actual|Planned <1 s|Actual <1 s|Gate")
    for r in combined:
        v = r["v"]
        gate = ("pass" if r["ok"] else "miss") if r in pools else "—"
        row(r["label"], triple(v["busy"]), triple(v["actual"]), fraction(v["busy"]),
            fraction(v["actual"]), gate)
    if paired:
        heading("Busy Git entry", "Command entry from planned arrival and receipt. "
                "Start times include Git checkout when the backend creates one.",
                "Case|Planned|Actual|Planned <1 s|Actual <1 s")
        for r in combined:
            v = r["v"]
            row(r["label"], triple(v["entry"]), triple(v["actual_entry"]),
                fraction(v["entry"]), fraction(v["actual_entry"]))
    heading("Full schedule", "Timed includes idle Git arrivals. Inclusive adds the N+1 check. "
            "Digest is separate. Lag >10 ms is counted from the original due time.",
            "Case|Timed p95|Timed <1 s|Inclusive <1 s|Burst / paced p95|Digest p95|Digest <1 s|Late / max lag")
    for r in combined:
        v = r["v"]
        row(r["label"], fmt(q(v["timed"])), fraction(v["timed"]), fraction(v["inclusive"]),
            f"{fmt(q(v['burst']))} / {fmt(q(v['paced']))}", fmt(q(v["digest"])),
            fraction(v["digest"]), f"{sum(t > 10000 for t in v['lag'])} / {fmt(max(v['lag']))}")
    heading("First check", "Git 0 in each run. Timestamps from scheduled zero, ordinals one-based.",
            "Case|Receipt no.|Permit no.|Receipt|Dispatch|Entry|Success")
    for r in runs:
        row(r["label"], r["zero"]["receipt"], r["zero"]["permit"],
            *(fmt(r["zero"][k]) for k in ("submit","dispatch","start","done")))
    heading("Repair cost", "Seconds from zero for repair completion and oldest first entry. "
            "Maximum fix wait is from fix submission to command entry. Rate uses correct repairs "
            "over elapsed time to the last validated command, including any idle schedule tail.",
            "Case|Correct|Elapsed s|Repairs/s|Max first s|Max fix wait s|Completion s|Worst s")
    for r in combined:
        v = r["v"]
        row(r["label"], len(v["repair"]), fmt(r["elapsed"], 1e6),
            f"{len(v['repair'])*1e6/r['elapsed']:.3f}", fmt(max(v["firstwait"]), 1e6),
            fmt(max(v["fixes"]), 1e6), triple(v["repair"], 1e6), fmt(max(v["repair"]), 1e6))
    heading("Where the time went", "Marginal busy Git p95s. Slot is the first SSE lease observation "
            "or local acquisition. It may arrive late or be absent. Off to done is a separate read metric.",
            "Case|Outer|Spec|POST|Ack to slot|Slot to entry|Payload|Exit to done|Missing / late slot|"
            "Read off to done|Missing stream")
    for r in combined:
        v = r["v"]
        row(r["label"], *(fmt(q(v[key])) for key in ("submit_dispatch", "dispatch_send", "send_ack",
            "ack_slot", "slot_start", "start_exit", "exit_done")), f"{r['missing']} / {r['late']}",
            fmt(q(v["lag_read"])), r["missed"])
    heading("Public SDK observation", "Busy Git p95s. Subscription overlaps execution. Notice lag uses "
            "the daemon's millisecond terminal wall timestamp. Other intervals use monotonic clocks.",
            "Case|Ack to watcher|Stream headers|First snapshot after headers|Exit to terminal|"
            "Notice lag|Close stream|Close to success")
    for r in combined:
        if r["path"].upper() not in ("A", "D"):
            row(r["label"], *(fmt(q(r["v"][key])) for key in ("ack_watch","watch_headers",
                "headers_first","exit_terminal","notice","terminal_closed","closed_done")))
    heading("Resources and teardown", "Repairs by last timed Git due time per source (min–max). "
            "Live is the exact outstanding peak. Waiting and RSS are sampled and exclude command "
            "descendants. Post includes verification, optional readback, stop and root removal.",
            "Case|By T|Zero sources|Live / waiting|Total / daemon MiB|Load|Min GiB free|"
            "Audit|Stop|Remove|Post")
    for r in runs:
        progress = r["progress"]
        a = r["audit"]
        row(r["label"], f"{min(progress)}–{max(progress)}", progress.count(0),
            f"{r['peak']} / {r['pending']}", f"{r['rss']:.2f} / {r['daemon']:.2f}",
            "%.2f–%.2f"%r["load"], f"{r['free']:.2f}", fmt(a["checked_us"]-r["elapsed"]),
            fmt(a["shutdown_us"]-a["checked_us"]), fmt(r["removed"]-a["shutdown_us"]),
            fmt(r["removed"]-r["elapsed"]))
    return "\n".join(out)+"\n"
