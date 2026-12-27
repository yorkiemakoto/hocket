"""Isolated functional checks and eight-repair controls only. No full mode."""
import argparse
import gzip
import asyncio
import json
import os
from pathlib import Path
import platform
import resource
import shlex
import shutil
import signal
import subprocess
import sys
import tempfile
import time
from types import SimpleNamespace
from unittest.mock import patch

sys.path.insert(0, str(Path(__file__).resolve().parent))
import candidate as gates
from candidate import ENV, ROOT, check, digest_file, read_output
from candidate_events import reconcile

PROBES = [
    ("baseline", "git-cli", "absent"), ("baseline", "gix", "configured"),
    ("baseline", "auto", "absent"), ("candidate", "auto", "absent"),
    ("candidate", "auto", "configured"), ("candidate", "auto", "partial"),
    ("candidate", "auto", "invalid-date"),
]
DEBUG = "info,hocket_core::worktree=debug"


def environment(lock):
    version = read_output("/usr/bin/python3", "-IB", "-c",
                          "import sys,platform;print(sys.executable);print(platform.python_version())")
    payload, release = version.decode().splitlines()
    git_path = read_output("/usr/bin/xcrun", "--find", "git").decode().strip()
    tools = dict(driver=digest_file(Path(sys.executable)), payload=digest_file(Path(payload)),
                 git=digest_file(Path(git_path)))
    actual = dict(system=platform.system(), machine=platform.machine(), cpu=os.cpu_count(),
                  driver=platform.python_version(), kernel=platform.release(), payload=release,
                  git=gates.git("--version").decode().strip())
    check(actual == lock["platform"] and tools == lock["tools"], "platform or tool mismatch")
    return dict(platform=actual, tools=tools)


def install(work, wheels, lock):
    # Copy verified bytes to an isolated local wheelhouse before invoking pip.
    deps, src, built = work/"deps", work/"sdk", work/"dist"
    for p in (deps, src, built):
        p.mkdir()
    gates.check_wheels(wheels, lock["wheels"])
    for name in lock["wheels"]:
        shutil.copyfile(wheels/name, deps/name)
    gates.check_wheels(deps, lock["wheels"])
    sdk = ROOT/"sdk/python"
    shutil.copytree(sdk/"src", src/"src")
    for name in ("pyproject.toml", "README.md"):
        shutil.copyfile(sdk/name, src/name)
    env = dict(ENV, HOME=str(work), PIP_CONFIG_FILE="/dev/null", SOURCE_DATE_EPOCH="1700000000")

    def run(*args, umask=-1):
        subprocess.run(args, env=env, check=True, stdout=subprocess.DEVNULL,
                       stderr=subprocess.DEVNULL, timeout=45, umask=umask)

    run(sys.executable, "-IB", "-m", "venv", work/"env")
    py = work/"env/bin/python"
    pip = [py, "-IB", "-m", "pip", "--disable-pip-version-check"]
    options = ["--no-cache-dir", "--no-index", "--only-binary=:all:", "--find-links", deps]
    # ZIP metadata includes mode bits. Reproduce the preregistered build
    # mask only for pip wheel, inside this private temporary directory.
    run(*pip, "wheel", *options, "--no-deps", "--wheel-dir", built, src, umask=0o022)
    gates.check_wheels(built, lock["sdk_wheel"])
    run(*pip, "install", *options, built/next(iter(lock["sdk_wheel"])))
    run(*pip, "check")
    return py


def mark_cli_add(root):
    # Instrument only this one-task probe, after the fixture visibility check.
    # Keep no arguments or paths. The normal timing launcher remains untouched.
    shim = root/"bin/git"
    prefix, tail = shim.read_text().split("exec /usr/bin/git")
    check(tail.strip() == '"$@"', "launcher changed")
    shim.write_text(prefix + """
case "$5 $6" in
  "worktree add")
    /usr/bin/git "$@"
    result=$?
    printf '%s\\n' "$result" >> "$(dirname "$0")/add-status"
    exit "$result" ;;
esac
exec /usr/bin/git "$@"
""")


