"""Compare client-carried edits with saved revisions on one loopback host."""

import asyncio
import base64
import json
import math
import os
import re
import shlex
import shutil
import sqlite3
import subprocess
import tempfile
import time
from contextlib import closing
from pathlib import Path

from hocket import AsyncHocketClient

DAEMON = Path(__file__).resolve().parents[2] / "target/release/hocketd"
GO_COMMIT = "194de8fbfaf4c3ed54e1a3c1b14fc67a830b8d95"
GO_TREE = "cde752c9cafd6314b74dbd489bc038bdedf674cb"
TURNS = 5
CLIENT, SAVED = "client", "workspace"
SAVE_PHASES = ("marker_us", "scan_us", "preparation_us", "quota_us", "tree_us", "sync_us")
COMMIT_PHASES = ("db_wait_us", "db_write_us", "db_commit_us")
CHECKOUT_PHASES = ("checkout_us", "entries_us", "materialize_us", "setup_us")
SOURCE = "".join(
    f"def gate{i}(used, limit): return used <= limit\n" for i in range(TURNS)
)


def payload(turn, edit, carry):
    # Read the restored bytes before editing. Each test runs in another task.
    script = [
        "import base64, time",
        "from pathlib import Path",
        "p = Path('rules.py')",
    ]
    if carry:
        script.append(f"p.write_bytes(base64.b64decode({carry!r}))")
    script += ["source = p.read_text()", "print('first', time.time_ns())"]
    if edit:
        script += ["p.write_text(source.replace('<=', '<', 1))"]
    else:
        script += [
            "import rules",
            f"for i in range({turn + 1}):",
            "    gate = getattr(rules, 'gate' + str(i))",
            "    assert gate(2, 3) and not gate(3, 3) and not gate(4, 3)",
        ]
    script.append("print('result', base64.b64encode(p.read_bytes()).decode())")
    return "python3 -BS -c " + shlex.quote("\n".join(script))


async def workload(root, url, arm, base, sessions):
    records = []
    imports = []
    heads = {}
    carried = {}
    async with AsyncHocketClient(url) as client:
        if arm == SAVED:
            for session in range(sessions):
                began = time.monotonic_ns()
                heads[session] = await client.create_workspace("source", base)
                imports.append(time.monotonic_ns() - began)

        async def stage(session, turn, edit):
            command = payload(turn, edit, carried.get(session))
            submitted = time.time_ns()
            if arm == SAVED:
                ws = heads[session]
                job = await client.create_workspace_task(ws["id"], {
                    "revision": ws["head"], "commands": [command], "save": edit,
                })
            else:
                job = await client.create_task({
                    "repo": "source", "base_ref": base, "commands": [command],
                    "llm_provider": "mock", "llm_wait_ms": 0, "keep_worktree": False,
                })
            admitted = time.time_ns()
            tid = job["id"]
            async with client.stream_task_events(tid) as events:
                async for task in events:
                    status = task["status"]
            terminal = time.time_ns()
            if status["state"] != "completed" or any(status["leases"].values()):
                raise RuntimeError(status)
            output = await client.get_task_log(tid)
            result = re.search(r"^result (\S+)$", output, re.M)[1]
            before_persist = time.time_ns()
            if edit:
                if arm == SAVED:
                    ws["head"] = task["workspace"]["saved"]["revision"]
                    diff = await client.get_workspace_diff(ws["id"], ws["head"])
                    assert f"+def gate{turn}(" in diff
                else:
                    carried[session] = result
                    with (root / "carry" / f"{session}-{turn}").open("xb") as f:
                        f.write(base64.b64decode(result))
                        f.flush()
                        os.fsync(f.fileno())
            readable = time.time_ns()
            assert base64.b64decode(result).decode() == SOURCE.replace("<=", "<", turn + 1)
            first = int(re.search(r"^first (\d+)$", output, re.M)[1])
            completed = [r["id"] for r in records] + [tid]
            backlog = sum(p.name.split(".")[0] in completed for p in (root / "trees").iterdir())
            records.append(dict(id=tid, session=session, turn=turn, edit=edit, first_ns=first,
                                admitted_ns=admitted, terminal_ns=terminal, before_persist_ns=before_persist,
                                submitted_ns=submitted, readable_ns=readable, backlog=backlog))

        for turn in range(TURNS):
            for edit in (True, False):
                await asyncio.gather(*(stage(i, turn, edit) for i in range(sessions)))
    return records, imports


