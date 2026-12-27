"""One isolated qualification series. No load or resume option."""
import argparse
import asyncio
import gzip
import json
import os
from pathlib import Path
import shlex
import sys
import tempfile
from types import SimpleNamespace
from unittest.mock import patch

sys.path.insert(0, str(Path(__file__).resolve().parent))
import candidate as gates
from candidate import ENV, check, digest_file, read_output
import candidate_probe as legacy
import recheck_gate as gate
from recheck_checks import INVALID, PROBES, job, trace, functional, fault
import session_guard


async def probe(root, binary, result):
    import identity_run as old
    import measure
    backend, variant, debug = (result[k] for k in ("backend", "variant", "debug"))
    env, proof, local = dict(ENV), {}, {}
    spec = gates.cell("D" if variant == "configured" else "A", 0, 8)
    old.prepare(root, spec, env, proof)
    check(proof == old.plan.environment(spec["identity"]), "fixture")
    result.update(initial_fixture=proof, failure=None)
    config = root/"fixture/.git/config"
    valid = config.read_bytes()
    if variant == "partial":
        read_output("/usr/bin/git", "-C", root/"fixture", "config", "--local", "user.name", "Fixture")
        check(read_output("/usr/bin/git", "-C", root/"fixture", "config", "--get-regexp",
                          "^user[.](name|email)$").strip() == b"user.name Fixture", "partial identity")
    elif variant == "invalid-date":
        env["GIT_COMMITTER_DATE"] = "invalid"
    elif variant in INVALID:
        config.write_bytes(valid+("\n"+INVALID[variant]+"\n").encode())
    expected = config.read_bytes()
    legacy.mark_cli_add(root)
    if variant in INVALID:
        # Bad config can reject a CLI invocation before worktree add.
        shim = root/"bin/git"
        start, tail = shim.read_text().rsplit("exec /usr/bin/git", 1)
        check(tail.strip() == '"$@"', "unexpected shim")
        shim.write_text(start+'''/usr/bin/git "$@"
code=$?
if [ "$code" -ne 0 ]; then
  printf '%s\\n' "$code" >> "$(dirname "$0")/other-errors"
fi
exit "$code"
''')
    spawn = asyncio.create_subprocess_exec

    async def launch(*args, **options):
        check(args[0] == str(binary) and options["env"]["RUST_LOG"] == "info", "daemon launch")
        if debug:
            check(backend == "auto" and result["role"] == "candidate", "unexpected debug")
            options["env"].update(NO_COLOR="1", RUST_LOG=legacy.DEBUG)
        if backend != "auto":
            args = (*args, "--worktree-backend", backend)
        return await spawn(*args, **options)

    marker, artifact = root/"entered", root/"proof"
    command = ("printf entered > "+shlex.quote(str(marker))+" && "
               'test -f .git && test -f shipping.py && '
               'test "$(/usr/bin/git rev-parse --abbrev-ref HEAD)" = HEAD && '
               '/usr/bin/git rev-parse HEAD > '+shlex.quote(str(artifact)))
    row = {}
    with patch.object(measure, "ENV", env), patch.object(asyncio, "create_subprocess_exec", launch), \
         patch.object(measure, "fallback_counts", lambda logs: trace(logs, local, debug, result)):
        async with measure.server(root, binary, "G", {}) as (proc, client):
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
                    if row.get("state") != "failed":
                        raise
                    status = (await client.get_task(key))["status"]
                    check(status["state"] == "failed" and all(h in row["reason"] and h in status["error"]
                          for h in ("primary failed", "fallback failed")), "wrong failure category")
                    result["failure"] = "both-failed"
                else:
                    await executor.read_back(ticket.item)
                result["read_back"] = True
            finally:
                result.update(sent="send" in row, acknowledged="ack" in row, clear=row.get("clear"),
                              terminal=row.get("state"), closed="closed" in row)
    result.update(daemon_exit=proc.returncode, entered=marker.exists(), artifact=artifact.exists(),
                  config_unchanged=config.read_bytes() == expected)
    if artifact.exists():
        check(artifact.read_text().strip() == gates.verify.FIXTURE, "wrong checkout")
    for field, name in (("cli_add", "add-status"), ("other_git_errors", "other-errors")):
        path = root/"bin"/name
        result[field] = [int(s) for s in path.read_text().splitlines()] if path.exists() else []
    if variant in INVALID:
        config.write_bytes(valid)
    result["cleanup"] = (not read_output("/usr/bin/git", "-C", root/"fixture", "status", "--porcelain")
                         and not any((root/"fixture/.git/worktrees").glob("*"))
                         and not any((root/"trees/.hocket-owners").glob("*"))
                         and not any(p.name != ".hocket-owners" for p in (root/"trees").iterdir()))


