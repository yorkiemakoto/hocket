"""Run or replay a paired Linux regression with the workspace benchmark."""
import argparse
import json
import math
import platform
import statistics
import subprocess
from pathlib import Path

from workspaces import CHECKOUT_PHASES, CLIENT, COMMIT_PHASES, SAVED, SAVE_PHASES, TURNS, leg

# For each binary the original order remains CWWC, WCCW. Swap which
# binary goes first in each arm and again at the start of block two.
ORDER = [(CLIENT, SAVED, SAVED, CLIENT), (SAVED, CLIENT, CLIENT, SAVED)]
BUILDS = ("base", "head")
SESSIONS = 2


def plan():
    for block, arms in enumerate(ORDER):
        for i, arm in enumerate(arms):
            for build in (BUILDS if (block + i) % 2 == 0 else BUILDS[::-1]):
                yield build, arm


def collect(args):
    args.results.mkdir(parents=True, exist_ok=True)
    # Repair tasks run beside the Go clone. The fork driver creates its
    # temporary checkout beside its output file. Never time a bind mount
    # as OverlayFS just because the surrounding container uses it.
    if args.require_overlayfs:
        for parent in (args.go.resolve().parent, args.results.resolve()):
            fs = subprocess.check_output(["stat", "-f", "-c", "%T", parent], text=True).strip()
            if fs != "overlayfs":
                raise ValueError(f"expected OverlayFS under {parent}, found {fs}")
    for i, (build, arm) in enumerate(plan(), 1):
        path = args.results / f"{i:02d}.json"
        if path.exists():
            raise ValueError(f"refusing to overwrite {path}")
        print(f"{i:02d} {build} {arm}", flush=True)
        row = leg(arm, SESSIONS, args.go.resolve(), daemon_path=getattr(args, build).resolve())
        if args.require_overlayfs:
            row["filesystem"] = "overlayfs"
        path.write_text(json.dumps(dict(build=build, **row)) + "\n")
        print(f"    {row['seconds']:.3f} s, {len(row['cloned_files'])} clones", flush=True)


