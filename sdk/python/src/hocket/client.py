"""Hocket's task endpoints and server-sent events."""

import re
from collections.abc import AsyncIterator
from contextlib import aclosing, asynccontextmanager
from types import TracebackType
from typing import Self, cast
from urllib.parse import quote

import httpx
from httpx_sse import ServerSentEvent, aconnect_sse

from .models import (
    CreateTaskResponse,
    LogStream,
    MergedWorkspace,
    ProblemDetails,
    TaskListResponse,
    TaskResource,
    TaskSpec,
    TaskState,
    Workspace,
    WorkspaceTask,
)


class HocketError(Exception):
    """An unsuccessful HTTP response, including the daemon's problem details."""

    def __init__(self, response: httpx.Response) -> None:
        self.response = response
        self.status_code = response.status_code
        self.problem: ProblemDetails | None = None
        try:
            body = response.json()
        except ValueError:
            body = None
        if isinstance(body, dict):
            self.problem = cast(ProblemDetails, body)
        detail = self.problem.get("detail") if self.problem else None
        super().__init__(f"HTTP {self.status_code}: {detail or response.text}")


class EventStreamError(Exception):
    """The daemon sent an invalid task event or ended before a terminal state."""


async def _check_response(response: httpx.Response) -> None:
    if not response.is_success:
        # Response hooks run before HTTPX reads the body, including on SSE requests.
        await response.aread()
        raise HocketError(response)


def _segment(value: str) -> str:
    if value in ("", ".", ".."):
        raise ValueError("Expected a non-empty path segment other than '.' or '..'")
    return quote(value, safe="")


async def _snapshots(
    events: AsyncIterator[ServerSentEvent], task_id: str
) -> AsyncIterator[TaskResource]:
    async for event in events:
        if event.event != "task":
            continue
        try:
            task: TaskResource = event.json()
            state = task["status"]["state"]
            if task["id"] != task_id or not isinstance(state, str):
                raise ValueError("Unexpected task id or state")
        except (KeyError, TypeError, ValueError) as exc:
            raise EventStreamError(f"Invalid task event for {task_id}") from exc
        terminal = state in ("completed", "failed", "cancelled")
        yield task
        if terminal:
            return
    raise EventStreamError(f"Stream ended before a terminal state for {task_id}")


