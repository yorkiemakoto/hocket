"""Experimental two-level sharing by observed progress, independent of task contents."""
from collections import deque

from admission import Admission, FairQueue


class CallQueue:
    """Share service across first turns and subsequent work, then across developers."""

    def __init__(self, window):
        self.groups = FairQueue(window)
        self.owners = [FairQueue(window), FairQueue(window)]
        self.pending = 0

    def _put(self, group, owner, items, follow):
        self.groups.put_nowait(group, group)
        self.owners[group].put_nowait(owner, (owner, items, follow), continuation=follow)

    def put_batch_nowait(self, source, items, *, continuation=False):
        batch = deque(items)
        if batch:
            self._put(int(continuation), source, batch, continuation)
            self.pending += len(batch)

    def put_nowait(self, source, item, *, continuation=False):
        self.put_batch_nowait(source, (item,), continuation=continuation)

    async def get(self):
        top = await self.groups.get()
        # The matching owner token is already present and this group's
        # capacity is at least the remaining global capacity.
        inner = await self.owners[top.item].get()
        owner, items, follow = inner.item
        self.pending -= 1
        item = items.popleft()
        if items:
            self._put(1, owner, items, follow)

        def release():
            inner.release()
            top.release()

        return Admission(item, release)

    def qsize(self):
        return self.pending

    def empty(self):
        return not self.pending
