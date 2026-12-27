"""One fresh process per cell. No task API except the installed SDK."""
import asyncio
import contextlib
import hashlib
import json
import os
import re
import shlex
import shutil
import signal
import subprocess
import sys
import tempfile
import time
from importlib import metadata
from pathlib import Path

import hocket

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[3]
EXAMPLES = ROOT/"sdk/python/examples"
sys.path[:0] = [str(EXAMPLES), str(HERE.parent/"fair")]
from repair_executor import RepairExecutor
from trial import Trial
from protocol import require
from run import ENV, clock
import run

# Reuse only the frozen payload, fixture, clocks and local asyncio worker.
# Trial also imports an old standalone queue. Replace it before any admission.
STAGES = ("kind id source due submit receipt permit dispatch send ack watch headers "
          "first slot start exit suspend on off cleanup terminal closed done release "
          "delay_ms events notice_us state clear export ok close_attempt").split()
SAMPLES = "us load free driver_kib daemon_kib waiting live completed".split()
WATCH = {8: 60, 128: 120, 1024: 300}


def installed():
    path = Path(hocket.__file__).resolve().parent
    dist = metadata.distribution("hocket-sdk")
    require(sys.prefix != sys.base_prefix and path.is_relative_to(Path(sys.prefix).resolve())
            and path == Path(dist.locate_file("hocket")).resolve(), "install the SDK in a venv")
    files = {}
    for src in sorted((ROOT/"sdk/python/src/hocket").glob("*.py")):
        raw = (path/src.name).read_bytes()
        require(raw == src.read_bytes(), "wheel and SDK source differ")
        files[src.name] = hashlib.sha256(raw).hexdigest()
    packages = ("hocket-sdk", "httpx", "httpx-sse", "httpcore", "anyio", "h11",
                "certifi", "idna", "typing-extensions")
    return dict(files=files, versions={name: metadata.version(name) for name in packages})


def replay(folder, i, expected):
    """Validate every input, including tasks outside the two exported examples."""
    request, answer, _, _ = expected[i%2]
    raw = (folder/f"{i}.request").read_bytes()
    require(len(raw) <= 1024, "oversize request")
    actual = json.loads(raw)
    require(actual == request and all(type(v) is int for v in actual["failure"]),
            "request or failing test mismatch")
    (folder/f"{i}.answer").write_text(answer)


def schedule(n):
    if n == 8:
        times = [40000*i for i in range(13)]
    else:
        horizon = 34000000 if n == 1024 else 8000000
        times = [100000*i for i in range(41)]+list(range(4250000, horizon+1, 250000))
    result = [(t, "git", i) for i, t in enumerate(times)]
    result += [(t+(20000 if n == 8 else 50000), "digest", i)
               for i, t in enumerate(times[4::4])]
    return sorted(result)


def fallback_counts(logs):
    counts = dict(create=0, remove=0, unknown=0, head_reflog=0)
    for line in logs.splitlines():
        if b"primary worktree backend failed, using fallback" in line:
            clean = re.sub(rb"\x1b\[[0-9;]*m", b"", line)
            key = "create" if b" task=" in clean else "remove" if b" path=" in clean else "unknown"
            counts[key] += 1
            if b"Could not initialize the linked worktree HEAD and its reflog" in clean:
                counts["head_reflog"] += 1
    return counts


@contextlib.asynccontextmanager
async def server(root, binary, path, audit):
    if path in ("A", "D"):
        yield None, None
        return
    args = [str(binary), "--addr", "127.0.0.1:0", "--cpu-slots", "2", "--io-slots", "2",
            "--llm-provider", "mock=16", "--command-timeout-ms", "10000",
            "--worktrees-root", str(root/"trees"), "--outputs-root", str(root/"logs")]
    if path == "P":
        args += ["--worktree-backend", "plain"]
    process = await asyncio.create_subprocess_exec(*args, cwd=root,
        env=dict(ENV, HOME=str(root), RUST_LOG="info", TOKIO_WORKER_THREADS="2"),
        stdout=asyncio.subprocess.PIPE, stderr=asyncio.subprocess.DEVNULL)
    output = None
    try:
        line = await asyncio.wait_for(process.stdout.readline(), 10)
        port = int(re.search(rb"127\.0\.0\.1:(\d+)", line)[1])
        output = asyncio.create_task(process.stdout.read())
        async with hocket.AsyncHocketClient(f"http://127.0.0.1:{port}") as client:
            yield process, client
    finally:
        if process.returncode is None:
            process.send_signal(signal.SIGTERM)
            try:
                await asyncio.wait_for(process.wait(), 15)
            except TimeoutError:
                process.kill()
                await process.wait()
                raise
        if output is not None:
            # The reviewed auto backend warns once per create/remove fallback.
            # Never persist raw tracing output (paths, task IDs and errors).
            logs = await output
            audit["fallbacks"] = fallback_counts(logs)
        require(process.returncode == 0, "daemon shutdown")


