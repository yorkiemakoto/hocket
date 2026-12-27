"""Submit local commands through an installed Hocket SDK. See the SDK quickstart."""
import re
import time
from datetime import datetime
from typing import Callable

from hocket import Admission, AsyncHocketClient, TaskSpec


class RepairExecutor:
    """One producer-facing submitter with concurrent public SSE observers.

    The coordinator owns the input queue, output files and follow-up work.
    Release a start on observed suspension, but keep observing until terminal.
    """

    def __init__(self, client: AsyncHocketClient, clock_us: Callable[[], int]):
        self.client = client
        self.now = clock_us
        self.accepted: dict[tuple[str, int], str] = {}

    async def start(self, ticket: Admission[tuple[str, int]], spec: TaskSpec, row: dict) -> str:
        row["send"] = self.now()
        created = await self.client.create_task(spec)
        task_id = created["id"]
        row["ack"] = self.now()
        self.accepted[ticket.item] = task_id
        return task_id

    async def observe(self, ticket: Admission[tuple[str, int]], task_id: str, row: dict,
                      on_failure: Callable[[BaseException], None]) -> None:
        row["watch"] = self.now()
        row["events"] = 0
        failure = None
        async with self.client.stream_task_events(task_id) as events:
            row["headers"] = self.now()
            try:
                await self._consume(events, ticket, row)
            except BaseException as exc:
                # The coordinator must close admission before __aexit__ can
                # yield to a sender. Defer propagation to record a clean exit.
                on_failure(exc)
                failure = exc
            finally:
                row["close_attempt"] = self.now()
        row["closed"] = self.now()
        if failure is not None:
            raise failure

    async def _consume(self, events, ticket, row):
        async for snapshot in events:
            t = self.now()
            row.setdefault("first", t)
            row["events"] += 1
            status = snapshot["status"]
            leases = status["leases"]
            compute = leases["cpu"] or leases["io"]
            state = status["state"]
            if compute:
                row.setdefault("cleanup" if "suspend" in row else "slot", t)
            if state == "suspended_llm" and "suspend" not in row:
                if compute:
                    raise ValueError("compute held on suspension")
                row["suspend"] = row["release"] = t
                ticket.release()
            if leases["llm_streams"]:
                row.setdefault("on", t)
            elif "on" in row:
                row.setdefault("off", t)
            if state in ("completed", "cancelled", "failed"):
                row["terminal"] = t
                row["state"] = state
                stamp = datetime.fromisoformat(status["updated_at"]).timestamp()
                row["notice_us"] = time.time_ns() // 1000 - round(stamp * 1e6)
                row["clear"] = not compute and not leases["llm_streams"]
                if state != "completed" or status["error"] or not row["clear"]:
                    # Keep only known categories. Raw errors may include local paths.
                    detail = (status["error"] or "").lower()
                    hints = ("worktree error", "io error", "command error", "timed out",
                             "primary failed", "fallback failed", "worktree add",
                             "worktree remove", "could not locate", "could not open",
                             "no such file", "already exists", "file exists",
                             "permission denied", "too many open files", "locked",
                             "not a directory", "not empty", "not a git repository",
                             "cannot lock", "resource temporarily unavailable")
                    row["reason"] = [h for h in hints if h in detail] or ["unknown"]
                    raise ValueError("unsuccessful terminal state")
                return
        raise ValueError("missing terminal state")

    async def read_back(self, key: tuple[str, int]) -> None:
        task_id = self.accepted[key]
        result = await self.client.get_task(task_id)
        stdout = await self.client.get_task_log(task_id)
        # Even a silent payload has one command section in the public log.
        command, = result["spec"]["commands"]
        header = rf"=== command: {re.escape(command)} \| exit: 0 \| timed_out: false \| duration_ms: [0-9]+ ===\n"
        if result["status"]["state"] != "completed" or not re.fullmatch(header, stdout):
            raise ValueError("unexpected result or stdout")
