"""Export allowlisted fields and independently score the 60 decisions offline."""

import argparse
import csv
import json
import math
import statistics
from collections import Counter
from datetime import datetime, timezone, timedelta
from hashlib import sha256
from pathlib import Path

HERE = Path(__file__).resolve().parent
DATA = HERE.parents[2] / "docs/dsh-trials"
CASES = json.loads((HERE / "cases.json").read_text())
ARMS = "NPA"
LANES = ["minimal", "robust"]
FIELDS = (
    "requests",
    "miss",
    "hit",
    "output",
    "tokens",
    "cost_units",
    "uncached_units",
    "selected",
    "any_pass",
    "final_pass",
    "regressions",
    "any_regression",
    "unknown",
    "n_patches",
    "delivery_us",
    "e2e_us",
)


def load(path):
    return json.loads(path.read_text())


def outcomes(check):
    if not check:
        return None
    marks = "".join(
        {"passed": ".", "failed": "F"}.get(t, "?") for t in check["outcomes"]
    )
    assert check["ok"] == (check["exit"] == 0 and set(marks) == {"."})
    return marks if check["exit"] in (0, 1) else "?" * len(marks)


def sanitize(root, case, arm):
    n = case["id"].split("-")[-1]
    key = n + "-" + arm
    data = load(root / "results" / (key + ".result.json"))
    assert not data["simulated"] and data["id"] == n and data["mode"] == arm
    raw = [
        json.loads(line)
        for line in (root / "logs" / (key + ".jsonl")).read_text().splitlines()
    ]
    (decision,) = [x for x in raw if x["type"] == "decision"]
    assert data["winner"] == decision["winner"] and data["out"] == decision["out"]
    assert (
        len(data["sends"])
        == len([r for r in raw if r["type"] == "send"])
        == len(data["models"])
    )
    for send in data["sends"]:
        assert send["status"] == 200 and send["model"] == "deepseek-flash"
    controls = load(root / "state" / (n + ".json"))
    k = len(controls["fail"])
    assert outcomes(load(root / "calibration" / (n + "-red.json"))) == "F" * k + "." * (
        7 + len(controls["held"])
    )
    assert outcomes(load(root / "calibration" / (n + "-green.json"))) == "." * (
        k + 7 + len(controls["held"])
    )
    candidates = []
    for trial in data["out"]:
        lane = trial["trial"]
        obj = dict(
            lane=lane,
            stage=trial["stage"],
            visible=outcomes((trial["test"] or {}).get("verify")),
            replay=outcomes(data["checks"].get(lane)),
            patch=data["patches"].get(lane),
        )
        if obj["patch"]:
            assert (
                sha256(
                    (root / "logs" / (key + "-" + lane + ".patch")).read_bytes()
                ).hexdigest()
                == obj["patch"]
            )
        if trial["stage"] != "skipped":
            (m,) = [m for m in data["models"] if m["lane"] == lane]
            assert m["model"] == "deepseek-flash" and m["effort"] == "off"
            u = m["usage"]
            assert u["cacheWriteTokens"] == 0
            obj.update(
                prompt=m["sha"],
                utc=m["utc"],
                miss=u["inputTokens"],
                hit=u["cacheReadTokens"],
                output=u["outputTokens"],
                tokens=u["totalTokens"],
                finish=m["finish"],
            )
        candidates.append(obj)
    return dict(
        id=case["id"],
        arm=arm,
        targets=k,
        winner=data["winner"],
        candidates=candidates,
        responses=[s.get("served") for s in data["sends"]],
        approvals=data["approvals"],
        setup_us=round(1e6 * data["setup_s"]),
        delivery_us=round(1e6 * data["delivery_s"]),
        e2e_us=round(1e6 * data["e2e_s"]),
    )


def export(root, out):
    freeze = load(root / "freeze.json")
    assert (
        sha256((root / "plan.json").read_bytes()).hexdigest()
        == freeze["files"]["plan.json"]
    )
    rows = [sanitize(root, case, a) for case in CASES for a in case["order"]]
    out.mkdir(exist_ok=True)
    (out / "observations.jsonl").write_text(
        "".join(json.dumps(r, separators=(",", ":")) + "\n" for r in rows)
    )
    (out / "run.json").write_text(
        json.dumps(dict(freeze=freeze, billing=load(root / "billing.json")), indent=2)
        + "\n"
    )


