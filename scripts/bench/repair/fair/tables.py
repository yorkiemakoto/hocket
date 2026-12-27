"""Derived tables and figures. Time values remain integer us until display."""
import math

from audit import ARMS, percentile, values
from report import COLOR, LABEL, Figure

ROUNDS = (1, 2, 3, "pool")


def fmt(value, unit=1000):
    return "—" if value is None else f"{value / unit:.3f}"


def distribution(numbers, unit=1000):
    if not numbers:
        return "—"
    return " / ".join(fmt(percentile(numbers, p), unit) for p in (50, 95, 99))


def durations(rows, begin="due", end="done"):
    return [r[end] - r[begin] for r in rows if r.get(begin) is not None and r.get(end) is not None]


def p95(rows, begin="due", end="done"):
    return percentile(durations(rows, begin, end), 95)


def hits(rows, begin="due"):
    return f"{sum(t < 1_000_000 for t in durations(rows, begin))}/{len(rows)}"


def rate(r):
    return f"{len(r['long'])*1e6/sum(r['batch']):.3f}"


def rounds(runs):
    for arm in ARMS:
        for s in ROUNDS:
            yield LABEL[arm], s, runs[arm, s]


def reads_ahead(r, field):
    return sum(row[field] < r["first"][0][field] for row in r["read"])


def phases(h, a, burst):
    return " / ".join(fmt(p95([r for r in g if (r["id"] <= 40) == burst])) for g in (h, a))


def line(*items):
    return "| " + " | ".join(map(str, items)) + " |"