class AsyncHocketClient:
    """A reusable client for one daemon. Use as an async context manager."""

    def __init__(
        self,
        base_url: str = "http://127.0.0.1:8787",
        *,
        timeout: float | None = 30.0,
        bearer_token: str | None = None,
        transport: httpx.AsyncBaseTransport | None = None,
    ) -> None:
        if bearer_token is not None and (
            len(bearer_token) > 4096 or not re.fullmatch(r"[A-Za-z0-9._~+/-]+=*", bearer_token)
        ):
            raise ValueError("Expected one bearer token")
        self._http = httpx.AsyncClient(
            headers={"Authorization": f"Bearer {bearer_token}"} if bearer_token else None,
            base_url=base_url,
            timeout=timeout,
            trust_env=False,
            transport=transport,
            event_hooks={"response": [_check_response]},
        )

    async def __aenter__(self) -> Self:
        await self._http.__aenter__()
        return self

    async def __aexit__(
        self,
        exc_type: type[BaseException] | None,
        exc: BaseException | None,
        tb: TracebackType | None,
    ) -> None:
        await self._http.__aexit__(exc_type, exc, tb)

    async def aclose(self) -> None:
        """Close the connection pool when managing the lifetime manually."""
        await self._http.aclose()

    async def create_task(
        self, spec: TaskSpec, *, idempotency_key: str | None = None
    ) -> CreateTaskResponse:
        """Submit once. Use the same key and spec for an explicit retry."""
        headers = {}
        if idempotency_key is not None:
            headers["Idempotency-Key"] = idempotency_key
        response = await self._http.post("/v1/tasks", json=spec, headers=headers)
        return cast(CreateTaskResponse, response.json())

    async def create_workspace(self, repo: str, base_ref: str = "HEAD") -> Workspace:
        """Import one committed Git tree on the daemon's host."""
        response = await self._http.post(
            "/v1/workspaces", json={"repo": repo, "base_ref": base_ref}
        )
        return cast(Workspace, response.json())

    async def fork_workspace(self, workspace_id: str, revision: str) -> Workspace:
        """Start independent history at a retained revision. Each call creates a new workspace."""
        response = await self._http.post(
            f"/v1/workspaces/{_segment(workspace_id)}/fork", json={"revision": revision}
        )
        return cast(Workspace, response.json())

    async def merge_workspace(
        self,
        workspace_id: str,
        revision: str,
        *,
        onto_id: str,
        onto_revision: str,
        base_revision: str | None = None,
    ) -> MergedWorkspace:
        """Create a separate workspace or raise HocketError (409 on conflict).

        The common ancestor defaults to the source import. To merge only
        changes since a fork, pass the initial revision of the source fork.
        """
        spec = {
            "revision": revision,
            "onto_id": onto_id,
            "onto_revision": onto_revision,
        }
        if base_revision is not None:
            spec["base_revision"] = base_revision
        response = await self._http.post(
            f"/v1/workspaces/{_segment(workspace_id)}/merge", json=spec
        )
        return cast(MergedWorkspace, response.json())

    async def get_workspace(self, workspace_id: str) -> Workspace:
        response = await self._http.get(f"/v1/workspaces/{_segment(workspace_id)}")
        return cast(Workspace, response.json())

    async def create_workspace_task(
        self,
        workspace_id: str,
        spec: WorkspaceTask,
        *,
        idempotency_key: str | None = None,
    ) -> CreateTaskResponse:
        """Run on a pinned revision. Pass save=True to publish on success."""
        headers = {}
        if idempotency_key is not None:
            headers["Idempotency-Key"] = idempotency_key
        response = await self._http.post(
            f"/v1/workspaces/{_segment(workspace_id)}/tasks", json=spec, headers=headers
        )
        return cast(CreateTaskResponse, response.json())

    async def get_workspace_diff(self, workspace_id: str, revision: str) -> str:
        path = f"/v1/workspaces/{_segment(workspace_id)}/revisions/{_segment(revision)}/diff"
        return (await self._http.get(path)).text

    async def delete_workspace(self, workspace_id: str) -> None:
        await self._http.delete(f"/v1/workspaces/{_segment(workspace_id)}")

    async def list_tasks(
        self,
        *,
        state: TaskState | None = None,
        limit: int | None = None,
        cursor: str | None = None,
    ) -> TaskListResponse:
        """Read one page, optionally continuing from a previous next_cursor."""
        params: dict[str, str | int] = {}
        if state is not None:
            params["state"] = state
        if limit is not None:
            params["limit"] = limit
        if cursor is not None:
            params["cursor"] = cursor
        response = await self._http.get("/v1/tasks", params=params)
        return cast(TaskListResponse, response.json())

    async def get_task(self, task_id: str) -> TaskResource:
        response = await self._http.get(f"/v1/tasks/{_segment(task_id)}")
        return cast(TaskResource, response.json())

    async def cancel_task(self, task_id: str) -> TaskResource:
        response = await self._http.post(f"/v1/tasks/{_segment(task_id)}/cancel")
        return cast(TaskResource, response.json())

    async def get_task_log(self, task_id: str, stream: LogStream = "stdout") -> str:
        path = f"/v1/tasks/{_segment(task_id)}/logs/{_segment(stream)}"
        return (await self._http.get(path)).text

    @asynccontextmanager
    async def stream_task_events(
        self, task_id: str
    ) -> AsyncIterator[AsyncIterator[TaskResource]]:
        """Open a stream of snapshots through the first terminal task event."""
        path = f"/v1/tasks/{_segment(task_id)}/events"
        async with aconnect_sse(self._http, "GET", path) as source:
            source.response.encoding = "utf-8-sig"
            async with aclosing(source.aiter_sse()) as events:
                yield _snapshots(events, task_id)
