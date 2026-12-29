"""Compare client-carried edits with saved revisions on one loopback host."""

import asyncio
import base64
import json
import math
import os
import re
import shlex
import subprocess
import tempfile
import time
from pathlib import Path

from hocket import AsyncHocketClient

DAEMON = Path(__file__).resolve().parents[2] / "target/release/hocketd"
TURNS = 5
CLIENT, SAVED = "client", "workspace"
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
    heads = {}
    carried = {}
    async with AsyncHocketClient(url) as client:
        if arm == SAVED:
            for session in range(sessions):
                heads[session] = await client.create_workspace("source", base)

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
            tid = job["id"]
            async with client.stream_task_events(tid) as events:
                async for task in events:
                    status = task["status"]
            if status["state"] != "completed" or any(status["leases"].values()):
                raise RuntimeError(status)
            output = await client.get_task_log(tid)
            result = re.search(r"^result (\S+)$", output, re.M)[1]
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
                                submitted_ns=submitted, readable_ns=readable, backlog=backlog))

        for turn in range(TURNS):
            for edit in (True, False):
                await asyncio.gather(*(stage(i, turn, edit) for i in range(sessions)))
    return records


def leg(arm, sessions=2):
    with tempfile.TemporaryDirectory() as tmp:
        root = Path(tmp).resolve()
        src = root / "source"
        src.mkdir()
        (root / "carry").mkdir()
        env = dict(PATH="/usr/bin:/bin", HOME=tmp, GIT_CONFIG_NOSYSTEM="1",
                   RUST_LOG="hocketd=info,hocket::timing=debug", NO_COLOR="1")

        def git(*args):
            return subprocess.check_output(["git", "-c", "user.name=Example", "-c",
                "user.email=test@example.org", *args], cwd=src, env=env, text=True).strip()

        git("init", "-q", "--template=")
        (src / "rules.py").write_text(SOURCE)
        git("add", ".")
        git("commit", "-qm", "Base")
        base = git("rev-parse", "HEAD")
        start = time.monotonic()
        with (root / "trace").open("w") as trace:
            daemon = subprocess.Popen([
                DAEMON, "--addr", "127.0.0.1:0", "--database", "tasks.db",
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
                rows = asyncio.run(workload(root, "http://" + match[1], arm, base, sessions))
            finally:
                daemon.terminate()
                try:
                    code = daemon.wait(timeout=20)
                except subprocess.TimeoutExpired:
                    daemon.kill()
                    daemon.wait()
                    raise
        elapsed = time.monotonic() - start
        assert code == 0 and len(rows) == TURNS * sessions * 2
        assert not any(p.is_dir() and not p.name.startswith(".") for p in (root / "trees").iterdir())
        log = (root / "trace").read_text()
        for row in rows:
            tid = row["id"]
            for key in ("exit_ns", "queue_us"):
                (value,) = re.findall(rf'task="?{tid}"? {key}=(\d+)', log)
                row[key] = int(value)
            assert row["submitted_ns"] <= row["first_ns"] <= row["exit_ns"] <= row["readable_ns"]
        retained = root / ("carry" if arm == CLIENT else "spaces")
        size = sum(p.stat().st_size for p in retained.rglob("*") if p.is_file())
        return dict(arm=arm, seconds=elapsed, retained_bytes=size, tasks=rows)


def report(legs):
    def pair(values):
        vals = sorted(values)
        return [round(vals[math.ceil(p * len(vals)) - 1], 3) for p in (.5, .95)]

    for arm in (CLIENT, SAVED):
        runs = [leg for leg in legs if leg["arm"] == arm]
        rows = [r for run in runs for r in run["tasks"]]
        print(arm, dict(
            repairs=len(rows) // 2,
            submit_to_read_ms=pair((r["first_ns"] - r["submitted_ns"]) / 1e6 for r in rows),
            queue_ms=pair(r["queue_us"] / 1e3 for r in rows),
            handoff_ms=pair((r["readable_ns"] - r["exit_ns"]) / 1e6 for r in rows),
            machine_s_per_repair=round(sum(run["seconds"] for run in runs) * 2 / len(rows), 4),
            max_checkout_backlog=max(r["backlog"] for r in rows),
            retained_bytes=[run["retained_bytes"] for run in runs],
        ))


if __name__ == "__main__":
    import sys

    if len(sys.argv) == 2:
        report(json.loads(Path(sys.argv[1]).read_text()))
    else:
        runs = [leg(arm) for arm in (CLIENT, SAVED, SAVED, CLIENT)]
        print(json.dumps(runs))
