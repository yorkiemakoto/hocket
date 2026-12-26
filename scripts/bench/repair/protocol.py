"""Frozen replay data, arrival trace and public fixture contract."""
import difflib
import hashlib
import json
import math
from pathlib import Path

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[2]
DATA = ROOT / "docs/deepseek-intervals.jsonl"
DIGEST = "f3110d6b09478bfb724840d7ceb555f03f544069e127832396138bd0611df6d3"
ORDER = [("fixed", "async", "hocket"), ("async", "hocket", "fixed"),
         ("hocket", "fixed", "async")]
COMMAND_TIMEOUT = 10
ARM_TIMEOUT = 600
SLOTS = 2
STREAMS = 16
MEM_KIB = 512 * 1024
MIN_DISK = 4 * 1024 ** 3
SAMPLE_KEYS = "us pending active queued cpu io streams stream_queue rss_kib".split()
# Columns in a stage row. t=0 is the common open-loop burst.
KEYS = "kind id due submit send ack start done on off delay_ms export ok".split()


def require(ok, why):
    if not ok:
        raise ValueError(why)


def trace(n, seed):
    raw = DATA.read_bytes()
    require(hashlib.sha256(raw).hexdigest() == DIGEST, "replay source changed")
    waits = []
    for arm in map(json.loads, raw.splitlines()):
        if arm["n"] == 1024 and arm["arm"] == "release":
            fields = arm["fields"]
            for call in arm["calls"]:
                us = call[fields.index("eof_us")] - call[fields.index("flushed_us")]
                require(0 < us < 2_000_000, "invalid source interval")
                waits.append((us + 500) // 1000)
    require(len(waits) == 3072, "missing intervals")
    # One stable permutation. Non-overlapping validation slices, separate warm seeds.
    offset = (seed - 1) * n if seed <= 3 else 0
    key = "repair-v1" if seed <= 3 else f"warm-{seed}"
    order = sorted(range(len(waits)), key=lambda i: hashlib.sha256(f"{key}/{i}".encode()).digest())
    return [waits[i] for i in order[offset:offset + n]]


def probes(n):
    if n == 1024:
        return [0] + [i * 100_000 for i in range(1, 41)] + [
            4_000_000 + i * 250_000 for i in range(1, 121)]
    return [0] + [i * 40_000 for i in range(1, 21)]


def rank(values, p):
    return sorted(values)[math.ceil(len(values) * p / 100) - 1]


def artifacts(i):
    name, failure, before, after, token = [
        ("shipping", [5000, 0, 499], " > ", " >= ", "inclusive"),
        ("oversize", [2000, 0, 300], " >= ", " > ", "strict"),
    ][i % 2]
    path = name + ".py"
    code = (HERE / "fixture" / path).read_text()
    request = {"source": code, "failure": failure,
               "instruction": "Fix the fee boundary. Choose strict or inclusive."}
    patch = "".join(difflib.unified_diff(code.splitlines(True),
                    code.replace(before, after).splitlines(True), "a/" + path, "b/" + path))
    return (request, json.dumps({"rule": token}, separators=(",", ":")), patch,
            {"module": name, "passed": 3, "failed": 0})


def replay(folder, i, expected):
    request, answer, _, _ = expected[i % 2]
    data = (folder / f"{i}.request").read_bytes()
    require(len(data) <= 1024 and json.loads(data) == request, "request or failing test mismatch")
    (folder / f"{i}.answer").write_text(answer)