def sections(meta, warm, controls, anchors, runs, old):
    from verify import passed
    out = ["# Client admission at 1,024 repairs", "",
           "[Report](https://github.com/yorkiemakoto/hocket/blob/a01981a68ea14ec3799307f0fcd70e77024fd3cd/docs/repair-fair.md) · [Protocol](https://github.com/yorkiemakoto/hocket/blob/a01981a68ea14ec3799307f0fcd70e77024fd3cd/scripts/bench/repair/fair/PROTOCOL.md) · "
           "[Raw data](./) · [Run order](series.json)", "",
           "Times are **milliseconds** except where marked. Triples are nearest-rank "
           "p50 / p95 / p99 over individual observations. A dash means unavailable. "
           "Each arm ran three times. Pooling preserves every observation. "
           "All scheduled jobs succeeded. Zero failures, timeouts, retries, cancellations, "
           "unfinished jobs, residual leases or trees."]

    def table(title, headers, note=""):
        heads = headers.split("|")
        out.extend(["", "## " + title, ""])
        if note:
            out.extend([note, ""])
        out.extend([line(*heads), line(":---", *(["---:"]*(len(heads)-1)))])

    def row(*items):
        out.append(line(*items))

    table("Busy Git completion", "Arm|Round|Planned|Actual submit|Planned <1 s|Submit <1 s|Gate",
          "IDs 1–160 due before the final repair. The gate uses planned arrival and requires "
          "at least 100 busy observations per round. Git 0 is separate.")
    for label, s, r in rounds(runs):
        g = r["busy"]
        row(label, s, distribution(durations(g)), distribution(durations(g, "submit")),
            hits(g), hits(g, "submit"), "pass" if passed(r) else "miss")

    table("Matched Hocket and asyncio observations",
          "Round|Hocket faster|Ties|Asyncio faster|Median Hocket minus asyncio|"
          "Burst p95 Hocket / asyncio|Paced p95 Hocket / asyncio",
          "Pair by round and timed Git ID from the common busy prefix. Compare time from "
          "planned arrival through success. Shared backlogs make observations dependent.")
    for s in ROUNDS:
        h, a = (runs[arm, s]["common"] for arm in ("hocket", "async"))
        differences = [x - y for x, y in zip(durations(h), durations(a))]
        row(s, sum(t < 0 for t in differences), differences.count(0), sum(t > 0 for t in differences),
            fmt(percentile(differences, 50)), phases(h, a, True), phases(h, a, False))

    table("All scheduled checks", "Arm|Round|Subset|Planned|Actual submit|Planned <1 s|Submit <1 s",
          "Burst covers 1–40. Paced covers 41–160. Common includes only timed probes busy "
          "on all arms in the matching round. All includes Git 0. Subsets overlap.")
    for label, s, r in rounds(runs):
        for name in ("burst", "paced", "common", "idle", "timed", "first", "all"):
            g = r[name] if name != "all" else r["first"] + r["timed"]
            row(label, s, "N+1" if name == "first" else name, distribution(durations(g)),
                distribution(durations(g, "submit")), hits(g), hits(g, "submit"))

    table("Admission and command entry", "Arm|Round|Lag|Max lag|>10 ms|Due to entry|Submit to entry",
          "All timed probes, including idle. Lag is actual submission minus planned time.")
    for label, s, r in rounds(runs):
        g = r["timed"]
        lag = durations(g, "due", "submit")
        row(label, s, distribution(lag), fmt(max(lag)), sum(t > 10000 for t in lag),
            distribution(durations(g, "due", "start")), distribution(values(g, "start")))

    table("Busy Git stages at p95", "Arm|Round|Due → submit|Outer wait|Dispatch → ack|Ack → slot|"
          "Slot → entry|Payload|Exit → done|Missing / late slot",
          "Outer wait runs from submit through dispatch. Local dispatch enters the compute "
          "queue directly. Hocket ack is POST confirmation and slot is the first SSE lease "
          "observation. Slot to entry includes setup and interpreter startup. Exit to done "
          "includes teardown, removal and terminal observation. Stage percentiles do not add.")
    for label, s, r in rounds(runs):
        g = r["busy"]
        path = ["due", "submit", "dispatch", "ack", "slot", "start", "exit", "done"]
        missing = sum(x["slot"] is None for x in g)
        late = sum(x["slot"] is not None and x["slot"] > x["start"] for x in g)
        row(label, s, *(fmt(p95(g, a, b)) for a, b in zip(path, path[1:])), f"{missing} / {late}")

    table("Reentry and progress", "Arm|Round|Off → cleanup|Cleanup → read done|Off → done|Fix due → entry|Fix submit → entry|"
          "Max fix wait|Fixes done by 4 / 24 / 34 s|Max gap s|Missing cleanup",
          "First five timing columns show p95. Fixed keeps the original pair. Off is timer end "
          "or the first observed SSE stream release. Cleanup starts at local removal or "
          "observed compute reacquisition. Max gap includes the initial wait for the first fix.")
    for label, s, r in rounds(runs):
        read, fix = r["read"], r["fix"]
        progress = " / ".join(str(sum(x["done"] <= t*1e6 for x in fix)) for t in (4, 24, 34))
        finished = sorted(f["done"] for f in fix)
        gap = max(b-a for a, b in zip([0]+finished, finished)) if s != "pool" else None
        row(label, s, fmt(p95(read, "off", "cleanup")), fmt(p95(read, "cleanup", "done")),
            fmt(p95(read, "off")), fmt(p95(fix, "due", "start")), fmt(p95(fix, "submit", "start")),
            fmt(max(values(fix, "start"))), progress,
            fmt(gap, 1e6), sum(x["cleanup"] is None for x in read))

    table("Repairs and batch time in seconds", "Arm|Round|Correct|Batch s|Repairs per s|"
          "Max first wait|Submit → fix done|Worst|>60 s",
          "Maximum first wait is read submission to command entry. Batch ends at the last "
          "terminal observation, including idle probes. Pooled batch sums serial durations.")
    for label, s, r in rounds(runs):
        row(label, s, len(r["long"]), fmt(sum(r["batch"]), 1e6), rate(r),
            fmt(max(values(r["read"], "start")), 1e6), distribution(r["long"], 1e6),
            fmt(max(r["long"]), 1e6), sum(t > 60e6 for t in r["long"]))

    table("Capacity and host samples", "Arm|Round|Window|Outer|Active|Daemon queue|CPU|I/O|"
          "Streams|Stream queue|RSS MiB|Load 1 min range|Min free GiB",
          "Window peak uses recorded dispatch and release, counting an inline fix once. "
          "Other peaks are sampled and need not coincide. Python active includes outer waits. "
          "Hocket active excludes the client queue. RSS excludes command descendants.")
    for label, s, r in rounds(runs):
        _, pending, active, queued, cpu, io, streams, waiting, rss = map(max, zip(*r["samples"]))
        h = label == LABEL["hocket"]
        load = [x[1] for x in r["health"]]
        row(label, s, max(r["permits"]), pending if h else queued, active, queued if h else "—",
            cpu, io, streams, waiting, f"{rss/1024:.2f}", f"{min(load):.2f}–{max(load):.2f}",
            f"{min(x[-1] for x in r['health'])/2**30:.2f}")

    table("Original observations and adjacent anchors",
          "Arm|Series|Planned busy p95|Submit p95|Ack → entry|Entry → done|Read off → done|"
          "Fix due → entry|Batch s|Repairs per s",
          "Unmodified v1 FIFO arms. The last row per arm is a fresh seed 2 anchor run immediately "
          "before its v2 counterpart. V1 did not measure dispatch, slot or exit. Python ack "
          "in v1 equals submit. Timing intervals are p95.")
    for arm in ARMS:
        for s in (*ROUNDS, "anchor 2"):
            r = anchors[arm] if s == "anchor 2" else old[arm, s]
            g = r["busy"]
            row(LABEL[arm], s, fmt(p95(g)), fmt(p95(g, "submit")), fmt(p95(g, "ack", "start")),
                fmt(p95(g, "start")), fmt(p95(r["read"], "off")), fmt(p95(r["fix"], "due", "start")),
                fmt(sum(r["batch"]), 1e6), rate(r))

    table("Position N+1 and queue order", "Arm|Round|v1 reads entered first|v2 reads dispatched first|"
          "v2 reads entered first|v1 planned → done|v2 planned → done|v2 actual → done",
          "Git 0 arrived after all 1,024 reads were submitted. Entry order can differ from "
          "dispatch order when two slots run concurrently.")
    for arm in ARMS:
        for s in (1, 2, 3):
            r, prev = runs[arm, s], old[arm, s]
            row(LABEL[arm], s, reads_ahead(prev, "start"), reads_ahead(r, "dispatch"),
                reads_ahead(r, "start"), fmt(p95(prev["first"])), fmt(p95(r["first"])),
                fmt(p95(r["first"], "submit")))

    table("Controls at 48 repairs", "Arm|Producer keys|Reads dispatched first|Reads entered first|"
          "N+1|Timed Git|Digest",
          "104 swaps a/b to b/a. 105 uses a/a. Each has ten timed Git and ten digest commands. "
          "The two seeds draw different wait samples. Timings begin at planned arrival.")
    for (arm, seed), r in controls.items():
        row(LABEL[arm], "b/a" if seed == 104 else "a/a", reads_ahead(r, "dispatch"),
            reads_ahead(r, "start"), fmt(p95(r["first"])),
            *(distribution(durations([t for t in r["timed"] if t["kind"] == k]))
              for k in ("git", "digest")))

    table("Asyncio selection at 48 repairs", "Driver and launcher|Seed 101|Seed 102|Sum p95|Sum batch s",
          "Timed planned Git p95, 20 probes per trial. " +
          ", ".join(f"{k} = Python {v}" for k, v in meta["versions"].items()) +
          ". Selected **" + meta["selected"] + "**. The base driver runs the payload on all arms.")
    for candidate, seed in warm:
        if seed == 101:
            pair = [warm[candidate, s] for s in (101, 102)]
            scores = [p95(r["timed"]) for r in pair]
            row(candidate, *map(fmt, scores), fmt(sum(scores)), fmt(sum(r["batch"][0] for r in pair), 1e6))
    return "\n".join(out) + "\n"


