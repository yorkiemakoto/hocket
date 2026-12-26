"""Typed dictionaries matching Hocket's /v1 JSON objects."""

from typing import Literal, NotRequired, TypedDict

TaskState = Literal[
    "admitted",
    "provisioning",
    "running",
    "suspended_llm",
    "suspended_tool",
    "completed",
    "failed",
    "cancelled",
]
LogStream = Literal["stdout", "stderr", "llm"]


class TaskSpec(TypedDict):
    repo: str
    base_ref: str
    commands: list[str]
    llm_provider: str
    llm_wait_ms: int
    keep_worktree: bool


class LeaseSummary(TypedDict):
    cpu: bool
    io: bool
    llm_streams: list[str]


class TaskStatus(TypedDict):
    state: TaskState
    leases: LeaseSummary
    created_at: str
    updated_at: str
    error: str | None


class TaskResource(TypedDict):
    id: str
    spec: TaskSpec
    status: TaskStatus


class CreateTaskResponse(TypedDict):
    id: str
    state: TaskState


class TaskListResponse(TypedDict):
    items: list[TaskResource]
    next_cursor: str | None


class ProblemDetails(TypedDict):
    type: str
    title: str
    status: int
    detail: str
    instance: NotRequired[str]
    code: NotRequired[str]
