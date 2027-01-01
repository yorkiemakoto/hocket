"""Build Hocket's static GitHub Pages site and check its public links."""
import csv
import hashlib
import json
import re
import shutil
from html import escape
from html.parser import HTMLParser
from pathlib import Path
from urllib.parse import urljoin, urlsplit
from xml.etree import ElementTree as ET

import storage

SITE = Path(__file__).resolve().parent
ROOT = SITE.parent
OUT = ROOT / "_site"
BASE = "https://yorkiemakoto.github.io/hocket/"
REPO = "https://github.com/yorkiemakoto/hocket"
DOCS = REPO + "/blob/main/docs/"
PAGES = {
    "": (
        "home", "Hocket — Single-host execution kernel for coding agents",
        "Run trusted coding agents on one host. Install Hocket with Homebrew and run hocket demo "
        "to compare workspace storage with Git worktrees on your own machine.",
    ),
    "docs/": (
        "docs", "Install Hocket with Homebrew and run hocket demo | Hocket documentation",
        "Install prebuilt binaries on macOS or Linux, compare disk usage offline with hocket demo, "
        "then run your first task with hocketd and read its logs.",
    ),
    "dsh/": (
        "dsh", "Hocket for DeepSeek Harness (DSH) — Try two fixes in parallel",
        "Install the Hocket plugin for DeepSeek Harness. Run two fixes from the same local files, "
        "choose parallel or adaptive trials and review the tested patch before applying it.",
    ),
    "workspaces/": (
        "workspaces", "Workspace Merge — Test an agent fix with your latest edits | Hocket",
        "Merge a saved trial with your latest tracked edits in a new Hocket workspace. "
        "Handle conflicts, retest and review in DSH, or use Python and the HTTP API.",
    ),
    "examples/": (
        "examples", "Repair a Python bug in two Git worktrees | Hocket examples",
        "Walk through a local code fix with Hocket. Test a boundary condition, inspect the patch, "
        "observe a mock wait and follow task events over HTTP.",
    ),
    "operations/": (
        "operations", "Task queues, slot limits and recovery | Hocket operations",
        "Trace a Hocket task, read queue metrics, choose CPU and I/O slots, "
        "diagnose timeouts and recover task history with SQLite.",
    ),
    "benchmarks/": (
        "benchmarks", "Git latency and backlog across 64 agent sessions | Hocket",
        "Compare Hocket and asyncio in a 64-session offline replay on one Mac. "
        "Explore Git p95 latency, backlog, CPU use, measured builds and downloadable timings.",
    ),
    "git-worktree/": (
        "worktree", "Hocket workspaces vs. Git worktrees — Storage and timing",
        "Compare disk usage and time to results for 1 to 32 Hocket workspaces and Git worktrees "
        "on one Mac. Explore VS Code, Kubernetes, Django and Tokio, or download the CSV.",
    ),
}
DATA = ("repair-64.csv", "repair-sessions.csv")
BREW = """brew tap yorkiemakoto/hocket https://github.com/yorkiemakoto/hocket.git
brew install yorkiemakoto/hocket/hocket
hocket demo"""
REPO_DEMO = "hocket demo --repo . --copies 4"


def render(template, **values):
    text = (SITE / template).read_text(encoding="utf-8")
    for key, value in values.items():
        text = text.replace("{{" + key + "}}", value)
    text = text.replace("{{docs}}", DOCS).replace("{{repo}}", REPO).replace("{{base}}", BASE)
    text = re.sub(r"{{icon:(\w+)}}", r'<svg class="icon" aria-hidden="true"><use href="#\1"/></svg>', text)
    return text


def terminal(label, commands):
    # Keep the real newlines for clipboard and plain-text readers.
    lines = "\n".join(f"<span>{escape(line)}</span>" for line in commands.splitlines())
    # Let narrow screens wrap the tap URL after its hostname without adding a space.
    lines = re.sub(r"(https://[^/\s]+/)", r"\1<wbr>", lines)
    return render("terminal.html", label=escape(label), commands=lines)


