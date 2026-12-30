"""Run a sealed three-arm comparison locally. No model traffic without --live."""

import argparse
import contextlib
from decimal import Decimal
import json
import os
from pathlib import Path
import shutil
import subprocess as sp
import sys
import tempfile
import time

from prepare import HERE, check, sha

REPO = HERE.parents[2]
BUNDLE = REPO / "plugins/dsh"
DAEMON = """
import { startDaemon } from './sdk/web/example/daemon.mjs';
const daemon = await startDaemon({workspaces:true});
console.log(new URL(daemon.url).port);
try { for await (const x of process.stdin) break; } finally { await daemon.close(); }
"""


def dump(path, obj):
    with path.open("x") as f:
        json.dump(obj, f, indent=2)
        f.write("\n")


def env(root):
    return dict(
        PATH=os.environ["PATH"],
        HOME=str(root / "home"),
        TMPDIR=str(root / "tmp"),
        GIT_CONFIG_NOSYSTEM="1",
        DSH_HOME=str(root / "profile"),
        DSH_TELEMETRY_DISABLED="1",
    )


def profiles(root, live):
    native = root / "profile/profiles/native"
    if not native.exists():
        native.mkdir(parents=True)
        dump(
            native / "package.json",
            {
                "name": "dsh-profile-native",
                "private": True,
                "dependencies": {},
                "dsh": {"profile": {"bundles": ["@deepseek-ai/dsh-base"]}},
            },
        )
        (native / "cordis.patch.yml").write_text("[]\n")
    if not (native.parent / "trial").exists():
        sp.run(
            ["dsh", "plugin", "--profile", "trial", "add", BUNDLE],
            env=env(root),
            cwd=root,
            check=True,
        )
    configs = [
        sp.check_output(
            ["dsh", "--profile", profile, "--dump-config"], cwd=root, env=env(root)
        )
        for profile in ("native", "trial")
    ]
    assert b"hocket" not in configs[0].lower()
    assert (
        configs[1]
        == configs[0] + b"# == dsh-hocket\n- id: hocket\n  name: dsh-hocket\n"
    )
    for name in ("driver", "balance"):
        patch = []
        if live:
            # The installed DSH provider reads its normal credential store; no copied keys.
            patch.append(
                {
                    "id": "credentials",
                    "config": {
                        "watch": False,
                        "path": str(Path.home() / ".dsh/.credentials.yaml"),
                    },
                }
            )
        patch.append({"insert": [{"id": name, "name": str(HERE / (name + ".mjs"))}]})
        (root / (name + ".yml")).write_text(json.dumps(patch))
    return [sha(c) for c in configs]


def balance(root):
    run = sp.run(
        ["dsh", "--profile", "native", "--patch", root / "balance.yml"],
        cwd=root,
        env=env(root),
        capture_output=True,
        timeout=25,
    )
    for line in run.stdout.splitlines():
        if line.startswith(b"CNY "):
            return Decimal(line[4:].decode())
    return None


@contextlib.contextmanager
def daemon(root):
    binary = os.environ.get("HOCKETD_BIN", str(REPO / "target/debug/hocketd"))
    with (root / "daemon.log").open("a") as log, sp.Popen(
        ["node", "--input-type=module", "-e", DAEMON],
        cwd=REPO,
        env=dict(env(root), HOCKETD_BIN=binary),
        stdin=sp.PIPE,
        stdout=sp.PIPE,
        stderr=log,
        text=True,
    ) as server:
        try:
            port = server.stdout.readline().strip()
            assert port.isdigit()
            yield port
        finally:
            server.stdin.close()
            assert server.wait(timeout=30) == 0


def git(path, *args):
    return sp.check_output(
        [
            "git",
            "-c",
            "user.name=Hocket Test",
            "-c",
            "user.email=bench@localhost",
            "-c",
            "core.hooksPath=/dev/null",
            "-c",
            "commit.gpgSign=false",
            *args,
        ],
        cwd=path,
        env={
            "PATH": os.environ["PATH"],
            "GIT_CONFIG_GLOBAL": "/dev/null",
            "GIT_CONFIG_NOSYSTEM": "1",
        },
    )


def audit(root, case, patch, applied=None):
    n = case["pr"]
    with tempfile.TemporaryDirectory(dir=root / "tmp") as tmp:
        copy = shutil.copytree(root / "src" / n, Path(tmp) / "audit")
        sp.run(
            ["git", "apply", "--whitespace=nowarn", "-"],
            input=patch,
            cwd=copy,
            check=True,
        )
        if applied:
            for f in case["targets"]:
                assert (copy / f).read_bytes() == (applied / f).read_bytes()
        return check(root, n, copy)


