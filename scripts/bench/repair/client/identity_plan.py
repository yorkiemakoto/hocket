"""Shared registration checks. No SDK or process imports."""
import hashlib
import re
from pathlib import Path

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[3]
RUNTIME = "951dd219bc64ea2e52caff4ff9a931ccc09cce4b"
BINARY = "0846dc308338e841b0f1a82ab775571b63522a5116e7343435319d0737a892af"
PROTOCOL = "a3b7edd64b1afc1c86c58fbb1e35cd6d28c434d5"
TREE = "e4476250d9d95c10cf7e961c61e787d788d3927a"
BLOCKS = ((1, "ABDC"), (2, "CDBA"), (3, "BCAD"), (41004, "DACB"))


def check(condition, message):
    if not condition:
        raise ValueError(message)


def schedule(mode):
    check(mode in ("full", "smoke", "fault"), "mode")
    blocks = BLOCKS if mode == "full" else ((0, "ABDC" if mode == "smoke" else "BDAC"),)
    n = 1024 if mode == "full" else 8
    return [dict(arm=arm, case=["g" if arm in "AC" else "d", n, seed, 4],
                 identity=arm in "CD") for seed, order in blocks for arm in order]


def digest_file(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()


def inputs():
    check((ROOT/"docs/repair-paired/build.txt").is_file(),
          "Historical inputs required. See scripts/bench/repair/README.md for the pinned export.")
    files = [HERE/p for p in ("IDENTITY.md", "identity.sh", "identity_run.py", "identity_plan.py",
                              "series.py", "measure.py", "verify.py", "pairing.py", "PAIRED.md")]
    files += [HERE.parent/p for p in ("protocol.py", "run.py", "daemon.py", "audit.py",
              "fair/trial.py", "fair/payload.py", "fixture/shipping.py", "fixture/oversize.py",
              "fixture/regression.py")]
    files += [ROOT/"sdk/python/examples/repair_executor.py", ROOT/"docs/repair-paired/build.txt",
              ROOT/"docs/deepseek-intervals.jsonl", ROOT/"sdk/python/pyproject.toml"]
    files += sorted((ROOT/"sdk/python/src/hocket").glob("*.py"))
    return {str(p.relative_to(ROOT)): digest_file(p) for p in files}


def environment(identity):
    return dict(tree=TREE, local=identity, effective=identity,
                strict=[0, 0] if identity else [128, 128],
                reflog="fixture" if identity else "empty", detached=True, clean=True)


def qualify(data, cell, installed, smoke=False):
    check(data["case"] == cell["case"] and data["arm"] == cell["arm"]
          and data["installed"] == installed and data["outcome"] == "complete"
          and data["fixture"] == environment(cell["identity"]), "cell identity")
    check(data["rows"] and data["removed"] is True, "cell cleanup")
    count = len(data["rows"])
    sdk = cell["case"][0] == "g"
    if sdk:
        logs = data["audit"]["fallbacks"]
        check(logs["unknown"] == 0 and 0 <= logs["head_reflog"] <= logs["create"],
              "unclassified fallback")
        for op in ("create", "remove"):
            permits = data["fallback_permits"][op]
            check(type(logs[op]) is int and logs[op] == len(permits) == len(set(permits))
                  and all(type(p) is int and 1 <= p <= count for p in permits), "fallback mapping")
        check(set(data["snapshots"]) == {str(i) for i in range(1, count+1)}, "observer coverage")
        if smoke:
            check(logs["create"] == (0 if cell["identity"] else count)
                  and logs["head_reflog"] == logs["create"], "unexpected smoke backend")
    else:
        check(not data["snapshots"] and data["fallback_permits"] is None and
              data["audit"]["git_add"] == data["audit"]["git_remove"] == count,
              "native checkout verification")


def fallback_permits(logs, local):
    """Only allowlisted fields from the pinned tracing implementation."""
    mapped = dict(create=[], remove=[])
    for raw in logs.splitlines():
        if b"primary worktree backend failed, using fallback" not in raw:
            continue
        clean = re.sub(rb"\x1b\[[0-9;]*m", b"", raw)
        for key, op in ((b"task", "create"), (b"path", "remove")):
            match = re.search(rb" "+key+rb"=([^\s]+)", clean)
            if match:
                # tracing formats task as a quoted debug string and path
                # with Display. Never guess at a malformed or partial token.
                token = match[1]
                if len(token) >= 2 and token[:1] == token[-1:] == b'"':
                    token = token[1:-1]
                permit = local.get(token if key == b"task" else token.rsplit(b"/", 1)[-1])
                if permit is not None:
                    mapped[op].append(permit)
                break
    return mapped


def healthy(guard):
    return (guard["free"] >= 10*1024**3 and guard["load"] <= 8 and guard["builds"] == 0
            and guard["top"] < 150 and guard["total"] < 600)
