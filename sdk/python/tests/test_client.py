"""Deterministic fragmentation, failure and lifetime tests."""

import asyncio
import unittest
from collections.abc import AsyncIterator

import httpx

from hocket import AsyncHocketClient, EventStreamError, HocketError, TaskSpec

RUNNING = b'event: task\ndata: {"id":"a","status":{"state":"running"}}\n\n'


class Stream(httpx.AsyncByteStream):
    def __init__(self, *chunks: bytes, hang: bool = False) -> None:
        self.chunks = chunks
        self.hang = hang
        self.waiting = asyncio.Event()
        self.closed = False

    async def __aiter__(self) -> AsyncIterator[bytes]:
        for chunk in self.chunks:
            yield chunk
        if self.hang:
            self.waiting.set()
            await asyncio.Future[None]()

    async def aclose(self) -> None:
        self.closed = True


def streaming_client(stream: Stream) -> AsyncHocketClient:
    def handler(request: httpx.Request) -> httpx.Response:
        assert request.headers["accept"] == "text/event-stream"
        return httpx.Response(
            200, headers={"Content-Type": "text/event-stream"}, stream=stream
        )

    return AsyncHocketClient(transport=httpx.MockTransport(handler))


class StreamTests(unittest.IsolatedAsyncioTestCase):
    async def test_bearer_covers_requests_and_events(self) -> None:
        def handler(request: httpx.Request) -> httpx.Response:
            self.assertEqual(request.headers["authorization"], "Bearer test-only")
            if request.url.path.endswith("/events"):
                self.assertEqual(request.headers["accept"], "text/event-stream")
                return httpx.Response(
                    200, headers={"Content-Type": "text/event-stream"}, stream=Stream(RUNNING)
                )
            return httpx.Response(200, json={"id": "a"})

        async with AsyncHocketClient(
            bearer_token="test-only", transport=httpx.MockTransport(handler)
        ) as client:
            self.assertEqual((await client.get_task("a"))["id"], "a")
            async with client.stream_task_events("a") as events:
                self.assertEqual((await anext(events))["id"], "a")
        with self.assertRaises(ValueError):
            AsyncHocketClient(bearer_token="")


    async def test_fragmented_stream_stops_at_terminal_without_eof(self) -> None:
        data = (
            '\ufeffevent: task\r\ndata: {"id":"a",\r\n'
            'data: "status":{"state":"running","error":"检查\u2028中"}}\r\n\r\n'
            ": keep-alive\n\nevent: other\ndata: ignore\n\n"
            'event: task\ndata: {"id":"a","status":{"state":"completed"}}\n\n'
        ).encode()
        stream = Stream(*(bytes([byte]) for byte in data), hang=True)
        async with asyncio.timeout(3), streaming_client(stream) as client:
            async with client.stream_task_events("a") as events:
                tasks = [task async for task in events]
            self.assertEqual(
                [t["status"]["state"] for t in tasks], ["running", "completed"]
            )
            self.assertEqual(tasks[0]["status"]["error"], "检查\u2028中")
            self.assertTrue(stream.closed)

    async def test_break_releases_response_before_client_exit(self) -> None:
        stream = Stream(RUNNING, hang=True)
        async with asyncio.timeout(3), streaming_client(stream) as client:
            async with client.stream_task_events("a") as events:
                async for _ in events:
                    break
            self.assertTrue(stream.closed)

    async def test_cancel_pending_read(self) -> None:
        stream = Stream(RUNNING, hang=True)
        async with asyncio.timeout(3), streaming_client(stream) as client:

            async def consume() -> None:
                async with client.stream_task_events("a") as events:
                    async for _ in events:
                        pass

            reader = asyncio.create_task(consume())
            await stream.waiting.wait()
            reader.cancel()
            with self.assertRaises(asyncio.CancelledError):
                await reader
            self.assertTrue(stream.closed)

    async def test_truncated_or_malformed_event_raises_and_closes(self) -> None:
        for data in (
            RUNNING,
            b"event: task\ndata: {}\n\n",
            b"event: task\ndata: {\n\n",
        ):
            with self.subTest(data=data):
                stream = Stream(data)
                async with streaming_client(stream) as client:
                    with self.assertRaises(EventStreamError):
                        async with client.stream_task_events("a") as events:
                            async for _ in events:
                                pass
                    self.assertTrue(stream.closed)


class RequestTests(unittest.IsolatedAsyncioTestCase):
    async def test_no_retry_after_uncertain_submission(self) -> None:
        requests = []

        def handler(request: httpx.Request) -> httpx.Response:
            requests.append(request)
            raise httpx.ReadTimeout("timed out after submission")

        spec: TaskSpec = {
            "repo": "/repo",
            "base_ref": "HEAD",
            "commands": [],
            "llm_provider": "mock",
            "llm_wait_ms": 0,
            "keep_worktree": False,
        }
        async with AsyncHocketClient(transport=httpx.MockTransport(handler)) as client:
            with self.assertRaises(httpx.ReadTimeout):
                await client.create_task(spec)
        self.assertEqual(len(requests), 1)
        self.assertNotIn("idempotency-key", requests[0].headers)

    async def test_non_json_error_keeps_response_and_opaque_query(self) -> None:
        def handler(request: httpx.Request) -> httpx.Response:
            self.assertEqual(request.url.path, "/daemon/v1/tasks")
            self.assertEqual(request.url.params["cursor"], "abc+/&=")
            return httpx.Response(502, text="offline")

        async with AsyncHocketClient(
            "http://example.test/daemon/", transport=httpx.MockTransport(handler)
        ) as client:
            with self.assertRaises(HocketError) as error:
                await client.list_tasks(cursor="abc+/&=")
        self.assertEqual(error.exception.status_code, 502)
        self.assertIsNone(error.exception.problem)
        self.assertEqual(error.exception.response.text, "offline")
