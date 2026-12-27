#!/usr/bin/env python3
"""One isolated process per arm. Only the parent selects run order."""
import argparse
import asyncio
import hashlib
import json
import os
import resource
import shutil
import signal
import subprocess
import sys
import tempfile
import time
from pathlib import Path

from daemon import Daemon
from protocol import (ARM_TIMEOUT, COMMAND_TIMEOUT, HERE, KEYS, MEM_KIB, MIN_DISK, ORDER,
                      ROOT, SAMPLE_KEYS, SLOTS, STREAMS, artifacts, probes, rank, replay,
                      require, trace)

ENV = {"PATH": "/usr/bin:/bin", "LANG": "C", "GIT_CONFIG_NOSYSTEM": "1",
       "GIT_CONFIG_GLOBAL": "/dev/null"}


def clock():
    return time.clock_gettime_ns(time.CLOCK_MONOTONIC)


def fixture(root):
    repo = root / "fixture"
    repo.mkdir()
    for name in ("shipping.py", "oversize.py", "regression.py"):
        shutil.copyfile(HERE / "fixture" / name, repo / name)
    for cmd in (["init", "-q", "--template="], ["add", "."],
                ["-c", "user.name=Fixture", "-c", "user.email=test@example.invalid",
                 "commit", "-qm", "Price boundaries"]):
        subprocess.run(["/usr/bin/git"] + cmd, cwd=repo, check=True,
                       env=dict(ENV, HOME=str(root), GIT_AUTHOR_DATE="1700000000 +0000",
                                GIT_COMMITTER_DATE="1700000000 +0000"))
    return subprocess.check_output(["/usr/bin/git", "rev-parse", "HEAD"], cwd=repo,
                                   env=ENV, text=True).strip()


def blocking(argv, tree, env):
    process = subprocess.Popen(argv, cwd=tree, env=env, start_new_session=True,
                               stdout=subprocess.PIPE, stderr=subprocess.PIPE)
    try:
        out, err = process.communicate(timeout=COMMAND_TIMEOUT)
    except subprocess.TimeoutExpired:
        os.killpg(process.pid, signal.SIGKILL)
        process.wait()
        raise
    return process.returncode, out, err


async def execute(argv, tree, env, launcher):
    if launcher == "thread":
        return await asyncio.to_thread(blocking, argv, tree, env)
    process = await asyncio.create_subprocess_exec(*argv, cwd=tree, env=env, start_new_session=True,
                                                   stdout=subprocess.PIPE, stderr=subprocess.PIPE)
    try:
        out, err = await asyncio.wait_for(process.communicate(), COMMAND_TIMEOUT)
    finally:
        if process.returncode is None:
            os.killpg(process.pid, signal.SIGKILL)
            await process.wait()
    return process.returncode, out, err