def worker(args):
    result = dict(state="failed")
    try:
        gate.admit(args)
        result["installed"] = gate.installed(args.wheels)
        import identity_run as old
        work = job(args.mode, args.index)
        binary = {"baseline": args.baseline, "candidate": args.candidate, None: None}[work["role"]]
        root = Path(os.environ["TMPDIR"])
        check(os.getsid(0) == os.getppid() and (root/"reply").is_file(), "private session required")
        with session_guard.command_groups(root):
            if args.mode == "probe":
                result.update(work)
                asyncio.run(asyncio.wait_for(probe(root, binary, result), 60))
            else:
                def info(logs, local):
                    try:
                        return legacy.reconcile(logs, local)["fallback_permits"]
                    except ValueError:
                        result["mapping_error"] = True
                        return dict(create=[], remove=[])
                spec = gates.cell(work["arm"], 0, 8)
                payload = read_output("/usr/bin/python3", "-IB", "-c", "import sys;print(sys.executable)")
                with patch.object(old.plan, "fallback_permits", info):
                    result["data"] = old.child(spec, args.output, binary, payload.decode().strip(),
                                               args.mode == "fault")
        result["state"] = "returned"
    except Exception as exc:
        result["error"] = type(exc).__name__
    print(json.dumps(result), flush=True)


def dispatch(py, argv, folder, i, record, save):
    root = Path(tempfile.mkdtemp(prefix="recheck-")).resolve()
    control = record["session"] = {}
    record.update(state="unknown")
    try:
        save()
        session_guard.bounded([py, "-IB", __file__, *argv, "--index", str(i)], root, control)
    finally:
        reply = control.pop("reply", {})
        data = reply.pop("data", None)
        record.update(reply)
        if data:
            path = folder/f"cell-{i+1:02d}.json.gz"
            path.write_bytes(gzip.compress(json.dumps(data, separators=(",", ":")).encode(), mtime=0))
            record.update(file=path.name, sha256=digest_file(path), outcome=data["outcome"])
        save()
    check(record["state"] == "returned" and not record.get("mapping_error"), "worker error")
    if record["role"]:
        check(control["listener_before"] is True and control["listener_after"] is True, "listener")
    return data


def run(args, manifest, save, argv):
    deps, _ = gates.inputs()
    manifest.update(pin=gate.admit(args), sdk_wheel=deps["sdk_wheel"], pip=deps["pip"],
                    platform=deps["platform"], tools=deps["tools"])
    with tempfile.TemporaryDirectory() as tmp:
        work = Path(tmp).resolve()
        py = legacy.install(work, args.wheels, deps)
        for i, record in enumerate(manifest["records"]):
            legacy.settle(py, record)
            gate.admit(args)
            data = dispatch(py, argv, args.output, i, record, save)
            if args.mode == "fault":
                record.update(counts=fault(data), state="injected-stop")
                break
            if args.mode == "smoke":
                record["verified"] = gates.validate_smoke(data, record["arm"], args.output)
            else:
                record["created_by"] = functional(record, i)
            record["state"] = "passed"
            save()
    check(not work.exists(), "environment cleanup")
    manifest.update(environment_removed=True, state="expected-stop" if args.mode == "fault" else "passed")


def plan(mode):
    probes = mode == "probe"
    return [dict(job(mode, i), planned=1 if probes else 32, state="unrun")
            for i in range(len(PROBES) if probes else 4)]


def main(argv):
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("mode", choices=("probe", "smoke", "fault"))
    p.add_argument("output", type=Path)
    for name in ("pair", "baseline", "candidate", "wheels"):
        p.add_argument("--"+name, type=Path, required=True)
    p.add_argument("--checkout", required=True)
    p.add_argument("--index", type=int, help=argparse.SUPPRESS)
    args = p.parse_args(argv)
    if args.index is not None:
        return worker(args)
    records = plan(args.mode)
    manifest = dict(scope="recheck-only", mode=args.mode, state="preflight", records=records,
                    checkout=args.checkout if len(args.checkout) == 40 and
                    all(c in "0123456789abcdef" for c in args.checkout) else None,
                    planned=sum(r["planned"] for r in records))
    args.output.mkdir(mode=0o700)

    def save():
        tmp = args.output/"series.tmp"
        tmp.write_text(json.dumps(manifest, indent=2)+"\n")
        tmp.replace(args.output/"series.json")

    save()
    try:
        run(args, manifest, save, argv)
    except BaseException as error:
        manifest.update(state="stopped", error=type(error).__name__)
        raise SystemExit("Preflight stopped, see the local report") from None
    finally:
        save()
    print(args.mode, manifest["state"], "qualification only")


if __name__ == "__main__":
    main(sys.argv[1:])
