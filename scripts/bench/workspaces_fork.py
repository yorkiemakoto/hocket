"""Time workspace creation and revision forks in the pinned Go source tree."""
import argparse
import asyncio
from contextlib import asynccontextmanager
import json
import math
from pathlib import Path
import re
import shutil
import statistics
import subprocess
import tempfile
import time

from workspaces import AsyncHocketClient, DAEMON, GO_COMMIT, GO_TREE

TARGET = "src/runtime/runtime-gdb.py"
ARMS = ("reuse", "fork_base", "fork_edit")
ROUNDS = 20


@asynccontextmanager
async def daemon(binary, root, env):
    proc = await asyncio.create_subprocess_exec(
        binary, "--addr", "127.0.0.1:0", "--database", "tasks.db",
        "--workspaces-root", "spaces", "--worktrees-root", "trees",
        "--cpu-slots", "1", "--io-slots", "1", "--task-timeout-ms", "60000",
        cwd=root, env=env, stdout=asyncio.subprocess.PIPE,
    )
    try:
        line = await asyncio.wait_for(proc.stdout.readline(), 15)
        address = re.search(r"addr=(127\.0\.0\.1:\d+)", line.decode())[1]
        async with AsyncHocketClient("http://" + address, timeout=90) as client:
            yield client
    finally:
        if proc.returncode is None:
            proc.terminate()
        try:
            await asyncio.wait_for(proc.wait(), 30)
        except asyncio.TimeoutError:
            proc.kill()
            await proc.wait()
            raise
        assert proc.returncode == 0


async def task(client, ws, command, save=False):
    job = await client.create_workspace_task(
        ws["id"], {"revision": ws["head"], "commands": [command], "save": save}
    )
    async with client.stream_task_events(job["id"]) as stream:
        async for item in stream:
            if item["status"]["state"] in ("failed", "cancelled", "completed"):
                assert item["status"]["state"] == "completed", item["status"]
                return item["workspace"]["saved"] if save else None
    raise RuntimeError("missing terminal event")


async def measure(root, binary, upstream):
    env = dict(PATH="/usr/bin:/bin", HOME=str(root), GIT_CONFIG_NOSYSTEM="1",
               RUST_LOG="hocketd=info", NO_COLOR="1")
    source = root / "source"
    subprocess.run(["git", "clone", "-q", "--no-checkout", "--no-hardlinks", "--template=",
                    str(upstream), str(source)], env=env, check=True)
    ids = subprocess.check_output(["git", "rev-parse", "HEAD", "HEAD^{tree}"],
                                  cwd=source, env=env, text=True).splitlines()
    assert ids == [GO_COMMIT, GO_TREE]
    rows = []

    async def timed(arm, operation):
        start = time.monotonic_ns()
        ws = await operation
        elapsed = time.monotonic_ns() - start
        assert ws["base"] == GO_COMMIT
        private = root / "spaces" / ws["id"]
        assert private.is_dir()
        stats = [p.stat() for p in private.rglob("*") if p.is_file()]
        rows.append(dict(arm=arm, ns=elapsed, workspace=ws["id"], revision=ws["head"],
                         retained=ws["retained_bytes"], files=len(stats),
                         private_bytes=sum(s.st_size for s in stats)))
        return ws

    children = []
    async with daemon(binary, root, env) as client:
        parent = await timed("import", client.create_workspace("source", GO_COMMIT))
        wid = parent["id"]
        selected = await task(client, parent, f"printf '\\n# reviewed\\n' >> {TARGET}", True)
        rev = selected["revision"]
        patch = await client.get_workspace_diff(wid, rev)
        assert TARGET in patch and "+# reviewed" in patch
        edited = await client.get_workspace(wid)
        later = await task(client, edited, f"echo '# later' >> {TARGET}", True)
        assert later["revision"] != rev

        # Rotate and reverse within each pair of rounds. Each request starts
        # a fresh workspace. Validation, deletion and task time stay outside.
        for i in range(ROUNDS):
            offset = (i // 2) % len(ARMS)
            order = ARMS[offset:] + ARMS[:offset]
            for arm in order if i % 2 == 0 else order[::-1]:
                if arm == "reuse":
                    call = client.create_workspace("source", GO_COMMIT)
                else:
                    call = client.fork_workspace(wid, rev if arm == "fork_edit" else parent["head"])
                ws = await timed(arm, call)
                changed = arm == "fork_edit"
                assert ws["retained_bytes"] == (edited if changed else parent)["retained_bytes"]
                assert await client.get_workspace_diff(ws["id"], ws["head"]) == (patch if changed else "")
                if changed:
                    children.append(ws)
                else:
                    await client.delete_workspace(ws["id"])

        assert (await client.get_workspace(wid))["head"] == later["revision"]
        source.rename(root / "offline")
        await client.delete_workspace(wid)
    async with daemon(binary, root, env) as client:
        check = f"git diff --cached --quiet && test \"$(tail -1 {TARGET})\" = '# reviewed'"
        change = await task(client, children[0], check + f" && echo '# independent' >> {TARGET}", True)
        assert change["tree"] != selected["tree"]
        await client.delete_workspace(children[0]["id"])
        await task(client, children[1], check)
        for child in children[1:]:
            assert await client.get_workspace_diff(child["id"], child["head"]) == patch
            await client.delete_workspace(child["id"])
    assert not list((root / "spaces").glob("*/store.git"))
    return dict(commit=GO_COMMIT, tree=GO_TREE, edited_tree=selected["tree"], rows=rows)


def report(result):
    rows = result["rows"]
    assert result["commit"] == GO_COMMIT and result["tree"] == GO_TREE
    assert len(rows) == len({r["workspace"] for r in rows}) == len({r["revision"] for r in rows})
    assert len(rows) == 1 + ROUNDS * len(ARMS) and rows[0]["arm"] == "import"
    print("## Fork a retained Go revision")
    print(f"\nFirst import took {rows[0]['ns']/1e6:.2f} ms (one observation).")
    print("\n| Operation | Count | Median ms | P95 ms | Median private bytes |")
    print("| --- | ---: | ---: | ---: | ---: |")
    for arm in ARMS:
        group = [r for r in rows if r["arm"] == arm]
        assert len(group) == ROUNDS
        times = sorted(r["ns"]/1e6 for r in group)
        size = statistics.median(r["private_bytes"] for r in group)
        print(f"| {arm} | {len(group)} | {statistics.median(times):.2f} "
              f"| {times[math.ceil(len(group)*.95)-1]:.2f} | {size:.0f} |")
    print("\nSerial loopback API times. Private bytes sum regular file lengths inside each workspace, "
          "excluding the shared base, database and filesystem allocation overhead. "
          "The edit appends a comment to " + TARGET + ". Recovery checks run outside timing.")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("results", type=Path)
    parser.add_argument("--go", type=Path)
    parser.add_argument("--daemon", type=Path, default=DAEMON)
    args = parser.parse_args()
    if not __debug__:
        parser.error("run with assertions enabled")
    if args.go:
        if args.results.exists():
            parser.error("use a new result file")
        if shutil.disk_usage(args.results.parent).free < 2 * 1024**3:
            parser.error("reserve 2 GiB next to the results")
        with tempfile.TemporaryDirectory(dir=args.results.parent) as tmp:
            data = asyncio.run(measure(Path(tmp).resolve(), args.daemon.resolve(), args.go.resolve()))
            with args.results.open("x") as output:
                json.dump(data, output, indent=2)
    report(json.loads(args.results.read_text()))