def load(results, require_overlayfs=False):
    expected = {(s, t, edit) for s in range(SESSIONS) for t in range(TURNS) for edit in (True, False)}
    rows = []
    ids = set()
    for i, (build, arm) in enumerate(plan(), 1):
        row = json.loads((results / f"{i:02d}.json").read_text())
        assert (row["build"], row["arm"]) == (build, arm)
        assert math.isfinite(row["seconds"]) and row["seconds"] > 0
        assert not rows or row["fixture"] == rows[0]["fixture"]
        assert not rows or row.get("filesystem") == rows[0].get("filesystem")
        if require_overlayfs:
            assert row.get("filesystem") == "overlayfs"
        if "shutdown_s" in row:
            assert 0 <= row["shutdown_s"] <= row["seconds"]
        if "pending_cleanup" in row:
            assert row["pending_cleanup"] == 0
        if row.get("drain_us") is not None:
            assert 0 <= row["drain_us"] <= row["shutdown_s"] * 1e6
            assert 0 <= row["parallel_cleanups"] <= (len(row["tasks"]) if arm == SAVED else 0)
        assert len(row["imports_ns"]) == (SESSIONS if arm == SAVED else 0)
        tasks = row["tasks"]
        assert len(tasks) == len(expected)
        assert {(t["session"], t["turn"], t["edit"]) for t in tasks} == expected
        for t in tasks:
            assert t["id"] not in ids
            ids.add(t["id"])
            assert t["queue_us"] >= 0 and t["backlog"] >= 0
            if any(k in t for k in CHECKOUT_PHASES + ("scan_files", "helper_files")):
                assert arm == SAVED
                for k in CHECKOUT_PHASES:
                    assert type(t.get(k)) is int and t[k] >= 0
                assert t["entries_us"] + t["materialize_us"] + t["setup_us"] <= t["checkout_us"]
                assert 1000 * (t["queue_us"] + t["checkout_us"]) <= t["first_ns"] - t["submitted_ns"]
                if t["edit"]:
                    assert "scan_us" in t
                    assert type(t.get("scan_files")) is int and type(t.get("helper_files")) is int
                    assert 0 <= t["helper_files"] <= t["scan_files"]
                else:
                    assert "scan_files" not in t and "helper_files" not in t
            if row.get("drain_us") is not None and arm == SAVED:
                assert t["cleanup_us"] >= 0 and t["ack_us"] >= 0
            if "save_us" in t or "maintenance_wait_us" in t:
                assert arm == SAVED and t["edit"]
                for k in ("save_us", "maintenance_wait_us"):
                    assert type(t.get(k)) is int and t[k] >= 0
            if "writeback_files" in t:
                assert arm == SAVED and t["edit"] and "sync_us" in t
                assert type(t["writeback_files"]) is int and t["writeback_files"] >= 0
            if any(k in t for k in SAVE_PHASES + COMMIT_PHASES):
                assert arm == SAVED
                for k in COMMIT_PHASES:
                    assert type(t.get(k)) is int and t[k] >= 0
                if t["edit"]:
                    for k in SAVE_PHASES:
                        assert type(t.get(k)) is int and t[k] >= 0
                    assert t["preparation_us"] >= max(t["marker_us"], t["scan_us"])
                    assert t["quota_us"] <= t["tree_us"]
                    assert t["preparation_us"] + t["tree_us"] + t["sync_us"] <= t["save_us"]
                else:
                    assert not any(k in t for k in SAVE_PHASES)
            if "overlay_wait_us" in t:
                assert arm == SAVED and t["overlay_wait_us"] >= 0
            assert t["submitted_ns"] <= t["first_ns"] <= t["exit_ns"] <= t["terminal_ns"] <= t["readable_ns"]
            if "before_persist_ns" in t:
                assert t["terminal_ns"] <= t["before_persist_ns"] <= t["readable_ns"]
        if row.get("overlay_batches"):
            assert arm == SAVED and len(row["overlay_batches"]) == len(tasks)
            for counts in row["overlay_batches"]:
                assert len(counts) == 4 and all(type(n) is int and n >= 0 for n in counts)
                assert sum(counts) > 0
        if arm == SAVED:
            if build == "head":
                (packed,) = row["packed_blobs"]
                assert packed >= 1024
            assert len(row["reused_blobs"]) == SESSIONS * TURNS
        rows.append(row)
    for build in BUILDS:
        tasks = [t for r in rows if r["build"] == build and r["arm"] == SAVED for t in r["tasks"]]
        if any("db_commit_us" in t for t in tasks):
            assert all("db_commit_us" in t for t in tasks), "incomplete commit timings"
        if any("checkout_us" in t for t in tasks):
            assert all("checkout_us" in t for t in tasks), "incomplete checkout timings"
        edits = [t for t in tasks if t["edit"]]
        if any("save_us" in t for t in edits):
            assert all("save_us" in t for t in edits), "incomplete workspace save timings"
        if any("writeback_files" in t for t in edits):
            assert all("writeback_files" in t for t in edits), "incomplete writeback counts"
    return rows


