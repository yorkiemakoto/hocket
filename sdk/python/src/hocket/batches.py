"""Opt-in round robin between actual calls from the same producer."""
from __future__ import annotations

from collections import deque
from typing import Generic, Hashable, Iterable, TypeVar

if __package__:
    from .admission import Admission, FairQueue
else:  # Standalone stdlib-only use alongside admission.py
    from admission import Admission, FairQueue

T = TypeVar("T")


class BatchQueue(Generic[T]):
    """Preserve FairQueue source accounting and rotate through submissions.

    One turn consumes one item. A later submission joins the end of its
    source's ready batch ring. A large batch gets another turn after the
    other batches already waiting. Each batch keeps its own FIFO order.
    """

    def __init__(self, window: int) -> None:
        self._turns: FairQueue[tuple[Hashable, deque[T], bool]] = FairQueue(window)
        self._pending = 0

    def qsize(self) -> int:
        """Count all waiting items, including the unselected tails."""
        return self._pending

    def empty(self) -> bool:
        return self._pending == 0

    def put_batch_nowait(
        self, source: Hashable, items: Iterable[T], *, continuation: bool = False
    ) -> None:
        """Submit one finite batch. Materialization occurs before insertion."""
        batch = deque(items)
        if batch:
            self._turns.put_nowait(source, (source, batch, continuation), continuation=continuation)
            self._pending += len(batch)

    def put_nowait(self, source: Hashable, item: T, *, continuation: bool = False) -> None:
        """Submit one item as one call, using the same ring as larger calls."""
        self.put_batch_nowait(source, (item,), continuation=continuation)

    async def get(self) -> Admission[T]:
        permit = await self._turns.get()
        source, batch, continuation = permit.item
        item = batch.popleft()
        self._pending -= 1
        if batch:
            self._turns.put_nowait(source, permit.item, continuation=continuation)
        return Admission(item, permit.release)
