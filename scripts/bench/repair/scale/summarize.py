"""Reduce one verified run at a time. Quantiles pool raw observations."""
import math
from itertools import chain

from audit import percentile
from report import COLOR, LABEL, Figure

US = 1000000


def q(values, p=95):
    return percentile(values, p)


def fmt(t, unit=1000):
    return "—" if t is None else "∞" if math.isinf(t) else f"{t/unit:.3f}"


def dist(samples, unit=1000):
    return " / ".join(fmt(q(samples, p), unit) for p in (50, 95, 99)) if samples else "—"


def hit(samples):
    return f"{sum(t < US for t in samples)}/{len(samples)}"


def elapsed(row, begin="due", end="done"):
    return row[end]-row[begin] if row[end] is not None else math.inf


def summarize(data, records):
    r = {k: data[k] for k in ("n", "seed", "arm", "policy", "width", "correct", "pending", "outcome")}
    mapping = data.get("mapping")
    if r["outcome"] == "ValueError":
        r["outcome"] = "rejected"
    r["label"] = data["policy"]+str(data["width"])+(" "+mapping if mapping else "")
    r["elapsed"] = max(x["done"] or 0 for x in records.values())
    r["unsuccessful"] = sum(x["ok"] is not True for x in records.values())
    r["peaks"] = list(map(max, zip(*data["samples"])))
    load = [x[1] for x in data["health"]]
    r["load"] = min(load), max(load)
    r["free"] = min(x[-1] for x in data["health"])/2**30
    first = records["git", 0]
    r["first"] = [first[k] for k in ("submitted_no", "permit_no", "submit", "dispatch", "start", "done")]
    timed = [x for x in records.values() if x["kind"] == "git" and x["id"]]
    digest = [x for x in records.values() if x["kind"] == "digest"]
    last = max(x["done"] or 0 for x in records.values() if x["kind"] == "fix")
    busy = [x for x in timed if x["due"] < last or r["correct"] < r["n"]]
    for key, rows in [("busy", busy), ("timed", timed), ("burst", timed[:40]),
                      ("paced", timed[40:]), ("digest", digest), ("all", [first]+timed)]:
        r[key] = [elapsed(x) for x in rows]
    r["actual"] = [elapsed(x, "submit") for x in busy]
    r["lag"] = [elapsed(x, "due", "submit") for x in timed]
    for a, b in zip(("submit", "dispatch", "ack", "slot", "start", "exit"),
                    ("dispatch", "ack", "slot", "start", "exit", "done")):
        r[a] = [x[b]-x[a] for x in busy if x[b] is not None and x[a] is not None]
    r["late_slots"] = sum(x["slot"] is not None and x["slot"] > x["start"] for x in busy)
    reads = [x for x in records.values() if x["kind"] == "read"]
    fixes = [x for x in records.values() if x["kind"] == "fix" and x["ok"] is True]
    r["long"] = [x["done"] for x in fixes] + [math.inf]*(r["n"]-len(fixes))
    r["maxread"] = max(x["start"] or 0 for x in reads)
    r["maxfix"] = max(elapsed(x, "submit", "start") for x in fixes)
    r["off"] = [elapsed(x, "off") for x in reads if x["done"] is not None]
    r["worst"] = last
    done = sorted(x["done"] for x in fixes)
    r["gap"] = max(t-before for before, t in zip([0]+done, done))
    r["sources"] = []
    horizon = timed[-1]["due"]
    for i in range(data["width"]):
        owner = "dev"+str(i)
        own = [x for x in records.values() if x["source"] == owner]
        turns = sorted(x["permit_no"] for x in own if x["permit_no"] is not None)
        starts = [x for x in own if x["kind"] == "read"]
        complete = [x for x in own if x["kind"] == "fix" and x["ok"] is True]
        checks = [x for x in timed if x["source"] == owner]
        d = [x for x in digest if x["source"] == owner]
        r["sources"].append(dict(
            owner=owner, key=mapping[i] if mapping else owner, turns=turns,
            counts=(len(complete), len(starts)), by_t=sum(x["done"] <= horizon for x in complete),
            pending=sum(x["dispatch"] is None for x in own),
            unseen=sum(x["start"] is None for x in starts),
            oldest=max((x["start"] or 0 for x in starts), default=0),
            read=q([elapsed(x, "submit", "dispatch") for x in starts]),
            read_entry=q([elapsed(x, "submit", "start") for x in starts]),
            git=q([elapsed(x) for x in checks]), digest=q([elapsed(x) for x in d]),
            short=q([elapsed(x, "submit", "dispatch") for x in checks+d]),
            short_entry=q([elapsed(x, "submit", "start") for x in checks+d]),
            fix=max((x["done"] for x in complete), default=0)))
    counts = [s["by_t"] for s in r["sources"]]
    r["jain"] = sum(counts)**2/(len(counts)*sum(x*x for x in counts)) if sum(counts) else None
    return r