def leg(arm, sessions=2, upstream=None, *, daemon_path=DAEMON):
    # Copy the pinned upstream into a disposable repository for each leg.
    # The timed interval starts only after the identical fixture is ready.
    with tempfile.TemporaryDirectory(dir=upstream.parent if upstream else None) as tmp:
        root = Path(tmp).resolve()
        src = root / "source"
        (root / "carry").mkdir()
        env = dict(PATH="/usr/bin:/bin", HOME=tmp, GIT_CONFIG_NOSYSTEM="1",
                   RUST_LOG="hocketd=info,hocket::timing=debug", NO_COLOR="1")

        def git(*args):
            return subprocess.check_output(["git", "-c", "user.name=Example", "-c",
                "user.email=test@example.org", *args], cwd=src, env=env, text=True).strip()

        if upstream is None:
            src.mkdir()
            git("init", "-q", "--template=")
        else:
            if shutil.disk_usage(root).free < 6 * 1024**3:
                raise RuntimeError("Go benchmark requires 6 GiB free")
            subprocess.run(["git", "clone", "-q", "--template=", "--no-hardlinks", "--no-checkout",
                            str(upstream), str(src)], check=True, env=env)
            if git("rev-parse", "HEAD") != GO_COMMIT or git("rev-parse", "HEAD^{tree}") != GO_TREE:
                raise ValueError("expected a local Go 1.23.4 checkout")
            git("checkout", "-q", "--detach", GO_COMMIT)
            env.update(GIT_AUTHOR_DATE="2026-01-01T00:00:00Z", GIT_COMMITTER_DATE="2026-01-01T00:00:00Z")
        (src / "rules.py").write_text(SOURCE)
        git("add", "--", "rules.py")
        git("commit", "-qm", "Base")
        base = git("rev-parse", "HEAD")
        if upstream is not None:
            assert git("diff", "--name-status", GO_COMMIT, base) == "A\trules.py"
            assert not git("status", "--porcelain")
            assert len(git("ls-files", "-z").strip("\0").split("\0")) == 13245
            env.pop("GIT_AUTHOR_DATE")
            env.pop("GIT_COMMITTER_DATE")
        start = time.monotonic()
        with (root / "trace").open("w") as trace:
            daemon = subprocess.Popen([
                daemon_path, "--addr", "127.0.0.1:0", "--database", "tasks.db",
                "--workspaces-root", "spaces", "--worktrees-root", "trees",
                "--cpu-slots", "1", "--io-slots", "1", "--task-timeout-ms", "15000",
            ], cwd=root, env=env, stdout=trace)
            try:
                for _ in range(500):
                    match = re.search(r"addr=(127\.0\.0\.1:\d+)", (root / "trace").read_text())
                    if match:
                        break
                    if daemon.poll() is not None:
                        raise RuntimeError("daemon stopped")
                    time.sleep(.01)
                if not match:
                    raise TimeoutError("daemon startup")
                rows, imports = asyncio.run(workload(root, "http://" + match[1], arm, base, sessions))
            finally:
                shutdown = time.monotonic()
                daemon.terminate()
                try:
                    code = daemon.wait(timeout=20)
                except subprocess.TimeoutExpired:
                    daemon.kill()
                    daemon.wait()
                    raise
        end = time.monotonic()
        elapsed = end - start
        assert code == 0 and len(rows) == TURNS * sessions * 2
        assert not any(p.is_dir() and not p.name.startswith(".") for p in (root / "trees").iterdir())
        # Check the durable acknowledgements independently, after the same
        # termination-to-exit clock on both builds. Never trigger recovery.
        with closing(sqlite3.connect((root / "tasks.db").as_uri() + "?mode=ro", uri=True)) as db:
            pending = db.execute("SELECT count(*) FROM workspace_cleanup").fetchone()[0]
            assert pending == 0, "workspace cleanup was deferred to restart"
        log = (root / "trace").read_text()
        phases = "workspace snapshot stages" in log or "workspace terminal commit" in log
        drain = re.findall(r"scheduler drained drain_us=(\d+)", log)
        assert len(drain) <= 1
        for row in rows:
            tid = row["id"]
            for key in ("exit_ns", "queue_us"):
                (value,) = re.findall(rf'task="?{tid}"? {key}=(\d+)', log)
                row[key] = int(value)
            waits = re.findall(rf'task="?{tid}"? overlay_wait_us=(\d+)', log)
            if waits:
                (wait,) = waits
                row["overlay_wait_us"] = int(wait)
            if drain and arm == SAVED:
                if "workspace checkout stages" in log:
                    pattern = " ".join(rf"{key}=(\d+)" for key in CHECKOUT_PHASES)
                    (values,) = re.findall(rf'task="?{tid}"? {pattern}', log)
                    row.update(zip(CHECKOUT_PHASES, map(int, values), strict=True))
                ((remove, ack),) = re.findall(rf'task="?{tid}"? cleanup_us=(\d+) ack_us=(\d+)', log)
                row.update(cleanup_us=int(remove), ack_us=int(ack))
                saves = re.findall(rf'task="?{tid}"? save_us=(\d+) maintenance_wait_us=(\d+)', log)
                if saves:
                    ((save_us, wait_us),) = saves
                    assert row["edit"]
                    row.update(save_us=int(save_us), maintenance_wait_us=int(wait_us))
                if phases:
                    groups = (COMMIT_PHASES, SAVE_PHASES) if row["edit"] else (COMMIT_PHASES,)
                    for fields in groups:
                        pattern = " ".join(rf"{key}=(\d+)" for key in fields)
                        (values,) = re.findall(rf'task="?{tid}"? {pattern}', log)
                        row.update(zip(fields, map(int, values), strict=True))
                    hints = re.findall(rf'task="?{tid}"? marker_us=\d+ .*?writeback_files=(\d+)', log)
                    if hints:
                        (submitted,) = hints
                        assert row["edit"]
                        row["writeback_files"] = int(submitted)
                    if "workspace checkout stages" in log and row["edit"]:
                        ((seen, helper),) = re.findall(
                            rf'task="?{tid}"? marker_us=\d+ .*?scan_files=(\d+) helper_files=(\d+)', log)
                        row.update(scan_files=int(seen), helper_files=int(helper))
            assert row["submitted_ns"] <= row["first_ns"] <= row["exit_ns"] <= row["terminal_ns"]
            assert row["terminal_ns"] <= row["before_persist_ns"] <= row["readable_ns"]
        retained = root / ("carry" if arm == CLIENT else "spaces")
        size = sum(p.stat().st_size for p in retained.rglob("*") if p.is_file())
        assert git("rev-parse", "HEAD") == base and not git("status", "--porcelain")
        return dict(arm=arm, seconds=elapsed, retained_bytes=size, tasks=rows,
                    fixture=base, imports_ns=imports, shutdown_s=end - shutdown,
                    pending_cleanup=pending, drain_us=int(drain[0]) if drain else None,
                    parallel_cleanups=log.count("workspace parallel cleanup"),
                    packed_blobs=list(map(int, re.findall(r"workspace packed blobs=(\d+)", log))),
                    packed_trees=list(map(int, re.findall(r"workspace packed blobs=\d+ trees=(\d+)", log))),
                    copied_entries=list(map(int, re.findall(r"workspace packed blobs=\d+ trees=\d+ copied=(\d+)", log))),
                    cloned_files=list(map(int, re.findall(r"workspace cloned cloned=(\d+)", log))),
                    reused_blobs=list(map(int, re.findall(r"workspace snapshot reused=(\d+)", log))),
                    overlay_batches=[list(map(int, counts)) for counts in re.findall(
                        r"workspace overlay batches single=(\d+) dual=(\d+) triple=(\d+) quad=(\d+)", log)],
                    cache_hits=list(map(int, re.findall(r"workspace base cache hits=(\d+)", log))),
                    cache_bytes=list(map(int, re.findall(r"workspace base cache hits=\d+ decoded=(\d+)", log))),
                    warnings=sum("WARN" in line for line in log.splitlines()))


