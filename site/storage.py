"""Render the worktree comparison from the archived batch summaries."""
import csv
import json
import math
from pathlib import Path

DOCS = Path(__file__).resolve().parents[1] / "docs"
CSV = "workspace-storage.csv"
IMAGE = DOCS / "images" / "workspace-storage.svg"
REPOS = {"vscode": "VS Code", "kubernetes": "Kubernetes", "django": "Django", "tokio": "Tokio"}
COUNTS = (1, 4, 8, 16, 32)
METRICS = ("idle_mib", "create_s", "batch_result_s", "through_s", "total_s")


def measurements():
    with (DOCS / CSV).open(encoding="utf-8", newline="") as f:
        rows = list(csv.DictReader(f))
    data = {(r["repo"], int(r["n"]), r["arm"]): r for r in rows}
    expected = {(key, n, arm) for key in REPOS for n in COUNTS for arm in "GH"}
    if set(data) != expected or len(rows) != len(expected):
        raise ValueError("Missing or duplicate workspace measurement")
    for (_, n, _), row in data.items():
        for column in (*METRICS, "active_mib"):
            if column == "active_mib" and n != 32:
                if row[column]:
                    raise ValueError("Only the largest batch included active reads")
                continue
            value = float(row[column])
            if not math.isfinite(value) or value <= 0:
                raise ValueError(f"Invalid {column} in {row['repo']}")
        if not math.isclose(float(row["total_s"]), float(row["through_s"]) + float(row["delete_s"])):
            raise ValueError("Check the reported deletion time")
    return data


def pairs(data, git, hocket, column="idle_mib"):
    return [(float(data[k, git, "G"][column]), float(data[k, hocket, "H"][column])) for k in REPOS]


def chart(values, overview=False):
    """The table, values and bars render without JavaScript."""
    peak = max(max(pair) for pair in values)
    rows = []
    for label, (g, h) in zip(REPOS.values(), values):
        change = "" if overview else f'<td>{(h/g - 1):+.1%}</td>'
        rows.append(f'<tr><th scope="row">{label}</th>'
                    f'<td aria-hidden="true"><i style="width:{g/peak:.3%}"></i>'
                    f'<i style="width:{h/peak:.3%}"></i></td>'
                    f'<td>{g:,.1f}</td><td>{h:,.1f}</td>{change}</tr>')
    caption = "Idle space in MiB" if overview else "Idle space in MiB · 32 copies per side"
    labels = ("4 Git", "16 Hocket") if overview else ("Git", "Hocket", "Change")
    headings = "".join(f'<th scope="col">{title}</th>' for title in labels)
    return (f'<table class="allocation"><caption>{caption}</caption>'
            '<thead><tr><th scope="col">Repository</th><th aria-hidden="true"></th>'
            f'{headings}</tr></thead>'
            '<tbody>' + '\n'.join(rows) + '</tbody></table>')


def readme_chart(values):
    # Bars share a zero baseline. Keep numbers outside so the smallest stays readable.
    peak = max(max(pair) for pair in values)
    lines = ['<svg xmlns="http://www.w3.org/2000/svg" width="830" height="312" viewBox="0 0 830 312"',
             '     role="img" aria-labelledby="title desc" font-family="Arial, sans-serif" font-size="20" fill="#211e19">',
             '  <title id="title">Idle space after verification, in MiB</title>',
             '  <desc id="desc">Four Git worktrees in black and sixteen Hocket workspaces in red. '
             'Each pair uses the same repository and all bars start at zero.</desc>',
             '  <rect width="830" height="312" fill="#faf7ef"/>',
             '  <path d="M22 51H808 M22 56H808 M22 297H808" stroke="#211e19"/>',
             '  <g font-weight="bold" font-size="18">',
             '    <text x="23" y="35">Idle space · MiB</text>',
             '    <path d="M321 29h28" stroke="#211e19" stroke-width="8"/>',
             '    <text x="361" y="35">4 Git worktrees</text>',
             '    <path d="M545 29h28" stroke="#bb361a" stroke-width="8"/>',
             '    <text x="585" y="35" fill="#bb361a">16 Hocket workspaces</text>',
             '  </g>',
             '  <path d="M169 57V297 M300 57V297 M431 57V297 M562 57V297 M693 57V297" stroke="#ded9cc"/>']
    for i, (label, pair) in enumerate(zip(REPOS.values(), values)):
        y = 86 + i * 60
        if i:
            lines.append(f'  <path d="M22 {y-30}H808" stroke="#d3cec0"/>')
        lines.append(f'  <text x="23" y="{y+7}">{label}</text>')
        for offset, color, value in zip((-11, 11), ("#211e19", "#bb361a"), pair):
            length = 524 * value / peak
            lines.append(f'  <rect x="169" y="{y+offset-6}" width="{length:.2f}" height="12" fill="{color}"/>')
            lines.append(f'  <text x="{179+length:.2f}" y="{y+offset+6}" fill="{color}" font-size="18">{value:,.1f}</text>')
    return "\n".join(lines + ["</svg>", ""])


def results():
    data = measurements()
    mixed = pairs(data, 4, 16)
    if IMAGE.read_text(encoding="utf-8") != readme_chart(mixed):
        raise ValueError("Regenerate the README chart with python3 site/storage.py")
    series = {n: {k: pairs(data, n, n, k) for k in METRICS} for n in COUNTS}
    active = pairs(data, 32, 32, "active_mib")
    # Check the headline and ranges quoted in the overview and search metadata.
    if any(h >= g for g, h in mixed):
        raise ValueError("Recheck the 16 vs 4 workspace claim")
    for group, bounds in ((series[32]["idle_mib"], (82.0, 97.3)), (active, (70.3, 97.0))):
        savings = [round(100 * (1 - h / g), 1) for g, h in group]
        if (min(savings), max(savings)) != bounds:
            raise ValueError("Recheck the four-repository storage claims")
    return dict(storage_overview=chart(mixed, overview=True),
                storage_chart=chart(series[32]["idle_mib"]),
                storage_data=json.dumps(series, separators=(",", ":")),
                active_rows="\n".join(
                    f'<tr><th scope="row">{name}</th><td>{g:,.1f}</td><td>{h:,.1f}</td>'
                    f'<td>{100*(1-h/g):.1f}%</td></tr>' for name, (g, h) in zip(REPOS.values(), active)))


if __name__ == "__main__":
    IMAGE.write_text(readme_chart(pairs(measurements(), 4, 16)), encoding="utf-8")