def passes(r):
    return r["outcome"] == "complete" and len(r["busy"]) >= 100 and q(r["busy"]) < US


def pool(group):
    result = dict(group[0], seed="pool")
    for name in ("actual", "busy", "timed", "burst", "paced", "all", "digest", "lag", "long",
                 "off", "submit", "dispatch", "ack", "slot", "start", "exit"):
        result[name] = list(chain.from_iterable(r[name] for r in group))
    for name in ("correct", "elapsed", "late_slots", "unsuccessful", "pending"):
        result[name] = sum(r[name] for r in group)
    for name in ("maxread", "maxfix", "worst", "gap"):
        result[name] = max(r[name] for r in group)
    result["eligible"] = len(group) == 2 and all(passes(r) for r in group) and passes(result)
    return result


def pooled(trials):
    for n in (2048, 4096, 10000):
        for arm in ("async", "hocket"):
            group = [r for r in trials if r["n"] == n and r["arm"] == arm and r["width"] == 4]
            if len(group) == 2 and all(x["outcome"] == "complete" for x in group):
                yield pool(group)


def line(*items):
    return "| " + " | ".join(map(str, items)) + " |"


def tag(r):
    return f"{r['n']} · {r['label']} · {LABEL[r['arm']]} · {r['seed']}"


def rate(r):
    return f"{r['correct']*US/r['elapsed']:.3f}"


