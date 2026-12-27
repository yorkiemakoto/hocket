"""Batch scheduling is independent of the HTTP transport."""
import asyncio
import sys
import unittest
from pathlib import Path

if __name__ == "__main__":
    sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "src/hocket"))
    from batches import BatchQueue
else:
    from hocket import BatchQueue


class Batches(unittest.IsolatedAsyncioTestCase):
    async def test_turns_include_bulk_tails(self):
        queue = BatchQueue(1)
        queue.put_batch_nowait("one", iter(range(4)))
        queue.put_batch_nowait("one", [4, 5])
        queue.put_nowait("one", 6)
        queue.put_batch_nowait("one", [])
        for n, expected in enumerate([0, 4, 6, 1, 5, 2, 3]):
            self.assertEqual(queue.qsize(), 7 - n)
            permit = await queue.get()
            self.assertEqual(permit.item, expected)
            permit.release()
        self.assertTrue(queue.empty())

    async def test_source_share_and_cancellation(self):
        queue = BatchQueue(2)
        queue.put_batch_nowait("a", range(1024))
        queue.put_nowait("a", "later")
        queue.put_nowait("b", "other")
        first, other = await queue.get(), await queue.get()
        self.assertEqual((first.item, other.item), (0, "other"))
        with self.assertRaises(asyncio.TimeoutError):
            await asyncio.wait_for(queue.get(), 0.01)
        self.assertEqual(queue.qsize(), 1024)
        first.release()
        first.release()
        later = await queue.get()
        self.assertEqual(later.item, "later")
        with self.assertRaises(asyncio.TimeoutError):
            await asyncio.wait_for(queue.get(), 0.01)
        for permit in (other, later):
            permit.release()

    async def test_progress_with_followups_and_later_calls(self):
        queue = BatchQueue(1)
        queue.put_batch_nowait("one", range(100))
        queue.put_batch_nowait("one", range(100, 200), continuation=True)
        seen = []
        for _ in range(1000):
            if queue.empty():
                break
            ticket = await queue.get()
            seen.append(ticket.item)
            ticket.release()
            if len(seen) % 3 == 0:
                queue.put_nowait("one", -1)
        self.assertTrue(queue.empty())
        self.assertEqual([i for i in seen if 0 <= i < 100], list(range(100)))
        self.assertEqual([i for i in seen if i >= 100], list(range(100, 200)))

    async def test_atomic_input_failure(self):
        def raises():
            yield "first"
            raise ValueError("missing second item")

        queue = BatchQueue(1)
        with self.assertRaises(ValueError):
            queue.put_batch_nowait("one", raises())
        self.assertTrue(queue.empty())


if __name__ == "__main__":
    unittest.main()
