"""Generate Markdown tables and accessible SVG plots from verified records."""
import math
from html import escape

from audit import ARMS, percentile, values

LABEL = {"fixed": "Fixed", "async": "asyncio", "hocket": "Hocket"}
COLOR = {"fixed": "#794416", "async": "#184c91", "hocket": "#01735c"}


def ms(t):
    return "—" if t is None else f"{t/1000:.3f}"


def quantiles(rows, end):
    return [ms(percentile(values(rows, end), p)) for p in (50, 95, 99)]


def hit(rows):
    return f"{sum(x < 1_000_000 for x in values(rows))}/{len(rows)}"


def sections(chosen, warm, runs):
    lines = ["# Offline repair replay by round", "",
             "All Git timings are milliseconds. A dash marks an empty group. "
             "Pooled rows use raw observations. Each arm ran 1,024 repairs per round. "
             "See the [protocol](../../scripts/bench/repair/PROTOCOL.md).", ""]

    def row(*cells):
        lines.append("| " + " | ".join(str(cell) for cell in cells) + " |")

    def table(title, heads):
        lines.extend(["", f"## {title}", ""])
        row(*heads.split("/"))
        lines.append("|:---|" + "---:|" * heads.count("/"))

    table("Busy Git probes", "Arm/Round/n/Start p50/p95/p99/Finish p50/p95/p99/Under 1 s")
    for (arm, seed), r in runs.items():
        busy = r["busy"]
        row(LABEL[arm], seed, len(busy), *quantiles(busy, "start"),
            *quantiles(busy, "done"), hit(busy))

    if any(r["idle"] for r in runs.values()):
        table("All timed probes excluding Git 0",
              "Arm/Round/n/Start p50/p95/p99/Finish p50/p95/p99/Under 1 s")
        for (arm, seed), r in runs.items():
            timed = r["timed"]
            row(LABEL[arm], seed, len(timed), *quantiles(timed, "start"),
                *quantiles(timed, "done"), hit(timed))
    else:
        lines.extend(["", "Every scheduled probe arrived during the busy period. "
                      "The busy and all-timed populations coincide. Git 0 is separate."])

    table("Completion p95 by planned arrival",
          "Arm/Round/Burst/Paced/Common busy n/Common busy/Idle n/Idle")
    for (arm, seed), r in runs.items():
        row(LABEL[arm], seed, *[ms(percentile(values(r[k]), 95)) for k in ("burst", "paced")],
            len(r["common"]), ms(percentile(values(r["common"]), 95)),
            len(r["idle"]), ms(percentile(values(r["idle"]), 95)))
    lines.extend(["", "Burst covers Git 1–40 and paced covers Git 41–160. "
                  "Common busy uses only IDs due while all arms in the round still had repairs."])

    table("Arrival and admission delays for timed probes",
          "Arm/Round/Lag p95/Max lag/Submit to ack p95/Due to finish p95/Entry to finish p95")
    for (arm, seed), r in runs.items():
        timed = r["timed"]
        lag = values(timed, "submit", "due")
        row(LABEL[arm], seed, ms(percentile(lag, 95)), ms(max(lag)),
            ms(percentile(values(timed, "ack"), 95)),
            ms(percentile(values(timed, "done", "due"), 95)),
            ms(percentile(values(timed, "done", "start"), 95)))

    table("Git 0 at position 1,025", "Arm/Round/Submitted at/Submit to ack/To start/To finish")
    for (arm, seed), r in runs.items():
        if seed != "pool":
            first = r["first"][0]
            row(LABEL[arm], seed, ms(first["submit"]),
                *[ms(first[k] - first["submit"]) for k in ("ack", "start", "done")])

    table("Repairs and batch duration in seconds",
          "Arm/Round/Correct/Batch/Repairs per s/Last fix/Max start/p50/p95/p99/Max/Over 60 s")
    for (arm, seed), r in runs.items():
        duration = sum(r["batch"]) / 1e6
        x = r["long"]
        row(LABEL[arm], seed, f"{len(x)}/{len(x)}", f"{duration:.3f}", f"{len(x)/duration:.3f}",
            f"{sum(r['finish'])/1e6:.3f}", f"{max(values(r['read'], 'start'))/1e6:.3f}",
            *[f"{percentile(x, p)/1e6:.3f}" for p in (50, 95, 99, 100)],
            sum(v > 60_000_000 for v in x))
    lines.extend(["", "Pooled batch and last-fix columns sum durations across serial runs. "
                  "Max start measures read submission to command entry. "
                  "All validated rounds had zero errors, retries, timeouts, unfinished jobs, "
                  "outstanding leases and leftover run directories."])

    table("When repairs reenter the queue",
          "Arm/Round/First fix submitted at s/First fix entered at s/"
          "Off to read terminal p95 ms/Fixes before Git 40/Before Git 100/Before Git 120")
    for (arm, seed), r in runs.items():
        if seed == "pool":
            continue
        submissions = [f["submit"] for f in r["fix"]]
        row(LABEL[arm], seed, f"{min(submissions)/1e6:.3f}",
            f"{min(f['start'] for f in r['fix'])/1e6:.3f}",
            ms(percentile(values(r["read"], "done", "off"), 95)),
            *[sum(t < r["timed"][i-1]["submit"] for t in submissions) for i in (40, 100, 120)])
    lines.extend(["", "Git 40, 100 and 120 are due at 4, 19 and 24 seconds. Counts are "
                  "fix submissions before the probe submission. Fixed continues inline. "
                  "Off is timer expiry as observed in Python or stream release as received via SSE. "
                  "This diagnostic includes compute reacquisition and cleanup."])

    table("Sampled maxima",
          "Arm/Round/Samples/Client pending/Active/Queued/CPU/IO/Streams/Waiters/RSS MiB")
    for (arm, seed), r in runs.items():
        peaks = list(map(max, zip(*r["samples"])))
        row(LABEL[arm], seed, len(r["samples"]), *peaks[1:-1], f"{peaks[-1]/1024:.2f}")
    lines.extend(["", "Maxima need not coincide. Active includes queued stages. "
                  "Client pending counts Hocket submissions awaiting POST. "
                  "RSS covers driver and daemon only. All streams are simulated."])

    table("Warm runs only", "Seed/Arm or launcher/Git completion p95/Batch seconds")
    for (seed, name), r in warm.items():
        row(seed, name, ms(percentile(values(r["timed"]), 95)), f"{r['batch'][0]/1e6:.3f}")
    lines.extend(["", f"Selected **{chosen}** for both Python arms. "
                  "All six warm runs are excluded from the matched series.", ""])
    return "\n".join(lines)