def report(meta, trials):
    title = "# Matched source keys" if "through" not in meta else "# Capacity by arm and round"
    if meta.get("extension"):
        title = "# Independent capacity follow-up on seeds 3 and 4"
    out = ["# First-turn contention check" if trials[0]["policy"] == "calls" else title,
           "", "[Methods and interpretation](https://github.com/yorkiemakoto/hocket/blob/a01981a68ea14ec3799307f0fcd70e77024fd3cd/docs/repair-scale.md) · [Serial run order](series.json)",
           "", "Cases show N, policy with producer count, arm and seed. Time is in **ms** unless "
           "marked s. Triples show nearest-rank p50 / p95 / p99. A dash means unavailable. "
           "∞ counts uncompleted work in the planned denominator. Complete and censored trials had zero command failures, "
           "timeouts, retries or residual leases. All temporary roots were removed. Planned "
           "cutoffs retain their entire unfinished tail."]
    if meta["state"] == "arm-stop":
        out.extend(["", "**Stopped for host load.** The rejected row has no final lease check "
                    "or full throughput measurement. All unfinished work counts against coverage. "
                    "Only complete two-round pairs get a verdict."])

    def table(title, note, fields):
        heads = fields.split("|")
        out.extend(["", "## "+title, "", note, "", line(*heads), line(":---", *(["---:"]*(len(heads)-1)))])

    def row(*items):
        out.append(line(*items))

    pools = list(pooled(trials))
    combined = pools + trials
    table("Busy Git", "Planned arrival through successful terminal observation and actual outer "
          "queue submission through success. Only pooled two-round primary rows receive a verdict.",
          "Case|Planned|Actual submission|Planned <1 s|Actual <1 s|Status")
    for r in combined:
        status = "pass" if r.get("eligible") else "miss" if r["seed"] == "pool" else r["outcome"]
        row(tag(r), dist(r["busy"]), dist(r["actual"]), hit(r["busy"]), hit(r["actual"]), status)
    matches = []
    for a in trials:
        if a["arm"] != "async" or a["outcome"] != "complete" or a["n"] < 2048 or a["width"] != 4:
            continue
        h = next((x for x in trials if x["n"] == a["n"] and x["seed"] == a["seed"]
                  and x["arm"] == "hocket" and x["width"] == 4 and x["outcome"] == "complete"), None)
        if h:
            matches.append((a, h))
    if matches:
        table("Releasing paths by ID", "Descriptive comparison of every timed Git ID in complete "
              "matched rounds, including any idle arrivals. Negative differences favor Hocket. "
              "Differences of p95s compare the two marginal quantiles. Each round shares a backlog.",
              "N|Seed|Hocket faster / tied / slower|Median paired difference|p95 difference|"
              "Burst p95 difference|Paced p95 difference|Elapsed difference s")
        for a, h in matches:
            diff = [v-u for u, v in zip(a["timed"], h["timed"])]
            signs = (sum(x < 0 for x in diff), diff.count(0), sum(x > 0 for x in diff))
            row(a["n"], a["seed"], " / ".join(map(str, signs)), fmt(q(diff, 50)),
                *(fmt(q(h[k])-q(a[k])) for k in ("timed", "burst", "paced")),
                fmt(h["elapsed"]-a["elapsed"], US))
    table("Full arrival schedule", "All timed Git including idle. Git 0 is added only in the "
          "inclusive fraction. Lag counts use a strict 10 ms threshold.",
          "Case|Timed Git|Timed <1 s|Inclusive <1 s|Burst p95|Paced p95|Digest|Digest <1 s|Lag p95 / max|Late")
    for r in combined:
        row(tag(r), dist(r["timed"]), hit(r["timed"]), hit(r["all"]), fmt(q(r["burst"])),
            fmt(q(r["paced"])), dist(r["digest"]), hit(r["digest"]),
            f"{fmt(q(r['lag']))} / {fmt(max(r['lag']))}", sum(t > 10000 for t in r["lag"]))
    table("N+1", "Receipt and dispatch numbers are one-based. Other columns are elapsed from "
          "planned zero. Dispatch is permit order or direct FIFO send order. Inline fixes use no new permit.",
          "Case|Receipt number|Dispatch number|Receipt|Dispatch|Entry|Success")
    for r in trials:
        received, ordinal, *times = r["first"]
        row(tag(r), received, ordinal or "—", *map(fmt, times))
    table("Repair cost in seconds", "From planned zero. Censored rows count unfinished work at infinity "
          "in quantiles and show observed-through-drain rates only. Elapsed ends at the last terminal "
          "observation, even for a rejected run. Max first and last fix show observed work. "
          "Unstarted jobs have waited at least the elapsed duration. Pending items await dispatch. "
          "Unfinished stages also include interrupted work in flight.",
          "Case|Finished / planned|Elapsed|Repairs per s|Max first|Max fix to entry|Finish distribution|"
          "Last fix|Max gap|Pending items|Unfinished stages")
    for r in combined:
        row(tag(r), f"{r['correct']}/{len(r['long'])}", fmt(r["elapsed"], US),
            rate(r) if r["outcome"] != "rejected" else "—",
            fmt(r["maxread"], US), fmt(r["maxfix"], US), dist(r["long"], US),
            fmt(r["worst"], US), fmt(r["gap"], US), r["pending"], r["unsuccessful"])
    table("Where time went", "Busy Git stage p95s are marginal. Post includes dispatch through ack. "
          "SSE slot observation can lag. The last column measures the separate read stage.",
          "Case|Outer|Post|Ack → slot|Slot → entry|Payload|Exit → done|Missing / late slots|Read off → done")
    for r in combined:
        row(tag(r), *(fmt(q(r[f])) for f in ("submit", "dispatch", "ack", "slot", "start", "exit")),
            f"{len(r['busy'])-len(r['slot'])} / {r['late_slots']}", fmt(q(r["off"])))
    table("Occupancy and fairness", "Sampled peaks may not coincide. Active excludes the outer queue "
          "on Hocket and includes it on Python. RSS excludes command descendants. Progress uses "
          "per-source fix counts at the final planned Git time T. Zero counts producers with "
          "no completed repair by then.",
          "Case|Outer|Active|Backend queue|CPU / I/O|Streams / waiting|RSS MiB|1 min load|Free GiB min|"
          "Min–max done by T|Zero|Jain|Worst source Git p95")
    for r in trials:
        _, pending, active, queued, cpu, io, streams, waiting, rss = r["peaks"]
        daemon = r["arm"] == "hocket"
        totals = [x["by_t"] for x in r["sources"]]
        row(tag(r), pending if daemon else queued, active, queued if daemon else "—", f"{cpu} / {io}",
            f"{streams} / {waiting}", f"{rss/1024:.2f}", "%.2f–%.2f" % r["load"], f"{r['free']:.2f}",
            f"{min(totals)}–{max(totals)}", totals.count(0),
            f"{r['jain']:.4f}" if r["jain"] is not None else "—",
            fmt(max(x["git"] for x in r["sources"])))
    table("Producer detail", "First four actual dispatch numbers and last number for each original "
          "producer. Sort the raw permit_no column for every turn. Read and short waits show "
          "two p95s from receipt, through dispatch and through command entry. "
          "In direct mode the second includes any waiting after an early POST. "
          "Short includes Git and digest. Git and digest p95s are planned-to-finish. All exclude Git 0. "
          "Max first and last fix use observed arrivals and completions. Pending counts all "
          "undispatched items. Unstarted counts repairs with no command entry.",
          "Case|Owner → key|First permits … last|By T|Repairs|Pending|Unstarted|Read dispatch / entry|"
          "Max first s|Last fix s|Short dispatch / entry|Git p95|Digest p95")
    for r in trials:
        for s in r["sources"]:
            turns = s["turns"]
            row(tag(r), f"{s['owner']} → {s['key']}", ", ".join(map(str, turns[:4]))+
                (f" … {turns[-1]}" if turns else "—"), s["by_t"], "%d/%d" % s["counts"],
                s["pending"], s["unseen"], f"{fmt(s['read'])} / {fmt(s['read_entry'])}",
                fmt(s["oldest"], US), fmt(s["fix"], US), f"{fmt(s['short'])} / {fmt(s['short_entry'])}",
                fmt(s["git"]), fmt(s["digest"]))
    return "\n".join(out)+"\n"