def cell(root, case, mode, port, live):
    n = case["pr"]
    key = n + "-" + mode
    dest = root / ("logs" if live else "fixtures")
    wd = root / ("run" if live else "dry") / n / mode
    assert not list(
        dest.glob(key + ".*")
    ), "A started cell must never be silently resampled"
    dump(dest / (key + ".started"), {"start": time.time()})
    t0 = time.monotonic()
    shutil.copytree(root / "src" / n, wd)
    git(wd, "init", "-q", "--template=")
    git(wd, "add", "-f", "--", ".")
    git(wd, "commit", "-q", "-m", "Pre-fix tree with upstream tests")
    assert not git(wd, "status", "--porcelain")
    options = env(root)
    if mode != "N":
        options["HOCKET_DSH_PORT"] = port
    cmd = [
        "dsh",
        "--profile",
        "native" if mode == "N" else "trial",
        "--patch",
        root / "driver.yml",
    ]
    with (dest / (key + ".log")).open("w") as console:
        start = time.monotonic()
        sp.run(
            cmd,
            cwd=wd,
            env=options,
            stdout=console,
            stderr=sp.STDOUT,
            timeout=360,
            check=True,
        )
        finish = time.monotonic()
    result = json.loads((dest / (key + ".json")).read_text())
    assert (result["id"], result["mode"], result["simulated"]) == (n, mode, not live)
    log = [
        json.loads(line) for line in (dest / (key + ".jsonl")).read_text().splitlines()
    ]
    models = [m for m in log if m["type"] == "model"]
    assert len(models) == sum(c["stage"] != "skipped" for c in result["out"])
    assert not live or all("usage" in m for m in models)
    selection = next(m for m in log if m["type"] == "decision")
    assert selection["winner"] == result["winner"] and selection["out"] == result["out"]
    assert not git(wd, "diff", "--cached", "--name-only")
    assert (
        set(git(wd, "diff", "--name-only").decode().splitlines())
        <= case["targets"].keys()
    )
    paths = {
        c["trial"]: dest / (key + "-" + c["trial"] + ".patch") for c in result["out"]
    }
    winner = result["winner"]
    verified = {}
    if winner:
        verified[winner] = audit(root, case, paths[winner].read_bytes(), wd)
    accepted = time.monotonic()
    # The oracle audit is not on the path to an independently checked delivery.
    for lane, path in paths.items():
        if path.is_file() and lane != winner:
            verified[lane] = audit(root, case, path.read_bytes())
    result.update(
        checks=verified,
        patches={k: sha(p.read_bytes()) for k, p in paths.items() if p.exists()},
        setup_s=start - t0,
        delivery_s=finish - start,
        e2e_s=accepted - start,
        models=models,
        approvals=[x["ok"] for x in log if x["type"] == "approval"],
    )
    dump((root / "results" if live else dest) / (key + ".result.json"), result)
    print(
        key,
        winner,
        [c["stage"] for c in result["out"]],
        round(result["e2e_s"], 3),
        flush=True,
    )
    if not live:
        assert result["winner"] == (None if mode == "N" else "robust")
        assert verified["minimal"]["exit"] == 1 and (
            not winner or verified[winner]["ok"]
        )
    return result


def main(root, live):
    if not __debug__ or sys.platform != "darwin" or "CI" in os.environ:
        raise SystemExit("Run locally on macOS with assertions enabled")
    os.umask(0o077)
    assert (root / "gate.py").read_bytes() == (HERE / "gate.py").read_bytes()
    plan = json.loads((root / "plan.json").read_text())
    assert len(plan) == 20 and all(sorted(d["order"]) == list("ANP") for d in plan)
    assert sp.check_output(["dsh", "--version"], text=True).strip() == "0.2.2-rc.5"
    configs = profiles(root, live)
    if live:
        assert len(list((root / "fixtures").glob("*.result.json"))) == 3
        inputs = [
            *HERE.glob("*.py"),
            *HERE.glob("*.mjs"),
            HERE / "cases.json",
            root / "plan.json",
        ]
        dump(
            root / "freeze.json",
            dict(
                configs=configs,
                files={p.name: sha(p.read_bytes()) for p in inputs},
                version=git(REPO, "rev-parse", "HEAD").decode().strip(),
                start=time.time(),
            ),
        )
        before = balance(root)
        if before is None or before <= 0:
            raise SystemExit("Check the official DSH CNY provider before starting")
    requests = 0
    with daemon(root) as port:
        for case in plan if live else plan[:1]:
            for mode in case["order"]:
                assert requests + (1 if mode == "N" else 2) <= 100
                result = cell(root, case, mode, port, live)
                requests += len(result["sends"])
    if live:
        time.sleep(6)
        after = balance(root)
        dump(
            root / "billing.json",
            dict(
                delta_cny=str(before - after) if after is not None else None,
                requests=requests,
                end=time.time(),
            ),
        )


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("root", type=Path)
    parser.add_argument(
        "--live",
        action="store_true",
        help="Spend real CNY on up to 100 DeepSeek Flash requests",
    )
    args = parser.parse_args()
    main(args.root.resolve(), args.live)