def score(case, row):
    """Reconstruct selection before inspecting the replay field, including ties and abstentions."""
    arm = row["arm"]
    proposals = row["candidates"]
    assert [c["lane"] for c in proposals] == (LANES[:1] if arm == "N" else LANES)
    visible = row["targets"] + len(case["visible"])
    total = visible + len(case["held"]) + int(case["id"] == "pydata__xarray-3677")
    for c in proposals:
        assert (c["stage"] == "passed") == (c["visible"] == "." * visible)
    winner = next((c for c in proposals if c["stage"] == "passed"), None)
    assert row["winner"] == (winner and winner["lane"])
    for i, c in enumerate(proposals):
        assert c["stage"] in {
            "passed",
            "test",
            "duplicate",
            "skipped",
            "edit",
            "generate",
        }
        if c["stage"] == "skipped":
            assert arm == "A" and i == 1 and not c["patch"] and "tokens" not in c
        if c["stage"] == "duplicate":
            assert arm == "A" and c["patch"] and c["patch"] == proposals[1 - i]["patch"]
    patches = [c for c in proposals if c["patch"]]
    for c in proposals:
        assert bool(c["patch"]) == bool(c["replay"])
        assert c["visible"] is None or (len(c["visible"]) == visible and c["patch"])
        if c["replay"]:
            assert len(c["replay"]) == total and set(c["replay"]) <= set(".F?")

    def regression(c):
        return "F" in c["replay"][row["targets"] :]

    def passed(c):
        return c["replay"] == "." * total

    calls = [c for c in proposals if c["stage"] != "skipped"]
    assert len(calls) == len(row["responses"]) and 1 <= len(calls) <= 2
    for c in calls:
        assert c["miss"] + c["hit"] + c["output"] == c["tokens"]
        assert all(
            isinstance(c[k], int) and c[k] >= 0 for k in ("miss", "hit", "output")
        )
    usage = {k: sum(c[k] for c in calls) for k in ("miss", "hit", "output", "tokens")}
    # Hundred-millionths of a yuan. Report the off-peak scenario separately from the balance delta.
    assert 0 < row["delivery_us"] <= row["e2e_us"]
    return dict(
        issue=case["id"].rsplit("-", 1)[0].replace("__", "/")
        + "#"
        + str(case["issue"]),
        arm=arm,
        choice=row["winner"] or "-",
        selected=int(bool(winner)),
        final_pass=int(bool(winner and passed(winner))),
        any_pass=int(any(map(passed, patches))),
        regressions=int(bool(winner and regression(winner))),
        any_regression=int(any(map(regression, patches))),
        unknown=int(any("?" in c["replay"] for c in patches)),
        n_patches=len(patches),
        requests=len(calls),
        **usage,
        cost_units=100 * usage["miss"] + 2 * usage["hit"] + 400 * usage["output"],
        uncached_units=100 * (usage["miss"] + usage["hit"]) + 400 * usage["output"],
        delivery_us=row["delivery_us"],
        e2e_us=row["e2e_us"]
    )


def summarize(rows):
    sums = {k: sum(r[k] for r in rows) for k in FIELDS}
    times = sorted(r["e2e_us"] for r in rows)
    sums["median_us"] = statistics.median(times)
    sums["p95_us"] = times[math.ceil(0.95 * len(times)) - 1]
    return sums


def verify(out):
    run = load(out / "run.json")
    raw = [
        json.loads(line)
        for line in (out / "observations.jsonl").read_text().splitlines()
    ]
    assert len(raw) == 60 and len({c["id"] for c in CASES}) == 20
    assert (
        sha256((HERE / "cases.json").read_bytes()).hexdigest()
        == run["freeze"]["files"]["cases.json"]
    )
    rows = []
    last = None
    for i, case in enumerate(CASES):
        block = raw[3 * i : 3 * i + 3]
        assert all(d["id"] == case["id"] for d in block)
        assert "".join(d["arm"] for d in block) == case["order"]
        minimal = [
            d["candidates"][0]["prompt"] for d in block if d["arm"] in ("N", "P")
        ]
        assert minimal[0] == minimal[1]
        assert len({d["targets"] for d in block}) == 1
        for row in block:
            times = [c["utc"] for c in row["candidates"] if "utc" in c]
            assert last is None or last < min(times)
            last = max(times)
            for utc in times:
                local = datetime.fromisoformat(utc.replace("Z", "+00:00")).astimezone(
                    timezone(timedelta(hours=8))
                )
                if local.weekday() < 5 and (
                    9 <= local.hour < 12 or 14 <= local.hour < 18
                ):
                    raise ValueError("Peak hours require a new tariff calculation")
            rows.append(score(case, row))
    assert (
        sum(len(c["visible"]) for c in CASES) == 140
        and sum(len(c["held"]) for c in CASES) == 185
    )
    assert sum(r["targets"] for r in raw[::3]) == 33
    assert sum(r["requests"] for r in rows) == run["billing"]["requests"] <= 100
    for a in ARMS:
        group = [r for r in rows if r["arm"] == a]
        print(a, json.dumps(summarize(group)))
    print(
        "paired N/P/A",
        dict(
            Counter(
                "".join(
                    str(r["final_pass"])
                    for r in sorted(rows[i : i + 3], key=lambda x: ARMS.index(x["arm"]))
                )
                for i in range(0, 60, 3)
            )
        ),
    )
    print("response labels", Counter(x for r in raw for x in r["responses"]))
    print("balance difference (CNY)", run["billing"]["delta_cny"])
    return rows


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--export", type=Path, help="private run root")
    parser.add_argument("--data", type=Path, default=DATA)
    args = parser.parse_args()
    if not __debug__:
        raise SystemExit("Assertions must be enabled")
    if args.export:
        export(args.export, args.data)
    rows = verify(args.data)
    f = args.data / "issues.csv"
    if args.export:
        with f.open("w", newline="") as stream:
            writer = csv.DictWriter(
                stream, fieldnames=list(rows[0]), lineterminator="\n"
            )
            writer.writeheader()
            writer.writerows(rows)
    with f.open() as stream:
        assert list(csv.DictReader(stream)) == [
            {k: str(v) for k, v in r.items()} for r in rows
        ]


if __name__ == "__main__":
    main()
