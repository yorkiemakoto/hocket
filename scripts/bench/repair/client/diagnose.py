"""Bounded local diagnostics. No entry point to the 1,024 series."""
import asyncio
import contextlib
import gzip
import hashlib
import json
import os
import resource
import shutil
import subprocess
import sys
import tempfile
from pathlib import Path
from unittest.mock import patch

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))
import verify
from series import run_cell
import measure
from measure import ENV, GitCell, RepairExecutor, hocket, require, run


class Budget(hocket.FairQueue):
    """Lab-only 2:1 permit time for first turns vs started work."""

    async def get(self):
        group = await super().get()
        if not group.item:
            return group
        # CallQueue uses boolean group keys. Double the actual elapsed
        # charge for started turns, including follow-ups. All inner producer
        # queues, rotation and live limits stay intact. No task inspection.
        state = self._sources[True]

        def release():
            before = state.service
            group.release()
            state.service += state.service - before

        return hocket.Admission(group.item, release)


class Candidate(hocket.CallQueue):
    def __init__(self, window):
        super().__init__(window)
        self._service = Budget(window)


class Unlocked(GitCell):
    """Reproduce the old admission to Git. Never use for formal runs."""

    def __init__(self, *args):
        super().__init__(*args)
        self.registry = contextlib.nullcontext()


original_fixture = run.fixture


def identified(root):
    # Only the just-created private fixture. Never touch the operator's Git configuration.
    commit = original_fixture(root)
    for field, value in [("user.name", "Fixture"), ("user.email", "test@example.invalid")]:
        subprocess.run(["/usr/bin/git", "config", "--local", field, value], check=True,
                       cwd=root/"fixture", env=dict(ENV, HOME=str(root)), timeout=10)
    return commit


def run_one(case, variant, folder, binary):
    payload = subprocess.check_output(["/usr/bin/python3", "-I", "-c", "import sys;print(sys.executable)"],
                                      text=True, env=ENV).strip()
    snapshots = {}

    class Observer(RepairExecutor):
        async def _consume(self, events, ticket, row):
            marks = snapshots[str(row["permit"])] = {}

            async def observed():
                async for event in events:
                    state = event["status"]["state"]
                    if state in ("admitted", "provisioning", "running"):
                        marks.setdefault(state, self.now())
                    yield event

            await super()._consume(observed(), ticket, row)

    with patch.object(measure, "RepairExecutor", Observer), \
         patch.object(run, "fixture", identified if "identity" in variant else original_fixture), \
         patch.object(hocket, "CallQueue", Candidate if "weighted" in variant else hocket.CallQueue):
        data = asyncio.run(measure.child(case, folder, binary, payload))
    data.update(variant=variant, snapshots=snapshots)
    return data


# Separate the private fixture identity from the candidate queue. Flip
# path order on each pair. Plain is only a diagnostic for provisioning.
PLAN = [("g", "standard"), ("d", "standard"), ("d", "identity"), ("g", "identity"),
        ("p", "standard"), ("g", "weighted"), ("d", "weighted"),
        ("d", "identity-weighted"), ("g", "identity-weighted")]


def cases():
    return [([arm, 128, 1, 4], variant) for arm, variant in PLAN]


def save(path, data):
    path.write_bytes(gzip.compress(json.dumps(data, separators=(",", ":")).encode(), mtime=0))


async def registry_case(mode, op):
    # Real CLI processes in a fresh private source. Stretch the interval
    # between creating and populating a sibling's commondir file. This is
    # a controlled fault, never a claim about the stopped archive.
    with tempfile.TemporaryDirectory() as tmp:
        root = Path(tmp).resolve()
        cell = (GitCell if mode == "guarded" else Unlocked)(root, ["D", 8, 0, 1], None)
        cell.origin = run.clock()

        async def submit(action, i):
            tree = str(cell.trees/str(i))
            args = ("--detach", "--quiet", "--", tree, "HEAD") if action == "add" else (
                "--force", "--", tree)
            cell.issued += 1
            row = dict(kind="tree", id=i, permit=cell.issued, send=cell.us())
            cell.rows[cell.issued] = row
            await cell.worktree(row, action, *args)

        await submit("add", 0)
        if op == "remove":
            await submit("add", 1)
        marker = root/"fixture/.git/worktrees/0/commondir"
        original = marker.read_bytes()
        requested = asyncio.Event()

        async def probe():
            requested.set()
            try:
                await submit(op, 1)
            except ValueError:
                require(cell.halt, "failure was not recorded")

        async with cell.registry:
            marker.write_bytes(b"")
            begin = cell.us()
            try:
                if mode != "serial":
                    task = asyncio.create_task(probe())
                    await requested.wait()  # Peer reached the gate or spawned Git.
                    if mode == "unlocked":
                        await task
            finally:
                marker.write_bytes(original)
                end = cell.us()
        if mode == "serial":
            await probe()
        else:
            await task
        if not cell.halt:
            if op == "add":
                await submit("remove", 1)
            await submit("remove", 0)
        clear = not list(cell.trees.iterdir()) and not list((root/"fixture/.git/worktrees").glob("*"))
    return dict(mode=mode, op=op, window=[begin, end], halt=cell.halt, audit=cell.audit,
                planned=4, clear=clear, removed=not root.exists())