BACKENDS = {
    "candidate": "Hocket with #39",
    "baseline": "Hocket at d9b36ed",
    "asyncio-narrow": "asyncio, narrow lock",
    "asyncio-full": "asyncio, full lock",
}


def backlog_trace():
    """Count scheduled jobs until completion, including time in the client."""
    with (ROOT / "docs" / DATA[0]).open(encoding="utf-8") as file:
        jobs = list(csv.DictReader(file))
    if len(jobs) != 281 or len({r["job"] for r in jobs}) != len(jobs):
        raise ValueError("Unexpected timing extract")
    events = []
    for job in jobs:
        start, end = int(job["due_us"]), int(job["done_us"])
        if not 0 <= start < end <= 10_000_000:
            raise ValueError("Timing outside the six-pair window")
        events.extend([(start, 1), (end, -1)])
    # One horizontal unit per 10 ms. Completions sort before simultaneous arrivals.
    path = ["M0 195"]
    pending = peak = 0
    for time, delta in sorted(events):
        pending += delta
        peak = max(peak, pending)
        path.append(f"H{time / 10000:.2f}V{195 - 3 * pending}")
    if peak != 65 or pending:
        raise ValueError("Recheck the backlog trace and caption")
    return "".join(path) + "H1000"


def comparisons(rows):
    """Render all measured configurations, including runs that failed audit."""
    index = {(int(r["sessions"]), int(r["slot_pairs"]), r["backend"]): r for r in rows}
    sizes = [(8, 2), (32, 2), (64, 2), (64, 4), (64, 6)]
    if len(index) != len(rows) or len(index) != len(sizes) * len(BACKENDS):
        raise ValueError("Check the run matrix for missing or duplicate configurations")
    tables = []
    for sessions, slots in sizes:
        label = f"{sessions} sessions · {slots} pairs"
        expanded = " open" if (sessions, slots) == (64, 6) else ""
        tables.append(f'<details{expanded}><summary>{label}</summary>'
                      f'<div class="scroll" role="region" tabindex="0" aria-label="{label}">'
                      '<table><thead><tr><th>Run</th><th>Git p95</th><th>Left</th>'
                      '<th>Progress</th><th>ms / fix</th><th>Targets</th></tr></thead><tbody>')
        for backend, name in BACKENDS.items():
            r = index[sessions, slots, backend]
            approved = int(r["repairs_approved"])
            valid = approved and r["cleanup_ok"] == r["processes_reaped"] == "true"
            latency = f'{float(r["steady_git_p95_due_ms"]):,.0f}' if valid else "—"
            unit = f'{1000 * float(r["wall_s"]) / approved:.2f}' if valid else "—"
            passed = r["slo_pass"] == "true"
            if passed and not valid:
                raise ValueError("A failed audit cannot meet the targets")
            verdict = "Met" if passed else ("Missed" if valid else "Invalid")
            tables.append(f'<tr><th scope="row">{name}</th><td>{latency}</td>'
                          f'<td>{int(r["unfinished_10s"])}</td>'
                          f'<td>{int(r["sessions_progressing_every_interval"])}/{sessions}</td>'
                          f'<td>{unit}</td><td>{verdict}</td></tr>')
        tables.append('</tbody></table></div></details>')
    return "\n".join(tables)