def render(meta, result):
    files = {"rounds.md": report(meta, result)}
    if any(t["n"] == 128 and t["width"] == 1 for t in result):
        files["boundary.svg"] = boundary(result)
    if list(pooled(result)):
        files["capacity.svg"] = capacity(result)
    return files


def boundary(trials):
    fig = Figure(508, "Does a later command wait for its own developer’s batch?",
                 "128 repairs  ·  All 56 timed Git checks  ·  Planned p95 in seconds on a logarithmic scale")
    arms = ("fixed", "async", "hocket")
    for i, arm in enumerate(arms):
        fig.text(723+110*i, 119, LABEL[arm], COLOR[arm], "end", bold=True)
    fig.text(32, 119, "Policy / sources", bold=True)

    def pos(seconds):
        return 184+106*(1+math.log10(seconds))

    for seconds in (0.1, 1, 10, 100):
        x = pos(seconds)
        fig.line(x, 135, x, 405, "#ac3054" if seconds == 1 else "#bccbd8")
        fig.text(x, 426, f"{seconds} s", anchor="middle")
    for idx, rule in enumerate(("source1", "source4", "direct4", "batch1", "batch4", "batch16")):
        y = 152+47*idx
        fig.text(32, y+5, rule, bold=True)
        fig.line(171, y, 601, y, "#e1e7ed")
        for i, arm in enumerate(arms):
            r = next(x for x in trials if x["n"] == 128 and x["arm"] == arm and x["label"] == rule)
            value = q(r["timed"])/US
            fig.parts.append(f'<circle cx="{pos(value):.2f}" cy="{y+9*(i-1)}" r="4.5" fill="{COLOR[arm]}"/>')
            fig.text(723+110*i, y+5, f"{value:.3f} s", COLOR[arm], "end", bold=True)
    fig.text(32, 463, "Source keeps a fresh FIFO per producer. Batch rotates calls. Direct uses the backend FIFO.")
    fig.text(32, 488, "One run per case. All producers submitted repairs and Git checks. Model waits were simulated.")
    return fig.finish()


def capacity(trials):
    pairs = list(pooled(trials))
    sizes = sorted({r["n"] for r in pairs})
    height = 237 + len(sizes)*151
    fig = Figure(height, "Four producers sharing one client and two starts",
                 "Busy Git p95 from planned arrival  ·  Two rounds pooled per releasing path  ·  Fixed observed once")
    for x, label in ((32, "Repairs"), (137, "Path"), (655, "p95"), (786, "Repairs/s"), (945, "Max first wait")):
        fig.text(x, 115, label, anchor="start" if x < 200 else "end", bold=True)
    rows = pairs+[r for r in trials if r["n"] in sizes and r["width"] == 4 and r["arm"] == "fixed"]
    maximum = max(1000, 100*math.ceil(max(q(r["busy"]) for r in rows if r["arm"] != "fixed")/100000))

    def x(ms):
        return 239+310*ms/maximum

    bottom = 125+len(sizes)*151
    fig.line(x(1000), 130, x(1000), bottom, "#ad2546", 1.5)
    fig.text(x(1000), bottom+20, "1 s", "#ad2546", "middle")
    for j, n in enumerate(sizes):
        y = 157+151*j
        fig.text(32, y+2, f"{n:,}", bold=True)
        for i, arm in enumerate(("async", "hocket", "fixed")):
            r = next(a for a in rows if a["n"] == n and a["arm"] == arm)
            t, c = y+i*44, COLOR[arm]
            fig.text(137, t+2, LABEL[arm], c, bold=True)
            p = q(r["busy"])/1000
            if arm == "fixed":
                text = f"{r['correct']:,} of {n:,} finished"
                if r["pending"]:
                    text += " (cutoff)"
                fig.text(239, t+2, text, c, size=14)
            else:
                fig.line(x(0), t-3, x(p), t-3, c, 9)
            fig.text(655, t+2, f"{p:.1f} ms", c, "end", size=14, bold=True)
            fig.text(786, t+2, rate(r) if not r["pending"] else "—", c, "end")
            fig.text(945, t+2, ("≥" if r["pending"] else "")+
                     fmt(r["elapsed"] if r["pending"] else r["maxread"], US)+" s", c, "end")
    fig.text(32, bottom+57, "Fixed cutoffs leave repairs waiting. No full throughput is inferred from those windows.")
    fig.text(32, bottom+82, "Two CPU and two I/O slots  ·  16 simulated streams  ·  Shared host  ·  Git 0 separate")
    return fig.finish()