def report(legs):
    def pair(values):
        vals = sorted(values)
        return [round(vals[math.ceil(p * len(vals)) - 1], 3) for p in (.5, .95)]

    if not legs or len(legs) % 4:
        raise ValueError("expected complete four-leg blocks")
    for i in range(0, len(legs), 4):
        block = legs[i:i + 4]
        order = [leg["arm"] for leg in block]
        if order not in ([CLIENT, SAVED, SAVED, CLIENT], [SAVED, CLIENT, CLIENT, SAVED]):
            raise ValueError("expected balanced client and workspace paths")
        if len({len(leg["tasks"]) for leg in block}) != 1:
            raise ValueError("inconsistent task counts")
    costs = {}
    for arm in (CLIENT, SAVED):
        runs = [leg for leg in legs if leg["arm"] == arm]
        rows = [r for run in runs for r in run["tasks"]]
        costs[arm] = sum(run["seconds"] for run in runs) * 2 / len(rows)
        print(arm, dict(
            repairs=len(rows) // 2,
            submit_to_read_ms=pair((r["first_ns"] - r["submitted_ns"]) / 1e6 for r in rows),
            queue_ms=pair(r["queue_us"] / 1e3 for r in rows),
            handoff_ms=pair((r["readable_ns"] - r["exit_ns"]) / 1e6 for r in rows),
            machine_s_per_repair=round(costs[arm], 4),
            max_checkout_backlog=max(r["backlog"] for r in rows),
            retained_bytes=[run["retained_bytes"] for run in runs],
        ))
    print(f"Workspace overhead per verified fix {(costs[SAVED] / costs[CLIENT] - 1) * 100:+.2f}%")


if __name__ == "__main__":
    import argparse

    if not __debug__:
        raise RuntimeError("run with assertions enabled")
    parser = argparse.ArgumentParser(description=__doc__)
    group = parser.add_mutually_exclusive_group()
    group.add_argument("results", nargs="?", type=Path, help="report an earlier run")
    group.add_argument("--go", type=Path, help="local shallow clone of go1.23.4")
    args = parser.parse_args()
    if args.results:
        report(json.loads(args.results.read_text()))
    else:
        order = [CLIENT, SAVED, SAVED, CLIENT]
        if args.go:
            order.extend([SAVED, CLIENT, CLIENT, SAVED])
        upstream = args.go.resolve(strict=True) if args.go else None
        runs = [leg(arm, upstream=upstream) for arm in order]
        if upstream:
            assert len({run["fixture"] for run in runs}) == 1
        print(json.dumps(runs))
