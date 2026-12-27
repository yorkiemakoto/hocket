"""Scale the frozen repair payload with multiple independent producer streams."""
import asyncio
import hashlib
import heapq
import json
import os
import shutil
import subprocess
import sys
import tempfile
from pathlib import Path

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE.parent / "fair"))
from trial import FIELDS, SDK, Trial, signature
from admission import Admission, FairQueue
from batches import BatchQueue
from protocol import SAMPLE_KEYS, SLOTS, require, trace
import run

COLUMNS = FIELDS + ["submitted_no", "permit_no"]
HORIZONS = {16: 1, 128: 8, 2048: 64, 4096: 128, 10000: 320}
LIMITS = {16: 60, 128: 120, 2048: 650, 4096: 500, 10000: 900}
RESERVE = 8 * 1024**3


def fingerprint():
    h = hashlib.sha256(signature().encode())
    for path in [SDK / "batches.py", HERE / "PROTOCOL.md", HERE / "workload.py", HERE / "series.py"]:
        h.update(path.read_bytes())
    return h.hexdigest()


def history(n, seed):
    # Fresh permutations per 3,072 draws. Never silently truncate at the source length.
    waits = []
    while len(waits) < n:
        waits.extend(trace(3072, 81000 + 100*seed + len(waits)//3072))
    return waits[:n]


def developer(index, width, n, seed):
    """One stable caller. It owns a bulk job and submits both kinds of one-offs."""
    name = f"dev{(index + seed) % width}"
    stop = 12 if n == 16 else 40 + 4*(HORIZONS[n]-4)
    for i in range(index, stop+1, width):
        due = i*40000 if n == 16 else min(i, 40)*100000 + max(0, i-40)*250000
        yield due, name, "git", i
    count = 3 if n == 16 else HORIZONS[n]+6
    for j in range(index, count, width):
        k = 4*(j+1)
        t = k*40000 + 20000 if n == 16 else min(k, 40)*100000 + max(0, k-40)*250000 + 50000
        yield t, name, "digest", j


def plan(n, seed, width):
    streams = [sorted(developer(i, width, n, seed)) for i in range(width)]
    return list(heapq.merge(*streams))


class Direct:
    """Pass all work to the ordinary backend FIFO. No application window."""

    def __init__(self):
        self.ready = asyncio.Queue()

    def put_nowait(self, source, key, *, continuation=False):
        self.ready.put_nowait(key)

    async def get(self):
        return Admission(await self.ready.get(), lambda: None)

    def empty(self):
        return self.ready.empty()

    def qsize(self):
        return self.ready.qsize()


class RecordingQueue:
    def __init__(self, policy, rows):
        self.inner = {"batch": lambda: BatchQueue(SLOTS), "source": lambda: FairQueue(SLOTS),
                      "direct": Direct}[policy]()
        self.rows = rows
        self.ordinal = 0

    def put_batch(self, source, keys):
        if isinstance(self.inner, BatchQueue):
            self.inner.put_batch_nowait(source, keys)
        else:
            for key in keys:
                self.inner.put_nowait(source, key)

    def put_nowait(self, *args, **kwargs):
        self.inner.put_nowait(*args, **kwargs)

    async def get(self):
        ticket = await self.inner.get()
        self.ordinal += 1
        self.rows[ticket.item]["permit_no"] = self.ordinal
        return ticket

    def empty(self):
        return self.inner.empty()

    def qsize(self):
        return self.inner.qsize()


class ObservationEnded(Exception):
    """The predeclared fixed-worker observation window elapsed."""


class Scale(Trial):
    def __init__(self, root, arm, n, seed, policy, width, payload):
        super().__init__(root, arm, "daemon" if arm == "hocket" else "native", n, seed, payload)
        self.waits = history(n, seed)
        self.width = width
        self.policy = policy
        self.queue = RecordingQueue(policy, self.rows)
        self.arrivals = plan(n, seed, width)
        self.cutoff = (HORIZONS[n]+15)*1000000 if arm == "fixed" and n > 2048 else None
        self.drained = 0

    async def inject(self):
        # Receipt and copying into the client happen on the measurement clock.
        for part in range(self.width):
            owner = f"dev{(part+self.seed) % self.width}"
            keys = []
            for i in range(part*self.n//self.width, (part+1)*self.n//self.width):
                key = ("read", i)
                self.rows[key] = dict(kind="read", id=i, due=0, submit=self.us(), source=owner)
                self.exits[key] = asyncio.Event()
                keys.append(key)
            self.queue.put_batch(owner, keys)
        for due, owner, kind, i in self.arrivals:
            if due:
                await asyncio.sleep(max(0, due-self.us())/1e6)
            self.receive(owner, kind, i, due)

    async def worker(self):
        if not self.cutoff:
            return await super().worker()
        # Only fixed uses a time-limited observation. Finish each running pair,
        # retain the unselected tail in the archive, never retry or reclassify it.
        while self.us() < self.cutoff:
            ticket = await self.queue.get()
            row = self.rows[ticket.item]
            row["dispatch"] = row["send"] = row["ack"] = self.us()
            try:
                async with self.compute:
                    self.running += 1
                    await self.stage(ticket.item)
                    self.running -= 1
            finally:
                row["release"] = self.us()
                ticket.release()
        self.drained += 1
        if self.drained == SLOTS and not self.finished.done():
            self.finished.set_exception(ObservationEnded())

    async def health_check(self):
        high = 0
        while True:
            load = os.getloadavg()
            free = shutil.disk_usage(self.root).free
            self.health.append([self.us(), *load, free])
            high = high+1 if load[0] > 18 else 0
            require(free > RESERVE and high < 30, "host pressure")
            await asyncio.sleep(1)

    async def measure(self, binary):
        # Change only this isolated benchmark process's outer watchdog.
        run.ARM_TIMEOUT = LIMITS[self.n]
        censored = False
        try:
            await super().run(binary)
        except ObservationEnded:
            require(self.cutoff and self.running == self.used == self.waiting == 0,
                    "fixed drain")
            require(self.queue.qsize() == sum("done" not in r for r in self.rows.values()),
                    "lost fixed tail")
            require(not any(self.trees.iterdir()), "residual worktree")
            require(len(list(self.files.iterdir())) == 4*sum(
                r["kind"] == "fix" for r in self.rows.values()), "partial exports")
            require(subprocess.run(["/usr/bin/git", "diff", "--quiet", "HEAD"],
                cwd=self.root / "fixture", env=run.ENV).returncode == 0, "changed fixture")
            censored = True
        return self.snapshot("censored" if censored else "complete")

    def snapshot(self, outcome):
        for pos, r in enumerate(self.rows.values(), 1):
            r["submitted_no"] = pos
        return dict(n=self.n, arm=self.arm, seed=self.seed, policy=self.policy, width=self.width,
                    protocol=fingerprint(), fixture=self.commit, launcher=self.launcher,
                    keys=COLUMNS, rows=[[r.get(k) for k in COLUMNS] for r in self.rows.values()],
                    sample_keys=SAMPLE_KEYS, samples=self.samples, health=self.health,
                    outcome=outcome, cutoff_us=self.cutoff, pending=self.queue.qsize(),
                    correct=sum(r["kind"] == "fix" and r.get("ok") is True for r in self.rows.values()),
                    leases_left=0 if outcome in ("complete", "censored") else None)


async def main(folder, binary, payload, arm, n, seed, policy, width):
    with tempfile.TemporaryDirectory(prefix="scale-repair-") as directory:
        root = Path(directory).resolve()
        trial = Scale(root, arm, int(n), int(seed), policy, int(width), payload)
        try:
            data = await trial.measure(binary)
            for i in (0, 1):
                for ext in ("patch", "report"):
                    name = f"{i}.{ext}"
                    content = (trial.files / name).read_bytes()
                    if (folder / name).exists():
                        require(content == (folder / name).read_bytes(), "export mismatch")
                    else:
                        (folder / name).write_bytes(content)
        except BaseException as exc:
            data = trial.snapshot(type(exc).__name__)
            data["error"] = str(exc) if isinstance(exc, ValueError) else type(exc).__name__
            if data["error"] not in ("host pressure", "resource pressure", "command failed",
                                     "daemon task error", "missed stream"):
                data["error"] = type(exc).__name__
    data["removed"] = not root.exists()
    require(data["removed"], "temporary directory")
    print(json.dumps(data, separators=(",", ":")))


if __name__ == "__main__":
    asyncio.run(main(Path(sys.argv[1]), *sys.argv[2:]))
