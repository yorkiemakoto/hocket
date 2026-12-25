#!/usr/bin/env python3
"""Measure CPython on WASI, run in process by the wasmtime bindings.

new sandbox : deserialize the precompiled .cwasm, instantiate it, run
              python -c "print(1 + 1)" to completion
agent run   : ten commands, one fresh instance each, because a WASI command
              module has no interpreter to keep between commands

Prints key=value lines. Every *_samples_ms value is a comma separated list of
milliseconds, so the caller applies its own percentiles.
"""

from __future__ import annotations

import argparse
import os
import statistics
import tempfile
import time
from importlib.metadata import version
from pathlib import Path

import wasmtime


def emit(**fields: object) -> None:
    for key, value in fields.items():
        print(f"{key}={value}", flush=True)


def emit_samples(key: str, values: list[float]) -> None:
    emit(**{key: ",".join(f"{value:.4f}" for value in values)})


def precompile(engine: wasmtime.Engine, wasm: Path) -> Path:
    """Compile python.wasm once and keep the .cwasm next to it."""
    cwasm = wasm.with_suffix(".cwasm")
    if cwasm.exists() and cwasm.stat().st_mtime >= wasm.stat().st_mtime:
        return cwasm
    module = wasmtime.Module.from_file(engine, str(wasm))
    cwasm.write_bytes(bytes(module.serialize()))
    return cwasm


class Sandbox:
    """One module instance per command, which is all a WASI command module offers."""

    def __init__(self, root: Path) -> None:
        self.root = root
        self.engine = wasmtime.Engine()
        self.cwasm = precompile(self.engine, root / "python.wasm")
        self.linker = wasmtime.Linker(self.engine)
        self.linker.define_wasi()

    def run(self, code: str, stdout: str) -> None:
        module = wasmtime.Module.deserialize_file(self.engine, str(self.cwasm))
        store = wasmtime.Store(self.engine)
        wasi = wasmtime.WasiConfig()
        wasi.argv = ["python.wasm", "-c", code]
        wasi.env = [("PYTHONHOME", "/")]
        wasi.preopen_dir(str(self.root), "/")
        wasi.stdout_file = stdout
        store.set_wasi(wasi)
        instance = self.linker.instantiate(store, module)
        instance.exports(store)["_start"](store)

    def timed(self, code: str, stdout: str) -> tuple[float, float]:
        """One sandbox as (new sandbox plus one command, teardown), in milliseconds.

        Teardown is timed on its own: dropping a 17 MB module instance is real
        work, but it belongs to the sandbox that just finished, not to the next
        one, and Monty's own agent-run row does not count it either.
        """
        start = time.perf_counter()
        module = wasmtime.Module.deserialize_file(self.engine, str(self.cwasm))
        store = wasmtime.Store(self.engine)
        wasi = wasmtime.WasiConfig()
        wasi.argv = ["python.wasm", "-c", code]
        wasi.env = [("PYTHONHOME", "/")]
        wasi.preopen_dir(str(self.root), "/")
        wasi.stdout_file = stdout
        store.set_wasi(wasi)
        instance = self.linker.instantiate(store, module)
        instance.exports(store)["_start"](store)
        ran = time.perf_counter()
        del instance, store, module, wasi
        torn = time.perf_counter()
        return (ran - start) * 1000.0, (torn - ran) * 1000.0

    def phases(self, code: str, stdout: str) -> tuple[float, float, float]:
        start = time.perf_counter()
        module = wasmtime.Module.deserialize_file(self.engine, str(self.cwasm))
        loaded = time.perf_counter()
        store = wasmtime.Store(self.engine)
        wasi = wasmtime.WasiConfig()
        wasi.argv = ["python.wasm", "-c", code]
        wasi.env = [("PYTHONHOME", "/")]
        wasi.preopen_dir(str(self.root), "/")
        wasi.stdout_file = stdout
        store.set_wasi(wasi)
        instance = self.linker.instantiate(store, module)
        instantiated = time.perf_counter()
        instance.exports(store)["_start"](store)
        finished = time.perf_counter()
        return (
            (loaded - start) * 1000.0,
            (instantiated - loaded) * 1000.0,
            (finished - instantiated) * 1000.0,
        )


def capture(sandbox: Sandbox, code: str) -> str:
    with tempfile.TemporaryDirectory() as dir:
        out = Path(dir) / "stdout"
        sandbox.run(code, str(out))
        return out.read_text()


def measure(args: argparse.Namespace) -> None:
    root = Path(args.wasm).parent
    sandbox = Sandbox(root)

    guest_version = capture(sandbox, "import platform; print(platform.python_version())").strip()
    if capture(sandbox, "print(1 + 1)").strip() != "2":
        raise RuntimeError("the guest did not evaluate 1 + 1 to 2")

    deserialize_ms, instantiate_ms, run_ms = sandbox.phases("print(1 + 1)", os.devnull)

    new_sandbox: list[float] = []
    teardown: list[float] = []
    for _ in range(args.samples):
        ran, torn = sandbox.timed("print(1 + 1)", os.devnull)
        new_sandbox.append(ran)
        teardown.append(torn)

    agent_run: list[float] = []
    for _ in range(args.rounds):
        total = 0.0
        for index in range(10):
            ran, _ = sandbox.timed(f"print({index} + 1)", os.devnull)
            total += ran
        agent_run.append(total)

    emit(
        status="ok",
        tool="WASI / wasmtime",
        version=f"wasmtime {version('wasmtime')}, CPython {guest_version} on WASI",
    )
    emit_samples("new_sandbox_samples_ms", new_sandbox)
    emit_samples("agent_run_samples_ms", agent_run)
    emit_samples("teardown_samples_ms", teardown)
    emit(
        phases_detail=(
            f"deserialize {deserialize_ms:.1f} ms, instantiate {instantiate_ms:.1f} ms, "
            f"run {run_ms:.1f} ms, teardown {statistics.median(teardown):.1f} ms (not counted)"
        ),
        waiting_detail="no persistent state: one instance per command",
    )


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--wasm", required=True)
    parser.add_argument("--samples", type=int, default=10)
    parser.add_argument("--rounds", type=int, default=3)
    args = parser.parse_args()

    try:
        measure(args)
    except Exception as exc:  # the caller degrades the row, it does not fail
        emit(status="unavailable", reason=f"{type(exc).__name__}: {exc}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