def results():
    with (ROOT / "docs" / DATA[1]).open(encoding="utf-8") as file:
        rows = list(csv.DictReader(file))
    runs = {(r["backend"], r["slot_pairs"]): r for r in rows if r["sessions"] == "64"}
    chart, backlog, controls, summary = [], [], [], []
    # Keep the claims in the prose tied to the reviewed measurements.
    for slots, latency, left in [("2", 2579, 119), ("4", 1264, 23), ("6", 123, 0)]:
        run = runs["candidate", slots]
        if (round(float(run["steady_git_p95_due_ms"])), int(run["unfinished_10s"])) != (latency, left):
            raise ValueError("Recheck the benchmark text against the CSV")
        chart.append(f'<div class="row"><span>{slots} pairs</span>'
                     f'<b style="--pct:{latency / 2579:.3%}"></b><span>{latency:,} ms</span></div>')
        cells = "".join(f'<td>{run["unfinished_" + t + "s"]}</td>' for t in ("2_5", "5", "7_5", "10"))
        passed = ' class="good"' if run["slo_pass"] == "true" else ""
        summary.append(f'<tr{passed}><th scope="row">{slots}</th><td>{latency:,} ms</td><td>{left}</td></tr>')
        backlog.append(f'<tr{passed}><th scope="row">{slots}</th>{cells}'
                       f'<td>{run["sessions_progressing_every_interval"]}/64</td></tr>')
    for backend, name in BACKENDS.items():
        run = runs[backend, "6"]
        value = run["steady_git_p95_due_ms"]
        latency = f"{float(value):,.0f} ms" if value else "Unavailable"
        controls.append(f'<tr><th scope="row">{name}</th><td>{run["unfinished_10s"]}</td>'
                        f'<td>{latency}</td><td>{run["host_busy_pct"]}%</td></tr>')
    run = runs["candidate", "6"]
    seconds = float(run["wall_s"]) / int(run["repairs_approved"])
    return dict(seconds_per_fix=str(seconds), trace=backlog_trace(), comparisons=comparisons(rows),
                summary="\n".join(summary), chart="\n".join(chart),
                backlog="\n".join(backlog), controls="\n".join(controls))


def schema(page, title, description, url):
    data = {"@context": "https://schema.org", "name": title, "description": description, "url": url}
    if page == "home":
        data.update({"@type": "SoftwareSourceCode", "name": "Hocket", "codeRepository": REPO,
                     "programmingLanguage": "Rust", "license": "https://www.apache.org/licenses/LICENSE-2.0",
                     "runtimePlatform": ["Linux", "macOS"]})
    elif page in {"docs", "dsh", "workspaces", "examples", "operations"}:
        data.update({"@type": "TechArticle", "about": {"@type": "SoftwareSourceCode", "url": BASE, "name": "Hocket"}})
    elif page == "worktree":
        data.update({"@type": "Dataset", "citation": DOCS + "comparison.md#workspace-storage",
                     "measurementTechnique": "du -sk on macOS APFS and elapsed batch times",
                     "variableMeasured": ["Idle MiB", "Active MiB", "Time to results", "Time through removal"],
                     "distribution": [{"@type": "DataDownload", "encodingFormat": "text/csv",
                                       "contentUrl": BASE + "data/" + storage.CSV}]})
    else:
        data.update({"@type": "Dataset", "citation": DOCS + "repair-sessions.md", "distribution": [
            {"@type": "DataDownload", "encodingFormat": "text/csv", "contentUrl": BASE + "data/" + name}
            for name in DATA
        ]})
    return json.dumps(data, ensure_ascii=False)


class Links(HTMLParser):
    def __init__(self):
        super().__init__()
        self.ids = set()
        self.urls = []
        self.headings = 0

    def handle_starttag(self, tag, attrs):
        attrs = dict(attrs)
        if tag == "meta" and attrs.get("property") == "og:image":
            self.urls.append(attrs["content"])
        if "id" in attrs:
            if attrs["id"] in self.ids:
                raise ValueError(f'Duplicate id {attrs["id"]}')
            self.ids.add(attrs["id"])
        if tag == "h1":
            self.headings += 1
        for key in ("href", "src"):
            if key in attrs:
                self.urls.append(attrs[key])