def controls(folder):
    folder.mkdir()
    for op in ("add", "remove"):
        for mode in ("serial", "unlocked", "guarded"):
            data = asyncio.run(asyncio.wait_for(registry_case(mode, op), 30))
            save(folder/f"{mode}-{op}.json.gz", data)
            require(data["removed"], "fixture cleanup failed")
            events = data["audit"]["operations"]
            if mode == "unlocked":
                require(data["halt"] and events[-1]["op"] == op and events[-1]["code"] == 128
                        and "commondir" in events[-1]["git"], "expected sibling failure absent")
            else:
                require(data["clear"] and not data["halt"] and len(events) == data["planned"],
                        "registry control failed")
    for fault in ("command", "result"):
        # Two independent negative controls. Keep the 32-stage plan even
        # if the first repair never produces a continuation.
        case = ["D", 8, 0, 1]
        if fault == "command":
            inject = patch.object(GitCell, "command", return_value=["/bin/sh", "-c", "exit 7"])
        else:
            inject = patch.object(measure, "replay", side_effect=ValueError("invalid result"))
        with inject:
            data = run_one(case, "standard", folder, None)
        save(folder/f"{fault}.json.gz", data)
        require(data["outcome"] == "ValueError" and data["removed"], "missing negative control")
        failed, = [op for op in data["audit"]["operations"] if op["error"] == "ValueError"]
        require(failed["op"] == fault and failed["code"] == (7 if fault == "command" else None)
                and verify.loss(data, case)["stages"]["planned"] == 32, "incorrect failure stage")


def cells(folder, binary, sha):
    require(binary.is_absolute() and hashlib.sha256(binary.read_bytes()).hexdigest() == sha,
            "wrong release digest")
    require(sys.version_info[:2] == (3, 12) and resource.getrlimit(resource.RLIMIT_NOFILE)[0] >= 1200,
            "use Python 3.12 and 1,200 descriptors")
    folder.mkdir()
    plan = dict(binary=sha, sdk=measure.installed(), plan=cases(), driver=sys.version.split()[0],
                git=subprocess.check_output(["/usr/bin/git", "--version"], env=ENV, text=True).strip())
    (folder/"plan.json").write_text(json.dumps(plan, indent=2)+"\n")
    for i, (case, variant) in enumerate(cases(), 1):
        require(os.getloadavg()[0] <= 8 and shutil.disk_usage(folder).free >= 10*1024**3,
                "preflight stop")
        print(i, case, variant, flush=True)
        # Save even an absent or malformed child report before enforcing
        # the plan and the normal completed-cell assertions.
        cmd = [sys.executable, "-I", "-B", __file__, "child", str(i), str(folder), str(binary)]
        data = run_cell(cmd, case, False, folder)
        save(folder/f"sample-{i}.json.gz", data)
        require("missing_report" not in data, "no reliable child observations")
        require(data["case"] == case and data["variant"] == variant and data["installed"] == plan["sdk"],
                "identity mismatch")
        verify.check_paired(data, case, verify.source(), owners=True)
        verify.exported(folder)


if __name__ == "__main__":
    mode = sys.argv[1] if len(sys.argv) > 1 else None
    if mode == "child" and len(sys.argv) == 5:
        _, _, i, folder, binary = sys.argv
        data = run_one(*cases()[int(i)-1], Path(folder), Path(binary))
        print(json.dumps(data, separators=(",", ":")))
    elif mode == "controls" and len(sys.argv) == 3:
        controls(Path(sys.argv[2]))
    elif mode == "unlocked" and len(sys.argv) == 3:
        # Separate bounded, non-deterministic negative control. A failure
        # terminates this run and is never retried or folded into the matrix.
        out = Path(sys.argv[2])
        out.mkdir()
        case = ["d", 128, 1, 4]
        with patch.object(measure, "GitCell", Unlocked):
            data = run_one(case, "unlocked", out, None)
        save(out/"unlocked.json.gz", data)
        rows = verify.validate(data, case, verify.source())
        verify.operations(data, rows, guarded=False)
        verify.exported(out)
    elif mode == "matrix" and len(sys.argv) == 5:
        cells(Path(sys.argv[2]), Path(sys.argv[3]), sys.argv[4])
    else:
        raise SystemExit("Use controls OUT, unlocked OUT or matrix OUT BINARY SHA256")
