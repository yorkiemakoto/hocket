"""One process per arm. Reuse frozen v1 injection clocks, fixture and checks."""
import asyncio
import hashlib
import json
import os
import platform
import shutil
import sys
import tempfile
from collections import deque
from pathlib import Path

HERE = Path(__file__).resolve().parent
SDK = HERE.parents[3] / "sdk/python/src/hocket"
sys.path[:0] = [str(HERE.parent), str(SDK)]
from admission import FairQueue
from protocol import KEYS, SLOTS, STREAMS, require
from run import ENV, Run, execute, fingerprint

FIELDS = KEYS + "source dispatch slot exit suspend cleanup release".split()


def signature():
    digest = hashlib.sha256(fingerprint().encode())
    for path in [HERE / name for name in ("PROTOCOL.md", "trial.py", "series.py", "payload.py")]+[
            SDK / "admission.py"]:
        digest.update(path.read_bytes())
    return digest.hexdigest()


class Permits:
    """FIFO direct handoff. An arriving coroutine cannot steal a woken waiter's slot."""

    def __init__(self, count):
        self.free = count
        self.pending = deque()

    async def __aenter__(self):
        if self.free:
            self.free -= 1
            return
        waiter = asyncio.get_running_loop().create_future()
        self.pending.append(waiter)
        try:
            await waiter
        except asyncio.CancelledError:
            if not waiter.cancelled():
                self.release()
            raise

    def release(self):
        while self.pending:
            waiter = self.pending.popleft()
            if not waiter.done():
                waiter.set_result(None)
                return
        self.free += 1

    async def __aexit__(self, *exc):
        self.release()