def check(pages):
    for path, page in pages.items():
        for link in page.urls:
            full = urljoin(BASE + path, link)
            if full.startswith(REPO + "/blob/main/"):
                target = ROOT / full.split("/blob/main/")[1].split("#")[0]
            elif full.startswith(BASE):
                relative = urlsplit(full[len(BASE):])
                if relative.fragment and relative.fragment not in pages[relative.path].ids:
                    raise ValueError(f"Broken anchor {full}")
                target = OUT / relative.path
                if target.is_dir():
                    target = target / "index.html"
            elif full.startswith(REPO) or full == "https://www.dictionary.com/browse/hocket":
                continue
            else:
                raise ValueError(f"Unexpected URL {full}")
            if not target.is_file():
                raise ValueError(f"Missing link target {full}")


def build():
    # Keep the copyable commands and search summary in sync with the install guide.
    guide = (ROOT / "docs/install.md").read_text(encoding="utf-8")
    if f"```sh\n{BREW}\n```" not in guide or f"\n{REPO_DEMO}\n" not in guide:
        raise ValueError("Check the website commands against docs/install.md")
    (OUT / "data").mkdir(parents=True, exist_ok=True)
    for name in (*DATA, storage.CSV):
        shutil.copyfile(ROOT / "docs" / name, OUT / "data" / name)
    shutil.copytree(SITE / "assets", OUT / "assets", dirs_exist_ok=True, ignore=shutil.ignore_patterns(".*"))
    # Refresh references when assets change, even under a cached project URL.
    versions = {}
    for filename in ("mark.svg", "share.jpg", "site.css", "site.js"):
        digest = hashlib.sha256((OUT / "assets" / filename).read_bytes()).hexdigest()
        versions["assets/" + filename] = "assets/" + filename + "?v=" + digest[:10]
    pages = {}
    partials = dict(homebrew=terminal("Homebrew · macOS & Linux", BREW),
                    repo_demo=terminal("From your Git root", REPO_DEMO),
                    setup=render("setup.html"), diff=render("diff.html"),
                    merge_demo=render("merge-demo.html"), **results(), **storage.results())
    for path, (name, title, description) in PAGES.items():
        root = "../" if path else "./"
        nav = []
        for dest, label in [("", "Overview"), ("docs/", "Docs"), ("dsh/", "DSH plugin"),
                            ("workspaces/", "Workspaces"), ("examples/", "Examples"),
                            ("operations/", "Operations"), ("benchmarks/", "Benchmarks")]:
            active = ' aria-current="page"' if dest == path else ""
            if name == "worktree" and dest == "benchmarks/":
                active = ' aria-current="location"'
            nav.append(f'<a href="{root}{dest}"{active}>{label}</a>')
        content = render(name + ".html", **partials)
        url = BASE + path
        html = render("layout.html", content=content, nav="\n".join(nav), root=root, url=url,
                      title=title, description=description, schema=schema(name, title, description, url))
        for asset, version in versions.items():
            html = html.replace(asset, version)
        page = Links()
        page.feed(html)
        page.close()
        if "{{" in html or page.headings != 1 or f'rel="canonical" href="{url}"' not in html:
            raise ValueError(f"Check template and metadata for {name}")
        pages[path] = page
        (OUT / path).mkdir(exist_ok=True)
        (OUT / path / "index.html").write_text(html, encoding="utf-8")
    sitemap = ET.Element("urlset", xmlns="http://www.sitemaps.org/schemas/sitemap/0.9")
    for path in PAGES:
        ET.SubElement(ET.SubElement(sitemap, "url"), "loc").text = BASE + path
    ET.ElementTree(sitemap).write(OUT / "sitemap.xml", encoding="utf-8", xml_declaration=True)
    (OUT / "llms.txt").write_text(render("llms.txt", commands=BREW, command=REPO_DEMO), encoding="utf-8")
    check(pages)
    for svg in (OUT / "assets").glob("*.svg"):
        ET.parse(svg)
    print(f"Built and checked {len(pages)} pages in {OUT}")


if __name__ == "__main__":
    build()
