"""The additional scheduling policy is explicit and transport independent."""
import asyncio
import unittest

from hocket import CallQueue


class CallTests(unittest.IsolatedAsyncioTestCase):
    async def test_turns_rotate_across_sources_and_preserve_call_order(self):
        queue = CallQueue(1)
        for item in ("a1", "a2", "a3"):
            queue.put_nowait("a", item)
        queue.put_batch_nowait("b", ["b1"])
        queue.put_nowait("b", "b2")
        seen = []
        while not queue.empty():
            ticket = await queue.get()
            seen.append(ticket.item)
            ticket.release()
        self.assertEqual(seen, ["a1", "b1", "a2", "b2", "a3"])

    async def test_large_tails_ignore_payload_and_share_the_window(self):
        queue = CallQueue(2)
        values = [object() for _ in range(128)]
        queue.put_batch_nowait(0, iter(values))
        queue.put_batch_nowait(0, [])
        queue.put_nowait(0, "later")
        a, b = await queue.get(), await queue.get()
        self.assertEqual([a.item, b.item], [values[0], values[1]])
        with self.assertRaises(asyncio.TimeoutError):
            await asyncio.wait_for(queue.get(), .01)
        self.assertEqual(queue.qsize(), 127)
        # Charge the returning group first. The outstanding fresh turn
        # hasn't returned yet, so that group has lower charged service.
        b.release()
        b.release()
        c = await queue.get()
        self.assertEqual(c.item, "later")
        with self.assertRaises(asyncio.TimeoutError):
            await asyncio.wait_for(queue.get(), .01)
        a.release()
        c.release()
        for value in values[2:]:
            ticket = await queue.get()
            self.assertIs(ticket.item, value)
            ticket.release()
        self.assertTrue(queue.empty())

    async def test_progress_during_sustained_arrivals(self):
        queue = CallQueue(1)
        queue.put_batch_nowait("x", range(25))
        queue.put_batch_nowait("x", range(25, 50), continuation=True)
        seen = []
        for i in range(300):
            queue.put_nowait("y", -1)
            ticket = await queue.get()
            seen.append(ticket.item)
            await asyncio.sleep(.001)
            ticket.release()
            if len(set(seen)) == 51:
                break
        self.assertEqual([x for x in seen if 0 <= x < 25], list(range(25)))
        self.assertEqual([x for x in seen if x >= 25], list(range(25, 50)))
        self.assertIn(-1, seen)
        self.assertEqual(queue.qsize(), 50)

    async def test_atomic_failure(self):
        def broken():
            yield 0
            raise ValueError("incomplete")

        queue = CallQueue(2)
        with self.assertRaises(ValueError):
            queue.put_batch_nowait("caller", broken())
        self.assertTrue(queue.empty())
        with self.assertRaises(ValueError):
            CallQueue(0)
