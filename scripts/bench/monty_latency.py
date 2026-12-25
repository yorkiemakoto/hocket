#!/usr/bin/env python3
"""Measure OSS Monty (pydantic-monty) the way Monty's own comparison page does.

new sandbox, pool already open : pool.checkout() + feed_run("1 + 1")
new sandbox, pool idle 1 s     : the same, after one second of idleness
new sandbox, new pool          : Monty() + checkout() + feed_run("1 + 1")
agent run                      : ten feed_run calls against a session that exists
suspend + resume               : session.dump() + load_session() on a fresh session

Prints key=value lines. Every *_samples_ms value is a comma separated list of
milliseconds, so the caller applies its own percentiles.
"""

from __future__ import annotations

import argparse
import statistics
import subprocess
import time

SNIPPETS = [f"{index} + 1" for index in range(10)]


def emit(**fields: object) -> None:
    for key, value in fields.items():
        print(f"{key}={value}", flush=True)


def emit_samples(key: str, values: list[float]) -> None:
    emit(**{key: ",".join(f"{value:.4f}" for value in values)})


def worker_rss_kib(pid: int | None) -> int | None:
    if not pid:
        return None
    try:
        done = subprocess.run(
            ["ps", "-o", "rss=", "-p", str(pid)],
            capture_output=True,
            text=True,
            timeout=10,
            check=False,
        )
    except Exception:
        return None
    text = done.stdout.strip()
    return int(text) if text.isdigit() else None


def measure(args: argparse.Namespace) -> None:
    from importlib.metadata import version

    from pydantic_monty import Monty

    back_to_back: list[float] = []
    idle: list[float] = []
    new_pool: list[float] = []
    agent_run: list[float] = []
    suspend: list[float] = []
    dump_ms: list[float] = []
    restore_ms: list[float] = []
    state_bytes = 0
    restore_ok = True
    rss_kib: int | None = None

    with Monty() as pool:
        # A pool that already exists, checked out back to back.
        with pool.checkout() as session:
            session.feed_run("1 + 1")
        for _ in range(args.samples):
            start = time.perf_counter()
            with pool.checkout() as session:
                session.feed_run("1 + 1")
            back_to_back.append((time.perf_counter() - start) * 1000.0)

        # An idle pool: the next checkout pays for whatever the pool recycles.
        for _ in range(args.idle_samples):
            time.sleep(1.0)
            start = time.perf_counter()
            with pool.checkout() as session:
                session.feed_run("1 + 1")
            idle.append((time.perf_counter() - start) * 1000.0)

        # Ten commands against a session that already exists.
        with pool.checkout() as session:
            session.feed_run("1 + 1")
            for _ in range(args.rounds):
                start = time.perf_counter()
                for code in SNIPPETS:
                    session.feed_run(code)
                agent_run.append((time.perf_counter() - start) * 1000.0)

        # Suspend and resume: dump a live session, restore it into a fresh one.
        with pool.checkout() as source:
            source.feed_run("x = 41")
            # One untimed cycle: the first restore pays for a worker that has
            # only just been checked out.
            with pool.checkout() as warm:
                warm.load_session(source.dump())
            for _ in range(args.rounds):
                with pool.checkout() as target:
                    start = time.perf_counter()
                    state = source.dump()
                    dumped = time.perf_counter()
                    target.load_session(state)
                    restored = time.perf_counter()
                    dump_ms.append((dumped - start) * 1000.0)
                    restore_ms.append((restored - dumped) * 1000.0)
                    suspend.append((restored - start) * 1000.0)
                    state_bytes = len(state)
                    if target.feed_run("x + 1") != 42:
                        restore_ok = False

        # What one idle worker costs.
        with pool.checkout() as session:
            session.feed_run("1 + 1")
            pid = session.worker_pid
            rss_kib = worker_rss_kib(pid() if callable(pid) else pid)

    # A pool that does not exist yet, plus its first sandbox.
    for _ in range(args.pool_samples):
        start = time.perf_counter()
        with Monty() as pool:
            with pool.checkout() as session:
                session.feed_run("1 + 1")
            elapsed = time.perf_counter() - start
        new_pool.append(elapsed * 1000.0)

    emit(status="ok", tool="OSS Monty", version=version("pydantic-monty"))
    emit_samples("new_sandbox_samples_ms", back_to_back)
    emit_samples("idle_sandbox_samples_ms", idle)
    emit_samples("new_pool_samples_ms", new_pool)
    emit_samples("agent_run_samples_ms", agent_run)
    emit_samples("suspend_samples_ms", suspend)
    detail = (
        f"{statistics.median(dump_ms):.2f} ms dump + "
        f"{statistics.median(restore_ms):.2f} ms restore, {state_bytes} B state"
    )
    if not restore_ok:
        detail += " (restored session did not answer correctly)"
    emit(suspend_detail=detail)
    if rss_kib is None:
        emit(waiting_detail="one worker process")
    else:
        emit(waiting_detail=f"one worker process, {rss_kib / 1024.0:.1f} MiB resident")


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--samples", type=int, default=16)
    parser.add_argument("--idle-samples", type=int, default=3)
    parser.add_argument("--pool-samples", type=int, default=5)
    parser.add_argument("--rounds", type=int, default=3)
    args = parser.parse_args()

    try:
        measure(args)
    except Exception as exc:  # the caller degrades the row, it does not fail
        emit(status="unavailable", reason=f"{type(exc).__name__}: {exc}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