class Cell(Trial):
    def __init__(self, root, case, payload):
        path, n, seed, width = case
        super().__init__(root, "async", "native", n, seed or 81000, payload)
        self.path, self.seed, self.width = path, seed, width
        self.arrivals = schedule(n)
        self.queue = (hocket.BatchQueue if path.isupper() else hocket.CallQueue)(2)
        self.limit = asyncio.BoundedSemaphore(32)
        self.posting = False
        self.issued = self.live = self.peak_live = 0
        self.executor = self.process = None
        self.audit = {}

    # Separate the synchronous stop decision from failure propagation. An
    # observer can still be closing its SSE context when another task runs.
    failure = None
    halt = None

    def stopped(self):
        return self.failure is not None or self.finished.done()

    def stop(self, exc):
        if not self.stopped():
            self.failure = exc
            self.halt = dict(us=self.us(), issued=self.issued,
                             sent=sum("send" in r for r in self.rows.values()),
                             error=type(exc).__name__)

    def spawn(self, coro, *, observer=None):
        # The frozen Run.spawn propagates errors only in a task callback.
        # Close the gate inline, even on a sample, injection or resume error.
        async def guarded():
            try:
                await coro
            except BaseException as exc:
                self.stop(exc)
                raise

        def done(task):
            self.tasks.discard(task)
            if task.cancelled():
                # A task cancelled before its first poll never ran its finally.
                coro.close()
                error = asyncio.CancelledError()
            else:
                error = task.exception()
            if error is not None:
                self.stop(error)
                if not self.finished.done():
                    self.finished.set_exception(self.failure)
            if observer is not None and observer[1].get("_active"):
                self.retire(*observer)

        task = asyncio.create_task(guarded())
        self.tasks.add(task)
        task.add_done_callback(done)

    def retire(self, ticket, row):
        # live counts client-owned slots, never the number of remote tasks.
        # The queue's release is idempotent, including after suspension.
        if ticket is not None:
            row.setdefault("release", self.us())
            ticket.release()
        if row.pop("_active", False):
            self.live -= 1
            self.limit.release()

    def receipt(self, kind, i, due, owner):
        key = kind, i
        self.rows[key] = dict(kind=kind, id=i, source=owner, due=due, submit=self.us(),
                              receipt=len(self.rows)+1)
        self.exits[key] = asyncio.Event()
        return key

    def owner(self, index):
        return (index+self.seed) % self.width

    async def inject(self):
        # Include every bulk item in the clock, even while copying a call.
        # The merged-source control changes only the mapping of the four
        # original calls. Do not coalesce the calls or reorder the inputs.
        calls = 4 if self.width == 1 else self.width
        chunk = self.n//calls
        for j in range(calls):
            owner = self.owner(j)
            keys = [self.receipt("read", i, 0, owner) for i in range(j*chunk, (j+1)*chunk)]
            self.queue.put_batch_nowait(owner, keys)
        for due, kind, i in self.arrivals:
            if due:
                await asyncio.sleep(max(0, due-self.us())/1e6)
            if self.stopped():
                return
            source = self.owner(i)
            self.queue.put_nowait(source, self.receipt(kind, i, due, source))

    def terminal(self, row):
        kind, i = row["kind"], row["id"]
        if kind == "read":
            replay(self.files, i, self.expected)
            row["delay_ms"] = self.waits[i]
        elif kind == "fix":
            _, _, patch, report = self.expected[i%2]
            actual = json.loads((self.files/f"{i}.report").read_bytes())
            require((self.files/f"{i}.patch").read_text() == patch and actual == report and
                    all(type(actual[k]) is int for k in ("passed", "failed")), "export")
            row["export"] = i%2
        row.update(ok=True, done=self.us())
        self.retire(None, row)
        if self.stopped():
            return
        if kind == "read":
            owner = row["source"]
            key = self.receipt("fix", i, row["done"], owner)
            self.queue.put_nowait(owner, key, continuation=True)
        else:
            self.completed += 1
            if self.completed == self.n + len(self.arrivals):
                self.finished.set_result(True)

    async def observe(self, ticket, task_id, row):
        try:
            await self.executor.observe(ticket, task_id, row, self.stop)
            await self.exits[ticket.item].wait()
            self.terminal(row)
        except BaseException as exc:
            self.stop(exc)
            raise
        finally:
            self.retire(ticket, row)

    async def worker(self):
        # Run provides two local workers. Only one serial sender feeds the SDK.
        if self.executor:
            if self.posting:
                return
            self.posting = True
        while not self.stopped():
            await self.limit.acquire()
            ticket = row = None
            handed_off = False
            try:
                if self.stopped():
                    return
                ticket = await self.queue.get()
                if self.stopped():
                    return
                self.issued += 1
                self.live += 1
                self.peak_live = max(self.peak_live, self.live)
                row = self.rows[ticket.item]
                row.update(permit=self.issued, dispatch=self.us(), _active=True)
                if self.executor:
                    kind, i = ticket.item
                    spec = dict(repo=str(self.root/"fixture"), base_ref="HEAD",
                                commands=[shlex.join(self.command(kind, i))], llm_provider="mock",
                                llm_wait_ms=self.waits[i] if kind == "read" else 0, keep_worktree=False)
                    # No yield from this check to recording send and invoking create_task.
                    if self.stopped():
                        return
                    task_id = await self.executor.start(ticket, spec, row)
                    if self.stopped():
                        return  # The in-flight request was acknowledged. Keep that fact.
                    self.spawn(self.observe(ticket, task_id, row), observer=(ticket, row))
                    handed_off = True
                else:
                    row["send"] = row["ack"] = row["dispatch"]
                    async with self.compute:
                        if self.stopped():
                            return
                        self.running += 1
                        try:
                            await self.stage(ticket.item)
                        finally:
                            self.running -= 1
                    if "suspend" in row:
                        row["release"] = self.us()
                        ticket.release()
                        handed_off = True  # Local resume owns the live slot.
            except BaseException as exc:
                self.stop(exc)
                raise
            finally:
                if row is None:
                    if ticket is not None:
                        ticket.release()
                    self.limit.release()
                elif not handed_off:
                    self.retire(ticket, row)

    async def sample(self):
        ids = [os.getpid()] + ([self.process.pid] if self.process else [])
        high = 0
        while True:
            rss = await asyncio.to_thread(subprocess.check_output,
                ["ps", "-o", "pid=,rss=", "-p", ",".join(map(str, ids))], env=ENV)
            sizes = dict(tuple(map(int, line.split())) for line in rss.splitlines())
            load, free = os.getloadavg()[0], shutil.disk_usage(self.root).free
            high = high+1 if load > 18 else 0
            self.samples.append([self.us(), load, free, sizes[ids[0]],
                                 sizes[ids[1]] if self.process else 0, self.queue.qsize(),
                                 self.live, self.completed])
            require(high < 30 and free > 8*1024**3 and sum(sizes.values()) < 512*1024,
                    "host guard")
            await asyncio.sleep(1)

    async def measure(self, binary, output):
        run.ARM_TIMEOUT = WATCH[self.n]
        async with server(self.root, binary, self.path.upper(), self.audit) as (process, client):
            self.process = process
            if client:
                self.executor = RepairExecutor(client, self.us)
            try:
                await super().run(binary)
            finally:
                # Run has joined its children. Also account for local resumes
                # cancelled while suspended or before their first poll.
                if self.live:
                    for row in self.rows.values():
                        self.retire(None, row)
                self.audit["live_after_join"] = self.live
                if self.halt is not None:
                    self.audit["halt"] = self.halt
            require(self.live == 0 and self.issued == len(self.rows), "missing commands")
            self.audit["trees_clear"] = True  # Run.run checked task directories.
            if client:
                require(len(set(self.executor.accepted.values())) == len(self.rows), "duplicate task")
                await self.executor.read_back(("fix", 0))
                self.audit["read_back"] = True
            status = subprocess.check_output(["/usr/bin/git", "status", "--porcelain"],
                                             cwd=self.root/"fixture", env=ENV)
            require(not status, "fixture modified")
            self.audit["clean_source"] = True
            self.audit["registrations_clear"] = not any(
                (self.root/"fixture/.git/worktrees").glob("*"))
            require(self.audit["registrations_clear"], "worktree registration left behind")
            self.audit["owners_clear"] = not any((self.trees/".hocket-owners").glob("*"))
            require(self.audit["owners_clear"], "ownership record left behind")
            for i in (0, 1):
                for ext in ("request", "answer", "report", "patch"):
                    name = f"{i}.{ext}"
                    material = (self.files/name).read_bytes()
                    if (output/name).exists():
                        require(material == (output/name).read_bytes(), "different artifacts")
                    else:
                        (output/name).write_bytes(material)
            self.audit["checked_us"] = self.us()
        self.audit["shutdown_us"] = self.us()