def assess(result):
    counts = result["created"]
    adds = result["cli_add"]
    check(result["sent"] and result["acknowledged"] and result["closed"] and result["read_back"]
          and result["cleanup"] and result["daemon_exit"] == 0, "probe or cleanup failure")
    if result["variant"] == "invalid-date":
        check(result["debug"] and result["terminal"] == "failed" and not result["artifact"]
              and counts["failed"] == 1 and len(adds) == 1 and adds[0] != 0, "negative control")
        return "both-failed"
    check(result["terminal"] == "completed" and result["artifact"], "terminal or checkout")
    if result["debug"]:
        cli = int(result["variant"] == "partial")
        check(counts == dict(gix=1-cli, cli=cli, failed=0, unknown=0)
              and adds == [0]*cli, "unexpected candidate create")
        return "git-cli" if cli else "gix"
    if result["backend"] == "gix":
        check(not adds and not result["fallbacks"]["create"], "unexpected external Git add")
        return "forced-gix"
    check(adds == [0] and result["fallbacks"]["create"] == int(result["backend"] == "auto"),
          "expected one successful CLI add")
    return "git-cli"


async def probe(root, binary, result):
    import identity_run as old
    import measure
    backend, variant, debug = (result[k] for k in ("backend", "variant", "debug"))
    identity = variant == "configured"
    env, proof, local, audit = dict(ENV), {}, {}, {}
    spec = gates.cell("D" if identity else "A", 0, 8)
    old.prepare(root, spec, env, proof)
    check(proof == old.plan.environment(identity), "unexpected fixture")
    result.update(initial_fixture=proof)
    if variant == "partial":
        read_output("/usr/bin/git", "-C", root/"fixture", "config", "--local", "user.name", "Fixture")
        check(read_output("/usr/bin/git", "-C", root/"fixture", "config", "--get-regexp",
                          "^user[.](name|email)$").strip() == b"user.name Fixture", "partial identity")
    elif variant == "invalid-date":
        env["GIT_COMMITTER_DATE"] = "invalid"
    mark_cli_add(root)
    spawn = asyncio.create_subprocess_exec

    async def start(*args, **options):
        check(args[0] == str(binary) and options["env"]["RUST_LOG"] == "info", "unexpected process")
        if debug:
            check(backend == "auto" and result["role"] == "candidate", "debug outside candidate")
            options["env"].update(NO_COLOR="1", RUST_LOG=DEBUG)
        if backend != "auto":
            args = (*args, "--worktree-backend", backend)
        return await spawn(*args, **options)

    def drained(logs):
        # measure.server drains concurrently to EOF. Create may have logged
        # before the HTTP reply supplied its ID to the map.
        result.update(reconcile(logs, local, debug=debug))
        return result["fallbacks"]

    artifact = root/"proof"
    command = ('test -f .git && test -f shipping.py && '
               'test "$(/usr/bin/git rev-parse --abbrev-ref HEAD)" = HEAD && '
               '/usr/bin/git rev-parse HEAD > '+shlex.quote(str(artifact)))
    row = {}
    with patch.object(measure, "ENV", env), patch.object(measure, "fallback_counts", drained), \
         patch.object(asyncio, "create_subprocess_exec", start):
        async with measure.server(root, binary, "G", audit) as (proc, client):
            executor = old.RepairExecutor(client, lambda: 0)
            ticket = SimpleNamespace(item=("probe", 0))
            task = dict(repo=str(root/"fixture"), base_ref="HEAD", commands=[command],
                        llm_provider="mock", llm_wait_ms=0, keep_worktree=False)
            try:
                key = await executor.start(ticket, task, row)
                local[key.encode()] = 1
                try:
                    await executor.observe(ticket, key, row, lambda _: None)
                except ValueError:
                    if variant != "invalid-date" or row.get("state") != "failed":
                        raise
                    status = (await client.get_task(key))["status"]
                    check(status["state"] == "failed" and row["clear"], "failed status or leases")
                else:
                    await executor.read_back(ticket.item)
                result["read_back"] = True
            finally:
                result.update(sent="send" in row, acknowledged="ack" in row,
                              terminal=row.get("state"), closed="closed" in row)
    result["daemon_exit"] = proc.returncode
    result["artifact"] = artifact.exists()
    if result["artifact"]:
        check(artifact.read_text().strip() == gates.verify.FIXTURE, "wrong checkout content")
    status = root/"bin/add-status"
    result["cli_add"] = [int(s) for s in status.read_text().splitlines()] if status.exists() else []
    clean = not read_output("/usr/bin/git", "-C", root/"fixture", "status", "--porcelain")
    config = read_output("/usr/bin/git", "-C", root/"fixture", "config", "--local", "--list")
    expected = ([b"user.name=Fixture"] if variant in ("configured", "partial") else [])
    if identity:
        expected.append(b"user.email=test@example.invalid")
    clean &= sorted(x for x in config.splitlines() if x.startswith((b"user.name=", b"user.email="))) == sorted(expected)
    result["cleanup"] = (clean and not any((root/"fixture/.git/worktrees").glob("*"))
                         and not any((root/"trees/.hocket-owners").glob("*"))
                         and not any(p.name != ".hocket-owners" for p in (root/"trees").iterdir()))
    result["confirmed"] = assess(result)


