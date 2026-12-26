"""Cooperative, single-event-loop admission in front of any executor."""
from __future__ import annotations

import asyncio
from collections import deque
from dataclasses import dataclass, field
from time import monotonic_ns
from typing import Callable, Generic, Hashable, TypeVar

T = TypeVar("T")


@dataclass
class _Source(Generic[T]):
    service: int
    active: int = 0
    resume: bool = False
    fresh: deque[T] = field(default_factory=deque)
    continuations: deque[T] = field(default_factory=deque)

    def ready(self) -> bool:
        return bool(self.fresh or self.continuations)

    def pop(self) -> T:
        resumed = bool(self.continuations and (self.resume or not self.fresh))
        self.resume = not resumed
        return (self.continuations if resumed else self.fresh).popleft()


class Admission(Generic[T]):
    """An application-owned submission permit. Release on suspension or completion."""

    def __init__(self, item: T, release: Callable[[], None]) -> None:
        self.item = item
        self._release = release
        self._released = False

    def release(self) -> None:
        """Return the permit once. Safe to repeat in a finally block."""
        if not self._released:
            self._released = True
            self._release()


class FairQueue(Generic[T]):
    """Share a bounded admission window between stable producer identities.

    Choose the runnable source with the least charged permit time. Break ties
    by outstanding permits then rotation order. Alternate FIFO lanes within
    each source when both are ready. No task metadata or estimates required.
    """

    def __init__(self, window: int) -> None:
        if window < 1:
            raise ValueError("window must be positive")
        self._free = window
        self._sources: dict[Hashable, _Source[T]] = {}
        self._changed = asyncio.Event()
        self._pending = 0

    def qsize(self) -> int:
        """Number waiting for a permit, excluding work already handed out."""
        return self._pending

    def empty(self) -> bool:
        return not self._pending

    def put_nowait(self, source: Hashable, item: T, *, continuation: bool = False) -> None:
        """Enqueue an opaque item. Use the same source for its follow-ups."""
        if source not in self._sources:
            floor = min((s.service for s in self._sources.values()), default=0)
            self._sources[source] = _Source(floor)
        state = self._sources[source]
        (state.continuations if continuation else state.fresh).append(item)
        self._pending += 1
        self._changed.set()

    async def get(self) -> Admission[T]:
        """Wait for work and room. Cancellation while waiting consumes neither."""
        while not self._pending or not self._free:
            self._changed.clear()
            await self._changed.wait()
        key, state = min(
            ((k, s) for k, s in self._sources.items() if s.ready()),
            key=lambda pair: (pair[1].service, pair[1].active),
        )
        # Move to the back for equal service and occupancy.
        del self._sources[key]
        self._sources[key] = state
        item = state.pop()
        state.active += 1
        self._free -= 1
        self._pending -= 1
        start = monotonic_ns()

        def release() -> None:
            state.service += max(1, monotonic_ns() - start)
            state.active -= 1
            if not state.active and not state.ready():
                del self._sources[key]
            self._free += 1
            self._changed.set()

        return Admission(item, release)