class Run:
    def __init__(self, root, arm, launcher, n, seed):
        self.root, self.arm, self.launcher = root, arm, launcher
        self.n, self.seed = n, seed
        self.waits, self.arrivals = trace(n, seed), probes(n)
        self.expected = [artifacts(i) for i in range(2)]
        self.trees = root / "trees"
        self.logs = root / "logs"
        self.files = root / "artifacts"
        for folder in (self.trees, self.logs, self.files):
            folder.mkdir()
        self.commit = fixture(root)
        self.daemon = Daemon() if arm == "hocket" else None
        self.queue = asyncio.Queue()
        self.compute = asyncio.Semaphore(SLOTS)
        self.streams = asyncio.Semaphore(STREAMS)
        self.running = self.used = self.waiting = self.completed = 0
        self.rows, self.tasks, self.samples, self.started = {}, set(), [], {}
        self.finished = asyncio.get_running_loop().create_future()

    def us(self):
        return (clock() - self.origin) // 1000

    def spawn(self, coro):
        def done(task):
            self.tasks.discard(task)
            if not task.cancelled() and task.exception() and not self.finished.done():
                self.finished.set_exception(task.exception())
        task = asyncio.create_task(coro)
        self.tasks.add(task)
        task.add_done_callback(done)

    def entered(self):
        try:
            for line in os.read(self.pipe, 65536).decode().splitlines():
                kind, idx, stamp = line.split()
                key = (kind, int(idx))
                require("start" not in self.rows[key], "duplicate command")
                self.rows[key]["start"] = (int(stamp) - self.origin) // 1000
                self.started[key].set()
        except Exception as exc:
            if not self.finished.done():
                self.finished.set_exception(exc)

    def submit(self, kind, i, due=None):
        key = (kind, i)
        t = self.us()
        self.rows[key] = dict(kind=kind, id=i, due=t if due is None else due, submit=t)
        self.started[key] = asyncio.Event()
        self.queue.put_nowait(key)

    async def inject(self):
        for i in range(self.n):
            self.submit("read", i, 0)
        self.submit("git", 0, 0)
        for i, due in enumerate(self.arrivals[1:], 1):
            await asyncio.sleep(max(0, due - self.us()) / 1e6)
            self.submit("git", i, due)

    def command(self, kind, i):
        return [sys.executable, "-I", "-B", "-S", str(HERE / "worker.py"),
                str(self.root), kind, str(i)]

    def terminal(self, row):
        row["done"] = self.us()
        i = row["id"]
        if row["kind"] == "read":
            replay(self.files, i, self.expected)
            row.update(delay_ms=self.waits[i], ok=True)
            if self.arm == "fixed":
                self.rows["fix", i] = dict(kind="fix", id=i, submit=self.us(), due=row["done"])
                self.started["fix", i] = asyncio.Event()
            else:
                self.submit("fix", i, row["done"])
            return
        if row["kind"] == "fix":
            _, _, patch, report = self.expected[i % 2]
            require((self.files / f"{i}.patch").read_text() == patch and
                    json.loads((self.files / f"{i}.report").read_text()) == report,
                    "bad exported repair")
            row["export"] = i % 2
        row["ok"] = True
        self.completed += 1
        if self.completed == self.n + len(self.arrivals):
            self.finished.set_result(True)

    async def watch(self, key, task):
        await self.started[key].wait()
        row = self.rows[key]
        await self.daemon.events(task, row, self.us)
        if key[0] == "read":
            require("on" in row and "off" in row, "missed stream observations")
        self.terminal(row)

    async def post(self):
        while True:
            key = await self.queue.get()
            kind, i = key
            row = self.rows[key]
            row["send"] = self.us()
            task = await self.daemon.post(self.command(kind, i), self.waits[i] if kind == "read" else 0)
            row["ack"] = self.us()
            self.spawn(self.watch(key, task))

    async def delay(self, row):
        self.waiting += 1
        async with self.streams:
            self.waiting -= 1
            self.used += 1
            row["on"] = self.us()
            await asyncio.sleep(self.waits[row["id"]] / 1000)
            row["off"] = self.us()
            self.used -= 1

    async def resume(self, tree, row):
        await self.delay(row)
        async with self.compute:
            self.running += 1
            shutil.rmtree(tree)
            self.running -= 1
        self.terminal(row)

    async def stage(self, key):
        kind, i = key
        row = self.rows[key]
        row["send"] = row["ack"] = row["submit"]
        name = kind + str(i)
        tree, logs = self.trees / name, self.logs / name
        tree.mkdir()
        logs.mkdir()
        home = logs / "home"
        home.mkdir()
        code, out, err = await execute(self.command(kind, i), tree,
                                       dict(ENV, HOME=str(home)), self.launcher)
        (logs / "stdout.log").write_bytes(out)
        (logs / "stderr.log").write_bytes(err)
        require(code == 0, "command failed")
        if kind == "read":
            if self.arm == "async":
                self.spawn(self.resume(tree, row))
                return
            await self.delay(row)
        shutil.rmtree(tree)
        self.terminal(row)
        if kind == "read":
            await self.stage(("fix", i))

    async def worker(self):
        while True:
            key = await self.queue.get()
            async with self.compute:
                self.running += 1
                await self.stage(key)
                self.running -= 1

    async def sample(self):
        pids = [os.getpid()]
        if self.daemon:
            pids.append(self.daemon.process.pid)
        rss, next_check = 0, 0
        while True:
            if self.us() >= next_check:
                data = await asyncio.to_thread(subprocess.check_output,
                    ["ps", "-o", "rss=", "-p", ",".join(map(str, pids))], env=ENV)
                require(len(data.split()) == len(pids), "missing process")
                rss = sum(map(int, data.split()))
                require(rss < MEM_KIB and shutil.disk_usage(self.root).free > MIN_DISK,
                        "resource pressure")
                next_check = self.us() + 1_000_000
            if self.daemon:
                m = await self.daemon.metrics()
                require(m["tasks_failed"] == m["tasks_cancelled"] == 0, "daemon task error")
                counts = [m[k] for k in ("active_tasks", "queued_tasks", "cpu_slots_used",
                          "io_slots_used", "llm_streams_used", "llm_queue_waiters")]
                pending = self.queue.qsize()
            else:
                counts = [len(self.rows) - sum("done" in r for r in self.rows.values()),
                          self.queue.qsize(), self.running, self.running, self.used, self.waiting]
                pending = 0
            self.samples.append([self.us(), pending, *counts, rss])
            await asyncio.sleep(.2)

    async def run(self, binary):
        os.mkfifo(self.root / "events", 0o600)
        self.pipe = os.open(self.root / "events", os.O_RDWR | os.O_NONBLOCK)
        loop = asyncio.get_running_loop()
        loop.add_reader(self.pipe, self.entered)
        try:
            if self.daemon:
                await self.daemon.start(binary, self.root, dict(ENV, HOME=str(self.root)))
            self.origin = clock()
            self.spawn(self.inject())
            self.spawn(self.sample())
            if self.daemon:
                self.spawn(self.post())
            else:
                for _ in range(SLOTS):
                    self.spawn(self.worker())
            await asyncio.wait_for(self.finished, ARM_TIMEOUT)
            if self.daemon:
                final = await self.daemon.metrics()
                require(final["tasks_completed"] == len(self.rows) and
                        not any(final[k] for k in ("active_tasks", "cpu_slots_used",
                            "io_slots_used", "llm_streams_used", "llm_queue_waiters")), "daemon residual")
            else:
                require(self.running == self.used == self.waiting == 0, "pool residual")
            require(self.queue.empty() and len(self.rows) == 2*self.n + len(self.arrivals),
                    "incomplete batch")
            require(all("done" in r and "start" in r for r in self.rows.values()), "lost command")
        finally:
            running = list(self.tasks)
            for task in running:
                task.cancel()
            await asyncio.gather(*running, return_exceptions=True)
            loop.remove_reader(self.pipe)
            os.close(self.pipe)
            if self.daemon:
                await self.daemon.close()
        left = [p for p in self.trees.iterdir() if p.name != ".hocket-owners"]
        require(not left and len(list(self.files.iterdir())) == 4*self.n, "worktree or export mismatch")
        require(subprocess.run(["/usr/bin/git", "diff", "--quiet", "HEAD"], cwd=self.root / "fixture",
                               env=ENV).returncode == 0, "fixture changed")
        return dict(arm=self.arm, launcher=self.launcher, seed=self.seed, n=self.n,
                    commit=self.commit, keys=KEYS, rows=[[r.get(k) for k in KEYS] for r in self.rows.values()],
                    sample_keys=SAMPLE_KEYS, samples=self.samples, residual=len(left),
                    exports=2*self.n, failures=0, retries=0, leases_left=0)