class GitCell(Cell):
    """Native asyncio with a fresh detached Git CLI checkout per command."""

    def __init__(self, *args):
        super().__init__(*args)
        # Each cell owns one private fixture. Only Git registry mutations
        # share this gate. Never hold it over a payload, wait or verification.
        self.registry = asyncio.Lock()
        self.active = {}
        self.audit["operations"] = []

    @contextlib.contextmanager
    def operation(self, row, op, ready=None):
        if self.stopped():
            raise asyncio.CancelledError()
        journal = self.audit["operations"]
        seq = len(journal)+1
        event = dict(seq=seq, permit=row["permit"], kind=row["kind"], id=row["id"],
                     op=op, ready=ready, begin=self.us(), peers=list(self.active),
                     code=None, error=None)
        journal.append(event)
        self.active[seq] = op
        try:
            yield event
        except BaseException as error:
            event["error"] = type(error).__name__
            # Record a snapshot and close admission before unlocking the
            # fixture, returning a permit or waking another worker.
            event["failed_us"] = self.us()
            event["at_failure"] = [i for i in self.active if i != seq]
            self.stop(error)
            raise
        finally:
            event["end"] = self.us()
            del self.active[seq]

    async def worktree(self, row, op, *args):
        ready = self.us()
        async with self.registry:
            with self.operation(row, op, ready) as event:
                code, _, err = await run.execute(
                    ["/usr/bin/git", "worktree", op, *args], self.root/"fixture",
                    dict(ENV, HOME=str(self.root)), self.launcher)
                event["code"] = code
                if code != 0:
                    detail = err.lower()
                    hints = ("commondir", "cannot lock", "locked", "already exists",
                             "not a working tree", "not a git repository", "permission denied",
                             "no such file", "not empty", "not a directory", "no space left")
                    event["git"] = [h for h in hints if h.encode() in detail] or ["other"]
                    raise ValueError("worktree "+op)
                key = "git_"+op
                self.audit[key] = self.audit.get(key, 0)+1

    async def remove(self, tree, row):
        row["cleanup"] = self.us()
        await self.worktree(row, "remove", "--force", "--", str(tree))
        with self.operation(row, "result"):
            self.terminal(row)

    async def resume(self, tree, row):
        await self.delay(row)
        async with self.compute:
            self.running += 1
            try:
                await self.remove(tree, row)
            finally:
                self.running -= 1

    async def stage(self, key):
        kind, i = key
        row = self.rows[key]
        row["slot"] = self.us()
        tree, logs = self.trees/(kind+str(i)), self.logs/(kind+str(i))
        await self.worktree(row, "add", "--detach", "--quiet", "--", str(tree), "HEAD")
        with self.operation(row, "setup"):
            require((tree/".git").is_file(), "missing linked worktree")
            home = logs/"home"
            home.mkdir(parents=True)
        with self.operation(row, "command") as event:
            code, out, err = await run.execute(
                self.command(kind, i), tree, dict(ENV, HOME=str(home)), self.launcher)
            event["code"] = code
            require(code == 0, "command failed")
        with self.operation(row, "output"):
            (logs/"stdout.log").write_bytes(out)
            (logs/"stderr.log").write_bytes(err)
            await self.exits[key].wait()
        if kind == "read":
            row["suspend"] = self.us()
            self.spawn(self.resume(tree, row))
        else:
            await self.remove(tree, row)