class Figure:
    def __init__(self, height, title, subtitle):
        self.parts = [
            f'<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 980 {height}" '
            f'width="980" height="{height}" role="img" aria-labelledby="title desc">',
            f'<title id="title">{escape(title)}</title><desc id="desc">{escape(subtitle)}</desc>',
            f'<rect width="980" height="{height}" fill="#fbfcfe"/>',
            '<g font-family="system-ui, sans-serif" fill="#142f48" font-size="15">',
        ]
        self.text(32, 42, title, size=24, bold=True)
        self.text(32, 72, subtitle)

    def text(self, x, y, label, color="#142f48", anchor="start", size=15, bold=False):
        self.parts.append(f'<text x="{x:.1f}" y="{y:.1f}" fill="{color}" text-anchor="{anchor}" '
                          f'font-size="{size}" font-weight="{700 if bold else 400}">'
                          f'{escape(str(label))}</text>')

    def line(self, x1, y1, x2, y2, color="#cbd6e2", width=1):
        self.parts.append(f'<path d="M{x1:.1f} {y1:.1f} L{x2:.1f} {y2:.1f}" '
                          f'stroke="{color}" stroke-width="{width}"/>')

    def finish(self):
        return "\n".join(self.parts + ["</g></svg>", ""])


def overview(runs):
    fig = Figure(380, "Busy Git completion after 1,024 repair submissions",
                 "Offline replay  ·  Three matched rounds  ·  Pooled p95 and range of round p95s")
    fig.text(32, 116, "Scheduler", bold=True)
    fig.text(163, 116, "Seconds (log scale)", bold=True)
    for x, label in [(642, "p95"), (799, "Under 1 s"), (948, "Repairs/s")]:
        fig.text(x, 116, label, anchor="end", bold=True)

    def pos(us):
        return 163 + 93 * (math.log10(us/1e6) + 1)

    for tick in (.1, 1, 10, 100, 1000):
        x = pos(tick * 1e6)
        color = "#bb2447" if tick == 1 else "#cbd6e2"
        fig.line(x, 132, x, 297, color, 2 if tick == 1 else 1)
        fig.text(x, 319, tick, "#bb2447" if tick == 1 else "#42576b", "middle")
    for i, arm in enumerate(ARMS):
        y, c = 163 + 55 * i, COLOR[arm]
        fig.text(32, y + 5, LABEL[arm], c, bold=True)
        p = [percentile(values(runs[arm, s]["busy"]), 95) for s in (1, 2, 3, "pool")]
        fig.line(pos(min(p)), y, pos(max(p)), y, c, 4)
        fig.parts.append(f'<circle cx="{pos(p[-1]):.1f}" cy="{y}" r="6" fill="{c}"/>')
        r = runs[arm, "pool"]
        for x, label in [(642, f"{p[-1]/1e6:.3f} s"), (799, hit(r["busy"])),
                         (948, f"{len(r['long'])*1e6/sum(r['batch']):.2f}")]:
            fig.text(x, y + 5, label, c, "end", 17, True)
    fig.text(32, 357, "Target  ·  Busy p95 below 1 s in every round and pooled. "
             "Git at position 1,025 is reported separately.")
    return fig.finish()