def fingerprint():
    digest = hashlib.sha256()
    for path in ("run.py", "daemon.py", "worker.py", "protocol.py", "fixture/shipping.py",
                 "fixture/oversize.py", "fixture/regression.py"):
        digest.update((HERE / path).read_bytes())
    return digest.hexdigest()


async def isolated(args):
    with tempfile.TemporaryDirectory(prefix="repair-") as directory:
        root = Path(directory).resolve()
        run = Run(root, args.arm, args.launcher, args.n, args.seed)
        try:
            result = await run.run(args.binary)
        except BaseException:
            partial = dict(arm=args.arm, seed=args.seed, rows=list(run.rows.values()),
                           samples=run.samples)
            (args.output / "incomplete.json").write_text(json.dumps(partial))
            raise
        # Content-addressed by fixture case. All N copies checked before teardown.
        for i in (0, 1):
            for suffix in ("patch", "report"):
                name = f"{i}.{suffix}"
                data = (run.files / name).read_bytes()
                target = args.output / name
                if target.exists():
                    require(target.read_bytes() == data, "export differs between arms")
                else:
                    target.write_bytes(data)
    require(not root.exists(), "temporary root remains")
    result.update(removed=True, protocol=fingerprint())
    return result


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("output", type=Path)
    parser.add_argument("--full", action="store_true")
    parser.add_argument("--binary", type=Path, default=ROOT / "target/release/hocketd")
    parser.add_argument("--arm", choices=("fixed", "async", "hocket"), help=argparse.SUPPRESS)
    parser.add_argument("--launcher", help=argparse.SUPPRESS)
    parser.add_argument("--seed", type=int, help=argparse.SUPPRESS)
    parser.add_argument("--n", type=int, help=argparse.SUPPRESS)
    args = parser.parse_args()
    args.binary = args.binary.resolve()
    if args.arm:
        print(json.dumps(asyncio.run(isolated(args)), separators=(",", ":")))
        return
    import gzip
    require(args.binary.is_file(), "build hocketd in release mode first")
    require(resource.getrlimit(resource.RLIMIT_NOFILE)[0] >= (1200 if args.full else 128),
            "insufficient descriptor limit")
    args.output.mkdir(parents=True)
    signature = fingerprint()

    def one(arm, launcher, seed, n):
        require(fingerprint() == signature, "protocol changed")
        require(shutil.disk_usage(tempfile.gettempdir()).free > MIN_DISK, "disk pressure")
        print(f"starting {arm} {launcher} seed={seed} N={n}", flush=True)
        raw = subprocess.check_output([sys.executable, "-B", str(HERE / "run.py"),
            str(args.output), "--binary", str(args.binary), "--arm", arm,
            "--launcher", launcher, "--seed", str(seed), "--n", str(n)], env=ENV)
        data = json.loads(raw)
        require(data["protocol"] == signature, "protocol changed")
        path = args.output / f"{seed}-{arm}-{launcher}.json.gz"
        path.write_bytes(gzip.compress(raw, mtime=0))
        rows = [dict(zip(KEYS, r)) for r in data["rows"]]
        batch = max(r["done"] for r in rows)
        delays = [r["done"] - r["submit"] for r in rows if r["kind"] == "git" and r["id"]]
        print(f"completed batch={batch/1e6:.3f}s Git p95={rank(delays,95)/1e6:.4f}s", flush=True)
        return rank(delays, 95), batch

    n = 48 if args.full else 16
    scores = {"native": [], "thread": []}
    for seed, choices in [(101, ("native", "thread")), (102, ("thread", "native"))]:
        for name in choices:
            scores[name].append(one("async", name, seed, n))
    chosen = min(scores, key=lambda x: tuple(map(sum, zip(*scores[x]))))
    one("fixed", chosen, 103, n)
    one("hocket", "daemon", 103, n)
    for seed, order in enumerate(ORDER if args.full else ORDER[:1], 1):
        for arm in order:
            one(arm, "daemon" if arm == "hocket" else chosen, seed, 1024 if args.full else 16)


if __name__ == "__main__":
    main()