async def child(case, output, binary, payload):
    root = cell = None
    result = dict(case=case, commit=None, keys=STAGES, rows=[], installed=installed(),
                  audit={}, removed=None, outcome="complete")
    try:
        with tempfile.TemporaryDirectory(prefix="hocket-sdk-") as tmp:
            root = Path(tmp).resolve()
            factory = GitCell if case[0].upper() == "D" else Cell
            cell = factory(root, case, payload)
            try:
                await cell.measure(binary, output)
            except (Exception, asyncio.CancelledError) as error:
                result["outcome"] = "host-stop" if str(error) == "host guard" else type(error).__name__
    except Exception as error:
        # No task can have been sent until the constructor returns. Keep a
        # cleanup exception separate from a preceding command failure.
        phase = "setup" if cell is None else "cleanup"
        result[phase+"_error"] = type(error).__name__
        if result["outcome"] == "complete":
            result["outcome"] = phase+"-error"
    if root is not None:
        result["removed"] = not root.exists()
    if cell is not None:
        if cell.process is not None:
            cell.audit["daemon_exit"] = cell.process.returncode
            cell.audit["unconfirmed_closes"] = sum(
                "headers" in r and "closed" not in r for r in cell.rows.values())
        result.update(commit=cell.commit, rows=[[r.get(k) for k in STAGES] for r in cell.rows.values()],
                      samples=cell.samples, sample_keys=SAMPLES, peak_live=cell.peak_live,
                      audit=cell.audit)
        if result["outcome"] != "complete":
            result["diagnostics"] = {str(r["receipt"]): r["reason"] for r in cell.rows.values()
                                     if "reason" in r}
        if hasattr(cell, "origin") and result["removed"]:
            result["removed_us"] = cell.us()
    return result


if __name__ == "__main__":
    case = json.loads(sys.argv[1])
    print(json.dumps(asyncio.run(child(case, Path(sys.argv[2]), Path(sys.argv[3]), sys.argv[4])),
                     separators=(",", ":")))