def comparison(runs, old):
    fig = Figure(440, "Busy Git completion from planned arrival",
                 "1,024 repairs  ·  Three matched rounds per arm  ·  Pooled p95 on a logarithmic scale")
    for x, name in ((32, "Arm"), (715, "FIFO"), (839, "Fair client"), (948, "<1 s")):
        fig.text(x, 118, name, anchor="start" if x == 32 else "end", bold=True)

    def pos(us):
        return 157 + 103*(math.log10(us/1e6) + 2)

    for tick in (.01, .1, 1, 10, 100):
        x = pos(tick*1e6)
        c = "#ad2546" if tick == 1 else "#c3ccda"
        fig.line(x, 137, x, 335, c, 2 if tick == 1 else 1)
        fig.text(x, 357, f"{tick} s", "#ad2546" if tick == 1 else "#465973", "middle")
    for i, arm in enumerate(ARMS):
        y, c = 165 + 72*i, COLOR[arm]
        g = runs[arm, "pool"]["busy"]
        before, after = p95(old[arm, "pool"]["busy"]), p95(g)
        fig.text(32, y+5, LABEL[arm], c, bold=True)
        fig.line(pos(after), y, pos(before), y, "#9facbe", 2)
        for v, fill in ((before, "#fbfcfe"), (after, c)):
            fig.parts.append(f'<circle cx="{pos(v):.1f}" cy="{y}" r="6" stroke-width="2" '
                             f'stroke="{c}" fill="{fill}"/>')
        for x, label in ((715, f"{before/1e6:.3f} s"), (839, f"{after/1e3:.1f} ms"), (948, hits(g))):
            fig.text(x, y+5, label, c, "end", bold=True)
    fig.text(32, 392, "Open circles show the original FIFO runs. Filled circles and counts show shared client admission.")
    fig.text(32, 417, "Two CPU and two I/O slots  ·  Offline waits  ·  Git 0 separate  ·  The stock daemon is unchanged.")
    return fig.finish()


