"""Deterministic in-memory inputs for offline verifier tests, never observations."""
import gzip
import json
import tempfile
from pathlib import Path

import audit
import protocol


def fixtures(folder):
    for i in range(2):
        for ext, value in zip(("request", "answer", "patch", "report"), protocol.artifacts(i)):
            (folder/f"{i}.{ext}").write_text(value if isinstance(value, str) else json.dumps(value))


def stage(kind, i, due, t, owner, delay=None, arm="async"):
    r = dict(kind=kind, id=i, due=due, submit=due, dispatch=t, send=t, ack=t, slot=t+1,
             start=t+2, exit=t+3, done=t+8, release=t+8, source=owner, ok=True,
             cleanup=None if arm == "hocket" else t+7, export=i%2 if kind == "fix" else None)
    if kind == "read":
        r.update(on=t+5, off=t+6, delay_ms=delay)
        if arm == "fixed":
            r.update(release=t+20)
        else:
            r.update(suspend=t+4, release=t+4)
    return r


def pack(rows, keys):
    return [[r.get(k) for k in keys] for r in sorted(rows, key=lambda r: r["submit"])]


def replay(folder, fair=None):
    """Exercise both readers, including launch selection, crossover and FIFO anchors."""
    fixtures(folder)
    versions = {"base": "3.9", "modern": "3.12"}
    order = []

    def write(seed, arm, choice, anchor=False):
        n = 48 if seed >= 100 else 1024
        name = ("fifo-" if anchor else "") + f"{seed}-{arm}-{choice}"
        order.append(dict(name=name, start=0, end=0))
        launcher = choice.split("-")[-1]
        data = dict(arm=arm, launcher=launcher, seed=seed, n=n, commit=audit.FIXTURE,
                    protocol=audit.PROTOCOL, keys=audit.COLUMNS, sample_keys=audit.METRICS,
                    removed=True, exports=2*n, failures=0, retries=0, residual=0, leases_left=0,
                    samples=[[1, 0, 0, 0, 0, 0, 0, 0, 1]])
        if fair and not anchor:
            data.update(protocol=fair.SIGNATURE, keys=fair.FIELDS, python=versions[choice.split("-")[0]],
                        health=[[1, 0, 0, 0, 2**40]])
        rows = []
        owner = "b" if seed == 104 else "a"
        for i, delay in enumerate(protocol.trace(n, seed)):
            t = 10 + i*(20 if seed == 105 else 40000)
            rows.append(stage("read", i, 0, t, owner, delay, arm))
            rows.append(stage("fix", i, t+8, t+9, owner, arm=arm))
        for i, due in enumerate(protocol.probes(n)):
            kind = "digest" if seed in (104, 105) and i%2 else "git"
            rows.append(stage(kind, i, due, due+1000, "a" if seed in (104, 105) else "b", arm=arm))
        if not fair or anchor:
            for row in rows:
                row["send"] = row["ack"] = row["submit"]
        data["rows"] = pack(rows, data["keys"])
        (folder/f"{name}.json.gz").write_bytes(gzip.compress(json.dumps(data).encode(), 1))

    choices = (["base-thread", "base-native", "modern-thread", "modern-native"]
               if fair else ["native", "thread"])
    for choice in choices:
        write(101, "async", choice)
    for choice in reversed(choices):
        write(102, "async", choice)
    for seed, arms in [(103, ("fixed", "hocket")), (104, audit.ARMS),
                       (105, ("async", "hocket", "fixed")), *enumerate(protocol.ORDER, 1)]:
        if not fair and seed in (104, 105):
            continue
        for arm in arms:
            choice = ("base-daemon" if fair else "daemon") if arm == "hocket" else choices[0]
            if fair and seed == 2:
                write(seed, arm, choice, anchor=True)
            write(seed, arm, choice)
    if fair:
        meta = dict(protocol=fair.SIGNATURE, full=True, daemon="1"*64, versions=versions,
                    selected=choices[0], order=order)
        (folder/"series.json").write_text(json.dumps(meta))


def temporary(cls):
    tmp = tempfile.TemporaryDirectory()
    cls.addClassCleanup(tmp.cleanup)
    return Path(tmp.name)
