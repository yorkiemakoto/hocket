"""Optional admission for overlapping calls from busy producers."""
from __future__ import annotations

from collections import OrderedDict, deque
from typing import Generic, Hashable, Iterable, TypeVar

from .admission import Admission, FairQueue

T = TypeVar("T")


class CallQueue(Generic[T]):
    """Share measured service between first turns and work already started.

    Each fresh call, including every bulk submission, gets one first turn.
    Rotate first turns across producers. Share later turns and continuations
    by permit time per producer, alternating batch tails and continuations.
    Producers must use stable keys and preserve their real call boundaries.
    """

    def __init__(self, window: int) -> None:
        self._service: FairQueue[bool] = FairQueue(window)
        self._first: OrderedDict[Hashable, deque[deque[T]]] = OrderedDict()
        self._started: FairQueue[tuple[Hashable, deque[T], bool]] = FairQueue(window)
        self._pending = 0

    def empty(self) -> bool:
        return self._pending == 0

    def qsize(self) -> int:
        return self._pending

    def _resume(self, source: Hashable, batch: deque[T], continuation: bool) -> None:
        self._started.put_nowait(source, (source, batch, continuation), continuation=continuation)
        self._service.put_nowait(True, True)

    def put_batch_nowait(
        self, source: Hashable, items: Iterable[T], *, continuation: bool = False
    ) -> None:
        """Insert a finite call atomically. Follow-ups have already had a turn."""
        batch = deque(items)
        if not batch:
            return
        if continuation:
            self._resume(source, batch, True)
        else:
            self._first.setdefault(source, deque()).append(batch)
            self._service.put_nowait(False, False)
        self._pending += len(batch)

    def put_nowait(self, source: Hashable, item: T, *, continuation: bool = False) -> None:
        self.put_batch_nowait(source, (item,), continuation=continuation)

    async def get(self) -> Admission[T]:
        """Return the next item with an idempotent permit."""
        group = await self._service.get()
        if group.item:
            # There is a matching token. Every active inner permit also
            # holds a global one, so an inner slot is immediately available.
            inner = await self._started.get()
            source, batch, continuation = inner.item
        else:
            inner = None
            source, calls = self._first.popitem(last=False)
            batch, continuation = calls.popleft(), False
            if calls:
                self._first[source] = calls
        item = batch.popleft()
        if batch:
            self._resume(source, batch, continuation)
        self._pending -= 1

        def release() -> None:
            if inner is not None:
                inner.release()
            group.release()

        return Admission(item, release)