def arrivals(runs):
    fig = Figure(578, "How long did a Git probe wait as the batch drained?",
                 "Median submit-to-finish time by scheduled probe ID across three runs  ·  "
                 "Different vertical scales")
    for arms, top, height in [(("fixed",), 126, 107), (("async", "hocket"), 302, 174)]:
        curves = {}
        for i, arm in enumerate(arms):
            fig.line(95 + 180*i, top-20, 124 + 180*i, top-20, COLOR[arm], 4)
            fig.text(132 + 180*i, top-14, LABEL[arm], COLOR[arm], bold=True)
            series = [values(runs[arm, s]["timed"]) for s in (1, 2, 3)]
            curves[arm] = [sorted(v)[1]/1e6 for v in zip(*series)]
        limit = 20 * math.ceil(max(map(max, curves.values())) / 20)
        for k in range(5):
            y = top + height * (1-k/4)
            fig.line(90, y, 940, y)
            fig.text(80, y+5, f"{k*limit/4:g} s", anchor="end", size=13)
        for t in [0, 4, 10, 15, 20, 25, 30, 34]:
            x = 90 + 25*t
            fig.line(x, top, x, top+height)
            if top == 302:
                fig.text(x, top+height+24, f"{t} s", anchor="middle")
        for arm, seconds in curves.items():
            times = [r["due"]/1e6 for r in runs[arm, 1]["timed"]]
            points = " ".join(f"{90+t*25:.1f},{top+height*(1-v/limit):.1f}"
                              for t, v in zip(times, seconds))
            fig.parts.append(f'<polyline fill="none" stroke="{COLOR[arm]}" '
                             f'stroke-width="3" points="{points}"/>')
    fig.text(32, 536, "Planned arrival since the initial burst of 1,024 repairs", bold=True)
    fig.text(32, 560, "40 probes through 4 s, then 120 through 34 s. "
             "All use the ordinary queue. Model waits are timers.")
    return fig.finish()


def render(chosen, warm, runs):
    return {"rounds.md": sections(chosen, warm, runs),
            "busy.svg": overview(runs), "arrivals.svg": arrivals(runs)}
