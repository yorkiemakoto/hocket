"""The admission primitive has no HTTP dependency. Also run directly offline."""
import asyncio
import sys
import unittest
from pathlib import Path
from unittest.mock import patch

if __name__ == "__main__":
    sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "src/hocket"))
    from admission import FairQueue
else:
    from hocket import FairQueue


class AdmissionTests(unittest.IsolatedAsyncioTestCase):
    async def test_fifo_and_reentry(self):
        q = FairQueue(1)
        for i in range(4):
            q.put_nowait("source", i)
        for i in range(2):
            q.put_nowait("source", i + 10, continuation=True)
        actual = []
        while not q.empty():
            ticket = await q.get()
            actual.append(ticket.item)
            ticket.release()
        self.assertEqual(actual, [0, 10, 1, 11, 2, 3])

    async def test_two_busy_sources_and_window(self):
        for a, b in (("blue", "red"), ("red", "blue")):
            q = FairQueue(2)
            for _ in range(1024):
                q.put_nowait(a, object())
            item = object()
            q.put_nowait(b, item)
            first, second = await q.get(), await q.get()
            self.assertIs(second.item, item)
            self.assertEqual(q.qsize(), 1023)
            with self.assertRaises(asyncio.TimeoutError):
                await asyncio.wait_for(q.get(), 0.01)
            second.release()
            second.release()
            resumed = await q.get()
            with self.assertRaises(asyncio.TimeoutError):
                await asyncio.wait_for(q.get(), 0.01)
            first.release()
            resumed.release()

    async def test_continuous_load_charges_elapsed_service(self):
        now = 0
        q = FairQueue(1)
        q.put_nowait(1, 1)
        q.put_nowait(2, 2)
        jobs = {1: 0, 2: 0}
        cost = {1: 10, 2: 1}
        with patch(FairQueue.__module__ + ".monotonic_ns", side_effect=lambda: now):
            for _ in range(1100):
                permit = await q.get()
                item = permit.item
                jobs[item] += 1
                q.put_nowait(item, item)
                now += cost[item]
                permit.release()
                self.assertLessEqual(abs(jobs[1]*10 - jobs[2]), 10)
        self.assertEqual(jobs, {1: 100, 2: 1000})

    async def test_cancel_waiting_consumer_and_reuse(self):
        with self.assertRaises(ValueError):
            FairQueue(0)
        q = FairQueue(1)
        waiting = asyncio.create_task(q.get())
        await asyncio.sleep(0)
        q.put_nowait("source", 7)
        waiting.cancel()
        with self.assertRaises(asyncio.CancelledError):
            await waiting
        ticket = await q.get()
        self.assertEqual(ticket.item, 7)
        ticket.release()
        self.assertTrue(q.empty())


if __name__ == "__main__":
    unittest.main()