def workload(mode, i):
    if mode == "probe":
        role, backend, variant = PROBES[i]
        return dict(role=role, backend=backend, variant=variant, debug=role == "candidate")
    arm = ("BDAC" if mode == "fault" else "ABDC")[i]
    return dict(role=gates.cell(arm, 0, 8)["runtime"], arm=arm, debug=False)


def worker(root, folder, pair_dir, original, candidate, mode, index):
    from importlib.metadata import distributions
    import measure
    import identity_run as old
    job = workload(mode, index)
    result = dict(**job, state="failed")
    try:
        gates.check_pair(pair_dir, original, candidate)
        binary = {"baseline": original, "candidate": candidate, None: None}[job["role"]]
        installed = measure.installed()
        gates.check_install(installed, [(d.name, d.version) for d in distributions()])
        if mode == "probe":
            result["installed"] = installed
            asyncio.run(asyncio.wait_for(probe(root, binary, result), timeout=60))
        else:
            # No debug instrumentation. Decode only the ordinary warnings at EOF.
            def info(logs, local):
                try:
                    linked = reconcile(logs, local)
                except ValueError:
                    result["mapping_error"] = True
                    return dict(create=[], remove=[])
                return linked["fallback_permits"]
            spec = gates.cell(job["arm"], 0, 8)
            payload = read_output("/usr/bin/python3", "-IB", "-c", "import sys;print(sys.executable)")
            with patch.object(old.plan, "fallback_permits", info):
                result["data"] = old.child(spec, folder, binary, payload.decode().strip(), mode == "fault")
        result["state"] = "returned"
    except Exception as err:
        result["error"] = type(err).__name__
    print(json.dumps(result))


def bounded(argv, root):
    # A stuck child cannot leave the parent waiting on a pipe indefinitely.
    with subprocess.Popen(argv, env=dict(ENV, HOME=str(root), TMPDIR=str(root)), start_new_session=True,
                          stdout=subprocess.PIPE, stderr=subprocess.DEVNULL) as child:
        try:
            raw, _ = child.communicate(timeout=90)
        except BaseException:
            try:
                os.killpg(child.pid, signal.SIGKILL)
            except ProcessLookupError:
                pass
            raise
        check(child.returncode == 0, "lost child report")
        return json.loads(raw)


def exercise_fault(data, report):
    spec = gates.cell("B", 0, 8)
    check(data["outcome"] == "ValueError" and data["arm"] == "B" and data["injected"] is True
          and data["removed"] is True and "private-example" not in str(data), "wrong stop")
    gates.verify.loss(data, spec["case"], gates.verify.source())
    rows = gates.identity_report.receipt_map(data)
    gates.verify.operations(data, rows)
    errors = [e for e in data["audit"]["operations"] if e["error"] == "ValueError"]
    failure, = errors
    check(failure["op"] == "remove" and failure["code"] == 128 and failure["git"] == ["commondir"]
          and failure["failed_us"] <= data["audit"]["halt"]["us"] <= failure["end"], "late stop")
    report.update(gates.verify.delivery(list(rows.values()), 32, False))