def arrivals(runs):
    fig = Figure(660, "Each scheduled Git check during the backlog",
                 "Planned arrival to completion in milliseconds  ·  Three rounds overlaid  ·  Git 0 separate")
    for idx, arm in enumerate(ARMS):
        top, c = 127 + 163*idx, COLOR[arm]
        sets = [runs[arm, s]["timed"] for s in (1, 2, 3)]
        peak = max(max(durations(g)) for g in sets)
        maximum = max(100, math.ceil(peak/100000)*100)
        fig.text(32, top-12, LABEL[arm], c, bold=True)
        for y, label in ((top, maximum), (top+105, 0)):
            fig.line(105, y, 935, y)
            fig.text(92, y+5, f"{label} ms", anchor="end", size=13)
        for t in (0, 4, 10, 15, 20, 25, 30, 34):
            x = 105 + 830*t/34
            fig.line(x, top, x, top+105, "#77879c" if t == 4 else "#d9e0ea")
            if idx == 2:
                fig.text(x, top+129, f"{t} s", anchor="middle")
        for i, rows in enumerate(sets):
            for r in rows:
                x = 105 + 830*r["due"]/34000000
                y = top + 105 - 105*(r["done"]-r["due"])/(1000*maximum)
                fig.parts.append(f'<circle cx="{x:.2f}" cy="{y:.2f}" r="2.3" fill="{c}" '
                                 f'opacity="0.55"><title>Round {i+1}, Git {r["id"]}, '
                                 f'{fmt(r["done"]-r["due"])} ms</title></circle>')
    fig.text(32, 617, "Planned arrival after injection  ·  40 burst probes to 4 s, then 120 paced probes to 34 s", bold=True)
    fig.text(32, 642, "Vertical scales vary by arm. Dots include all timed checks, including any due after the last repair.")
    return fig.finish()


def render(meta, warm, controls, anchors, runs, old):
    return {"rounds.md": sections(meta, warm, controls, anchors, runs, old),
            "busy.svg": comparison(runs, old), "arrivals.svg": arrivals(runs)}