class Trial(Run):
    def __init__(self, root, arm, launcher, n, seed, payload_python):
        super().__init__(root, arm, launcher, n, seed)
        self.queue = FairQueue(SLOTS)
        self.compute = Permits(SLOTS)
        self.streams = Permits(STREAMS)
        self.payload_python = payload_python
        self.exits = {}
        self.health = []

    def command(self, kind, i):
        return [self.payload_python, "-I", "-B", "-S", str(HERE / "payload.py"),
                str(self.root), kind, str(i)]

    def entered(self):
        try:
            for line in os.read(self.pipe, 65536).decode().splitlines():
                kind, idx, stamp = line.split()[-3:]
                key = kind, int(idx)
                field = "exit" if line.startswith("exit ") else "start"
                require(field not in self.rows[key], "duplicate marker")
                self.rows[key][field] = (int(stamp) - self.origin) // 1000
                if field == "exit":
                    self.exits[key].set()
        except Exception as exc:
            if not self.finished.done():
                self.finished.set_exception(exc)

    def receive(self, source, kind, i, due, continuation=False):
        key = kind, i
        self.rows[key] = dict(kind=kind, id=i, due=due, submit=self.us(), source=source)
        self.exits[key] = asyncio.Event()
        self.queue.put_nowait(source, key, continuation=continuation)

    def submit(self, kind, i, due):
        # Run.terminal validated the request and made the answer available.
        self.receive(self.rows["read", i]["source"], kind, i, due, continuation=True)

    async def inject(self):
        batch, periodic = {104: ("b", "a"), 105: ("a", "a")}.get(self.seed, ("a", "b"))
        for i in range(self.n):
            self.receive(batch, "read", i, 0)
        for i, due in enumerate(self.arrivals):
            if i:
                await asyncio.sleep(max(0, due - self.us()) / 1e6)
            kind = "digest" if self.seed in (104, 105) and i % 2 else "git"
            self.receive(periodic, kind, i, due)

    async def post(self):
        while True:
            permit = await self.queue.get()
            kind, i = permit.item
            row = self.rows[kind, i]
            row["dispatch"] = self.us()
            argv = self.command(kind, i)
            row["send"] = self.us()
            task = await self.daemon.post(argv, self.waits[i] if kind == "read" else 0)
            row["ack"] = self.us()
            self.spawn(self.watch(permit, task))

    async def watch(self, permit, task):
        # Subscribe immediately on POST acknowledgement. The first snapshot
        # may already show Running. This is observation time, not kernel time.
        row = self.rows[permit.item]
        reader, writer = await self.daemon.open()
        try:
            await self.daemon.headers((reader, writer), f"/v1/tasks/{task}/events")
            buf = b""
            while True:
                size = int(await reader.readline(), 16)
                require(size > 0, "SSE ended early")
                buf += (await reader.readexactly(size + 2))[:-2]
                while b"\n\n" in buf:
                    event, buf = buf.split(b"\n\n", 1)
                    for line in event.splitlines():
                        if not line.startswith(b"data:"):
                            continue
                        status = json.loads(line[5:])["status"]
                        state, leases, t = status["state"], status["leases"], self.us()
                        require(state not in ("failed", "cancelled"), "daemon task error")
                        if leases["cpu"] and leases["io"]:
                            row.setdefault("cleanup" if "suspend" in row else "slot", t)
                        if state == "suspended_llm":
                            require(not leases["cpu"] and not leases["io"], "held during wait")
                            if "suspend" not in row:
                                row["suspend"] = row["release"] = t
                                permit.release()
                        if leases["llm_streams"]:
                            row.setdefault("on", t)
                        elif "on" in row:
                            row.setdefault("off", t)
                        if state == "completed":
                            if row["kind"] == "read":
                                require("on" in row and "off" in row, "missed stream")
                            await self.exits[permit.item].wait()
                            self.terminal(row)
                            return
        finally:
            writer.close()
            row.setdefault("release", self.us())
            permit.release()

    async def resume(self, tree, row):
        await self.delay(row)
        async with self.compute:
            row["cleanup"] = self.us()
            self.running += 1
            shutil.rmtree(tree)
            self.running -= 1
        self.terminal(row)

    async def stage(self, key):
        kind, i = key
        row = self.rows[key]
        row["slot"] = self.us()
        tree, logs = self.trees / (kind + str(i)), self.logs / (kind + str(i))
        tree.mkdir()
        logs.mkdir()
        home = logs / "home"
        home.mkdir()
        code, out, err = await execute(self.command(kind, i), tree, dict(ENV, HOME=str(home)),
                                       self.launcher)
        (logs / "stdout.log").write_bytes(out)
        (logs / "stderr.log").write_bytes(err)
        require(code == 0, "command failed")
        await self.exits[key].wait()
        if kind == "read":
            if self.arm == "async":
                row["suspend"] = self.us()
                self.spawn(self.resume(tree, row))
                return
            await self.delay(row)
        row["cleanup"] = self.us()
        shutil.rmtree(tree)
        self.terminal(row)
        if kind == "read":
            # Fixed holds one permit and compute pair through the inline fix.
            follow = self.rows["fix", i]
            self.exits["fix", i] = asyncio.Event()
            t = self.us()
            follow.update(source=row["source"], dispatch=t, send=t, ack=t)
            await self.stage(("fix", i))
            follow["release"] = self.us()

    async def worker(self):
        while True:
            permit = await self.queue.get()
            row = self.rows[permit.item]
            row["dispatch"] = row["send"] = row["ack"] = self.us()
            try:
                async with self.compute:
                    self.running += 1
                    await self.stage(permit.item)
                    self.running -= 1
            finally:
                row["release"] = self.us()
                permit.release()

    async def health_check(self):
        while True:
            self.health.append([self.us(), *os.getloadavg(), shutil.disk_usage(self.root).free])
            await asyncio.sleep(1)

    async def sample(self):
        self.spawn(self.health_check())
        await super().sample()

    async def run(self, binary):
        result = await super().run(binary)
        require(all("exit" in r and "release" in r for r in self.rows.values()), "lost markers")
        result.update(keys=FIELDS, rows=[[r.get(k) for k in FIELDS] for r in self.rows.values()],
                      health=self.health, python=platform.python_version())
        return result


async def isolated(folder, binary, arm, launcher, n, seed, payload_python):
    with tempfile.TemporaryDirectory(prefix="repair-") as directory:
        root = Path(directory).resolve()
        trial = Trial(root, arm, launcher, int(n), int(seed), payload_python)
        try:
            result = await trial.run(binary)
            for i in (0, 1):
                for ext in ("patch", "report"):
                    name = f"{i}.{ext}"
                    data = (trial.files / name).read_bytes()
                    target = folder / name
                    if target.exists():
                        require(target.read_bytes() == data, "inconsistent exports")
                    else:
                        target.write_bytes(data)
        except BaseException as exc:
            partial = dict(arm=arm, n=n, seed=seed, planned=trial.arrivals,
                           error=type(exc).__name__, rows=list(trial.rows.values()),
                           samples=trial.samples, health=trial.health)
            (folder / "incomplete.json").write_text(json.dumps(partial))
            raise
    require(not root.exists(), "temporary root remains")
    result.update(protocol=signature(), removed=True)
    return result


if __name__ == "__main__":
    print(json.dumps(asyncio.run(isolated(Path(sys.argv[1]), *sys.argv[2:])), separators=(",", ":")))