def report(rows):
    def per_fix(group, arm):
        legs = [r for r in group if r["arm"] == arm]
        return sum(r["seconds"] for r in legs) / (len(legs) * SESSIONS * TURNS)

    def overhead(group):
        return per_fix(group, SAVED) / per_fix(group, CLIENT) - 1

    def p95(values):
        times = sorted(values)
        return times[math.ceil(.95 * len(times)) - 1]

    overlay = rows[0].get("filesystem") == "overlayfs"
    lines = [
        "## Go 1.23.4 on Linux" + (" · OverlayFS" if overlay else ""),
        "",
        "| Build | Client s/fix | Workspace s/fix | Overhead | Block 1 | Block 2 | Import s/fix | Read p95 ms | Cloned checkouts |",
        "| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |",
    ]
    times = []
    for build in BUILDS:
        group = [r for r in rows if r["build"] == build]
        saved = [r for r in group if r["arm"] == SAVED]
        tasks = [t for r in saved for t in r["tasks"]]
        read = p95((t["first_ns"] - t["submitted_ns"]) / 1e6 for t in tasks)
        clones = sum(len(r["cloned_files"]) for r in saved)
        imports = sum(sum(r["imports_ns"]) for r in saved) / 1e9 / (len(tasks) // 2)
        times.append(per_fix(group, SAVED))
        lines.append(f"| {build} | {per_fix(group, CLIENT):.4f} | {times[-1]:.4f} | {overhead(group):+.2%} "
                     f"| {overhead(group[:4]):+.2%} | {overhead(group[4:]):+.2%} | {imports:.4f} "
                     f"| {read:.1f} | {clones}/{len(tasks)} |")
    candidate = [r for r in rows if r["build"] == "head"]
    head = [r for r in candidate if r["arm"] == SAVED]
    blocks = [overhead(candidate[:4]), overhead(candidate[4:])]
    passing = sum(v <= 1.05 - 1 for v in blocks)
    lines += [
        "",
        f"**{passing}/2 head blocks** stayed within the +5% overhead limit. "
        f"Worst block **{max(blocks):+.2%}**. Negative values mean less time per fix than the same build’s client.",
        "",
        f"Workspace time per verified fix changed by **{times[1] / times[0] - 1:+.2%}** from base to head.",
        "",
        "Each path completed 40 fixes per build in two sessions. Time includes startup, imports and shutdown. "
        "Read p95 includes queueing and covers all workspace tasks. The workload changes a small Python file "
        "in a full Go checkout. No Go compilation or model calls. Timing is descriptive on shared runners.",
    ]
    lines += [
        "",
        "| Workspace | Queue p95 ms | Edit handoff p95 ms | Median shutdown ms | Peak pending cleanup |",
        "| --- | ---: | ---: | ---: | ---: |",
    ]
    for build in BUILDS:
        saved = [r for r in rows if r["build"] == build and r["arm"] == SAVED]
        tasks = [t for r in saved for t in r["tasks"]]
        queue = p95(t["queue_us"] / 1e3 for t in tasks)
        handoff = p95((t["readable_ns"] - t["exit_ns"]) / 1e6 for t in tasks if t["edit"])
        shutdown = "n/a"
        if all("shutdown_s" in r for r in saved):
            shutdown = f"{statistics.median(r['shutdown_s'] for r in saved) * 1e3:.1f}"
        lines.append(f"| {build} | {queue:.1f} | {handoff:.1f} | {shutdown} | "
                     f"{max(t['backlog'] for t in tasks)} |")
    lines += ["", "Edit handoff spans command exit through diff retrieval. Pending cleanup counts completed "
              "checkout directories sampled at handoff. Shutdown includes draining outstanding removals."]
    if any("checkout_us" in t for r in rows for t in r["tasks"]):
        lines += ["", "| Workspace | First read less queue | Checkout | List tree | Write files | Git setup | "
                  "Save scan | Scans with helper work |",
                  "| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |"]
        for build in BUILDS:
            tasks = [t for r in rows if r["build"] == build and r["arm"] == SAVED for t in r["tasks"]]
            edits = [t for t in tasks if t["edit"]]
            first = p95((t["first_ns"] - t["submitted_ns"]) / 1e6 - t["queue_us"] / 1e3 for t in tasks)
            row = [build, f"{first:.1f}"]
            for key in (*CHECKOUT_PHASES, "scan_us"):
                group = edits if key == "scan_us" else tasks
                row.append(f"{p95(t[key] for t in group) / 1e3:.1f}" if key in group[0] else "n/a")
            helpers = sum(t.get("helper_files", 0) > 0 for t in edits)
            row.append(f"{helpers}/{len(edits)}" if "helper_files" in edits[0] else "n/a")
            lines.append("| " + " | ".join(row) + " |")
        lines += ["", "Times are independent p95s in ms. Queue time is removed per task before ranking. "
                  "The save scan covers edits only. A helper counts when it processed at least one file."]
        saved = [r for r in rows if r["arm"] == SAVED]
        if all({"materialize_us", "cleanup_us", "ack_us"} <= t.keys() for r in saved for t in r["tasks"]):
            lines += ["", "| Workspace | Block | Write median ms | Write p95 ms | Removal p95 ms | Ack p95 ms |",
                      "| --- | ---: | ---: | ---: | ---: | ---: |"]
            for build in BUILDS:
                legs = [r for r in saved if r["build"] == build]
                for i, block in enumerate((legs[:2], legs[2:]), 1):
                    tasks = [t for r in block for t in r["tasks"]]
                    writes = [t["materialize_us"] / 1e3 for t in tasks]
                    removal = p95(t["cleanup_us"] / 1e3 for t in tasks)
                    ack = p95(t["ack_us"] / 1e3 for t in tasks)
                    lines.append(f"| {build} | {i} | {statistics.median(writes):.1f} | {p95(writes):.1f} | "
                                 f"{removal:.1f} | {ack:.1f} |")
            lines += ["", "Each block covers 40 checkouts. Removal and its database acknowledgement can overlap "
                      "later checkouts. These times cannot be added to estimate wall time."]
        head_reads = sorted((t for r in head for t in r["tasks"]), key=lambda t: t["first_ns"] - t["submitted_ns"])
        tail = head_reads[math.ceil(.95 * len(head_reads)) - 1]
        if "checkout_us" in tail:
            lines += ["", f"At the head first-read p95 (`{tail['id']}`), queueing took {tail['queue_us']/1e3:.1f} ms "
                      f"and checkout took {tail['checkout_us']/1e3:.1f} ms, including "
                      f"{tail['materialize_us']/1e3:.1f} ms to write files."]
    lines += ["", "| Edits | Count | Exit to terminal p95 ms | Terminal to readable p95 ms | "
              "Diff request p95 ms | Save p95 ms | Permit wait p95 ms |",
              "| --- | ---: | ---: | ---: | ---: | ---: | ---: |"]
    for build in BUILDS:
        edits = [t for r in rows if r["build"] == build and r["arm"] == SAVED
                 for t in r["tasks"] if t["edit"]]
        terminal = p95((t["terminal_ns"] - t["exit_ns"]) / 1e6 for t in edits)
        readable = p95((t["readable_ns"] - t["terminal_ns"]) / 1e6 for t in edits)
        diff = save = wait = "n/a"
        if all("before_persist_ns" in t for t in edits):
            diff = f"{p95(t['readable_ns'] - t['before_persist_ns'] for t in edits) / 1e6:.1f}"
        if all("save_us" in t for t in edits):
            save = f"{p95(t['save_us'] for t in edits) / 1e3:.1f}"
            wait = f"{p95(t['maintenance_wait_us'] for t in edits) / 1e3:.1f}"
        lines.append(f"| {build} | {len(edits)} | {terminal:.1f} | {readable:.1f} | {diff} | {save} | {wait} |")
    lines += ["", "Terminal is observed by the client. The next interval includes the log read and diff request. "
              "Save and permit wait can overlap. Each p95 is ranked separately."]
    if any("writeback_files" in t for r in rows for t in r["tasks"]):
        lines += ["", "| Save | Marker p95 ms | Sync median ms | Sync p95 ms | DB commit p95 ms | Files hinted |",
                  "| --- | ---: | ---: | ---: | ---: | ---: |"]
        for build in BUILDS:
            saved = [t for r in rows if r["build"] == build and r["arm"] == SAVED
                     for t in r["tasks"] if t["edit"]]
            if not all("sync_us" in t for t in saved):
                lines.append(f"| {build} | n/a | n/a | n/a | n/a | n/a |")
                continue
            hinted = sum(t["writeback_files"] for t in saved) if "writeback_files" in saved[0] else "n/a"
            lines.append(f"| {build} | {p95(t['marker_us'] for t in saved) / 1e3:.2f} | "
                         f"{statistics.median(t['sync_us'] for t in saved) / 1e3:.2f} | "
                         f"{p95(t['sync_us'] for t in saved) / 1e3:.2f} | "
                         f"{p95(t['db_commit_us'] for t in saved) / 1e3:.2f} | {hinted} |")
        lines += ["", "Marker covers the separate on-disk marker only. The Linux catalog reservation "
                  "is part of admission. Files hinted counts successful writeback requests. "
                  "Sync includes waiting for the files, directories and private ref."]
    edits = [t for r in head for t in r["tasks"] if t["edit"]]
    if all("db_commit_us" in t for t in edits):
        phases = SAVE_PHASES + COMMIT_PHASES
        ranked = sorted(edits, key=lambda t: t["readable_ns"] - t["exit_ns"])
        tail = ranked[math.ceil(.95 * len(ranked)) - 1]
        lines += [
            "",
            "| Head edit (ms) | Marker | Scan | Preparation | Quota | Tree | Sync | DB wait | DB write | DB commit |",
            "| --- |" + " ---: |" * len(phases),
            "| Per-stage p95 |" + "".join(f" {p95(t[k] for t in edits) / 1e3:.2f} |" for k in phases),
            "| At handoff p95 |" + "".join(f" {tail[k] / 1e3:.2f} |" for k in phases),
            "",
            f"The second row follows the single edit at the handoff p95 (`{tail['id']}`). "
            "Preparation includes marker sync and scan. Tree includes quota. "
            "The terminal database transaction follows staging.",
        ]
    if all(r.get("drain_us") is not None for r in head):
        tasks = [t for r in head for t in r["tasks"]]
        lines += [
            "",
            f"Head median scheduler drain after HTTP close was "
            f"{statistics.median(r['drain_us'] for r in head) / 1e3:.1f} ms. "
            f"Directory removal p95 was {p95(t['cleanup_us'] for t in tasks) / 1e3:.1f} ms "
            f"and database acknowledgement p95 was {p95(t['ack_us'] for t in tasks) / 1e3:.1f} ms. "
            f"{sum(r['parallel_cleanups'] for r in head)}/{len(tasks)} tasks attempted parallel cleanup. "
            "Removal overlaps task execution and shutdown. These intervals are already included in wall time.",
        ]
        if all(r.get("pending_cleanup") == 0 for r in rows):
            lines += ["", "Every leg exited with an empty durable cleanup queue."]
    if overlay:
        waits = [t["overlay_wait_us"] / 1e3 for r in head for t in r["tasks"] if "overlay_wait_us" in t]
        widths = [counts for r in head for counts in r.get("overlay_batches", [])]
        if widths:
            assert len(widths) == sum(len(r["tasks"]) for r in head) and not waits
            changed = sum(sum(n > 0 for n in counts) > 1 for counts in widths)
            totals = ", ".join(str(sum(column)) for column in zip(*widths))
            lines += ["", f"Head used 1, 2, 3 and 4 writers for {totals} batches respectively. "
                      f"{changed}/{len(widths)} checkouts changed parallelism while writing files. "
                      "No pre-checkout maintenance waits were recorded."]
        else:
            lines += ["", f"Head recorded {len(waits)} waits for a maintenance slot before checkout. "
                      f"Longest wait {max(waits, default=0):.1f} ms. This time is included in read latency and wall time."]
    hits = [n for r in head for n in r.get("cache_hits", [])]
    payload = [n for r in head for n in r.get("cache_bytes", [])]
    if hits and payload:
        lines += [
            "",
            f"Head recorded {sum(hits):,} decoded blob hits across {len(hits)} checkouts. "
            f"Peak sampled cache payload was {max(payload):,} bytes, excluding metadata.",
        ]
    return "\n".join(lines) + "\n"


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("results", type=Path)
    for name in ("go", "base", "head"):
        parser.add_argument("--" + name, type=Path)
    parser.add_argument("--require-overlayfs", action="store_true",
                        help="require a verified OverlayFS scratch directory or recording")
    args = parser.parse_args()
    if not __debug__:
        parser.error("run with assertions enabled")
    if any((args.go, args.base, args.head)):
        if platform.system() != "Linux" or not all((args.go, args.base, args.head)):
            parser.error("measurement requires Linux, --go, --base and --head")
        collect(args)
    summary = report(load(args.results, args.require_overlayfs))
    print(summary, end="")
    (args.results / "report.md").write_text(summary)