def settle(py, record):
    check(resource.getrlimit(resource.RLIMIT_NOFILE)[0] >= 1200, "descriptor limit")
    guards = record["guards"] = []
    deadline = time.monotonic()+300
    while True:
        guards.append(json.loads(read_output(py, "-IB", __file__, "guard")))
        if gates.prior.healthy(guards[-1]):
            return
        check(time.monotonic()+10 <= deadline, "host guard")
        time.sleep(10)


def run(args, manifest, save):
    lock, _ = gates.inputs()
    folder, mode = args.output, args.mode
    manifest.update(environment(lock))
    pair = gates.check_pair(args.pair, args.baseline, args.candidate)
    manifest.update(releases={r:pair[r]["sha256"] for r in ("baseline", "candidate")},
                    driver=gates.git("rev-parse", "HEAD").decode().strip(),
                    scripts={name: digest_file(gates.HERE/name) for name in
                             ("candidate.py", "candidate_events.py", "candidate_probe.py")})
    with tempfile.TemporaryDirectory() as tmp:
        work = Path(tmp).resolve()
        py = install(work, args.wheels, lock)
        manifest.update(sdk_wheel=lock["sdk_wheel"], pip=lock["pip"])
        for i, record in enumerate(manifest["records"]):
            settle(py, record)
            gates.check_pair(args.pair, args.baseline, args.candidate)
            root = work/f"probe-{i}"
            root.mkdir()
            record["state"] = "unknown"
            save()
            try:
                reply = bounded([py, "-IB", __file__, "worker", root, folder, args.pair,
                                 args.baseline, args.candidate, mode, str(i)], root)
                data = reply.pop("data", None)
                record.update(reply)
            finally:
                shutil.rmtree(root)
                record["removed"] = not root.exists()
            if data:
                path = folder/f"cell-{i+1:02d}.json.gz"
                path.write_bytes(gzip.compress(json.dumps(data, separators=(",", ":")).encode(), mtime=0))
                record.update(file=path.name, sha256=digest_file(path), outcome=data["outcome"])
            save()
            check(record["state"] == "returned" and record["removed"]
                  and not record.get("mapping_error"), "child failure")
            if mode == "fault":
                exercise_fault(data, record)
                record["state"] = "injected-stop"
                break
            if mode == "smoke":
                record["verified"] = gates.validate_smoke(data, record["arm"], folder)
            record["state"] = "passed"
            save()
    check(not work.exists(), "environment cleanup")
    manifest["state"] = "expected-stop" if mode == "fault" else "passed"


def main():
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("mode", choices=("probe", "smoke", "fault"))
    p.add_argument("output", type=Path)
    for name in ("pair", "baseline", "candidate", "wheels"):
        p.add_argument("--"+name, type=Path, required=True)
    args = p.parse_args()
    length = len(PROBES) if args.mode == "probe" else 4
    records = [dict(workload(args.mode, i), state="unrun") for i in range(length)]
    manifest = dict(scope="qualification-only", mode=args.mode, registration=gates.REGISTRATION,
                    lock_sha256=gates.LOCK_SHA, pair_sha256=gates.PAIR_SHA,
                    state="preflight", records=records)
    args.output.mkdir(mode=0o700)

    def save():
        tmp = args.output/"series.tmp"
        tmp.write_text(json.dumps(manifest, indent=2)+"\n")
        tmp.replace(args.output/"series.json")

    save()
    try:
        run(args, manifest, save)
    except BaseException as error:
        manifest.update(state="stopped", error=type(error).__name__)
        raise SystemExit("Preflight stopped, see the local report") from None
    finally:
        save()
    print(args.mode, manifest["state"], "qualification only")


if __name__ == "__main__":
    if sys.argv[1:2] == ["guard"]:
        from identity_run import guard
        print(json.dumps(guard()))
    elif sys.argv[1:2] == ["worker"]:
        worker(*map(Path, sys.argv[2:7]), sys.argv[7], int(sys.argv[8]))
    else:
        main()
