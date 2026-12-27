"""Small loopback HTTP/1.1 client for the stock hocketd API. No credentials."""
import asyncio
import json
import re
import signal

from protocol import COMMAND_TIMEOUT, SLOTS, STREAMS, require


class Daemon:
    async def start(self, binary, root, env):
        self.process = await asyncio.create_subprocess_exec(
            str(binary), "--addr", "127.0.0.1:0", "--worktree-backend", "plain",
            "--worktrees-root", str(root / "trees"), "--outputs-root", str(root / "logs"),
            "--cpu-slots", str(SLOTS), "--io-slots", str(SLOTS),
            "--llm-provider", f"mock={STREAMS}", "--command-timeout-ms", str(COMMAND_TIMEOUT * 1000),
            cwd=root, env=dict(env, RUST_LOG="info", TOKIO_WORKER_THREADS="2"),
            stdout=asyncio.subprocess.PIPE, stderr=asyncio.subprocess.DEVNULL)
        line = await asyncio.wait_for(self.process.stdout.readline(), 10)
        self.port = int(re.search(rb"127\.0\.0\.1:(\d+)", line)[1])
        self.drain = asyncio.create_task(self.process.stdout.read())
        self.repo = str(root / "fixture")
        self.control = await self.open()

    async def open(self):
        return await asyncio.open_connection("127.0.0.1", self.port)

    async def close(self):
        if hasattr(self, "control"):
            self.control[1].close()
        if self.process.returncode is None:
            self.process.send_signal(signal.SIGTERM)
            try:
                await asyncio.wait_for(self.process.wait(), 15)
            except asyncio.TimeoutError:
                self.process.kill()
                await self.process.wait()
        if hasattr(self, "drain"):
            await self.drain
        require(self.process.returncode == 0, "daemon shutdown")

    async def headers(self, stream, path, body=None):
        reader, writer = stream
        data = json.dumps(body).encode() if body else b""
        method = "POST" if body else "GET"
        writer.write((f"{method} {path} HTTP/1.1\r\nHost: 127.0.0.1\r\n"
                      f"Content-Type: application/json\r\nContent-Length: {len(data)}\r\n\r\n"
                      ).encode() + data)
        await writer.drain()
        lines = (await reader.readuntil(b"\r\n\r\n")).lower().split(b"\r\n")
        require(lines[0].split()[1] == (b"202" if body else b"200"), "API response")
        return dict(line.split(b": ", 1) for line in lines[1:] if line)

    async def json(self, stream, path, body=None):
        headers = await self.headers(stream, path, body)
        return json.loads(await stream[0].readexactly(int(headers[b"content-length"])))

    async def post(self, argv, wait):
        require(all(re.fullmatch(r"[a-zA-Z0-9_./-]+", a) for a in argv), "use simple paths")
        return (await self.json(self.control, "/v1/tasks", dict(
            repo=self.repo, base_ref="HEAD", commands=[" ".join(argv)], llm_provider="mock",
            llm_wait_ms=wait, keep_worktree=False)))["id"]

    async def metrics(self):
        stream = await self.open()
        try:
            return await self.json(stream, "/metrics")
        finally:
            stream[1].close()

    async def events(self, task, row, clock):
        # Subscribe on command entry so waiting admissions do not each hold a socket.
        reader, writer = await self.open()
        try:
            await self.headers((reader, writer), f"/v1/tasks/{task}/events")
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
                        leases = status["leases"]
                        if leases["llm_streams"]:
                            require(not leases["cpu"] and not leases["io"], "compute during wait")
                            row.setdefault("on", clock())
                        elif "on" in row:
                            row.setdefault("off", clock())
                        state = status["state"]
                        require(state not in ("failed", "cancelled"), "daemon task failed")
                        if state == "completed":
                            return
        finally:
            writer.close()
