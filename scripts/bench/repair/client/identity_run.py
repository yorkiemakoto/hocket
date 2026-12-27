"""Single-use series, frozen four-arm plan. No resume or weighting options."""
import asyncio
import gzip
import json
import os
import platform
import resource
import shutil
import subprocess
import sys
import tempfile
import time
from pathlib import Path
from unittest.mock import patch

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))
import identity_plan as plan
from identity_plan import check
import verify
from series import run_cell
import measure
from measure import ENV, ROOT, RepairExecutor, run

EMPTY = dict(GIT_COMMITTER_NAME=" ", GIT_COMMITTER_EMAIL="")
IDENT = b"Fixture <test@example.invalid>"
FIXTURE, EXECUTE, COUNTS = run.fixture, run.execute, measure.fallback_counts


def prepare(root, cell, child_env, proof):
    commit = FIXTURE(root)
    repo = root/"fixture"
    identity = cell["identity"]
    cli = dict(ENV, HOME=str(root))
    # Git sometimes synthesizes a non-strict reflog identity from the OS.
    # Keep the empty values out of gix, which counts even blank overrides.
    if cell["case"][0] == "g":
        tool = root/"bin"
        tool.mkdir()
        git = tool/"git"
        fields = "" if identity else "export GIT_COMMITTER_NAME=' ' GIT_COMMITTER_EMAIL=''\n"
        git.write_text("#!/bin/sh\n"+fields+'exec /usr/bin/git "$@"\n')
        git.chmod(0o700)
        child_env["PATH"] = cli["PATH"] = str(tool)+":"+ENV["PATH"]
    elif not identity:
        cli.update(EMPTY)

    def git(*args, cwd=repo, expected=0):
        result = subprocess.run(["git", *args], cwd=cwd, env=cli, capture_output=True, timeout=10)
        check(result.returncode == expected, "fixture Git exit")
        return result.stdout.strip()

    git("config", "--local", "user.useConfigOnly", "true")
    for k, v in (("user.name", "Fixture"), ("user.email", "test@example.invalid")):
        if identity:
            git("config", "--local", k, v)
        for scope in (("--local",), ()):
            actual = git("config", *scope, "--get-all", k, expected=0 if identity else 1)
            check(actual == (v.encode() if identity else b""), "unexpected committer config")
    named = root/"visibility"
    git("worktree", "add", "--detach", "--quiet", "--", str(named), "HEAD")
    strict = []
    for cwd in (repo, named):
        code = 0 if identity else 128
        actual = git("var", "GIT_COMMITTER_IDENT", cwd=cwd, expected=code)
        check(actual.startswith(IDENT+b" ") if identity else not actual, "strict committer")
        strict.append(code)
        check(git("rev-parse", "HEAD", cwd=cwd).decode() == commit == verify.FIXTURE
              and git("rev-parse", "HEAD^{tree}", cwd=cwd).decode() == plan.TREE
              and not git("status", "--porcelain", cwd=cwd), "fixture content")
    git("symbolic-ref", "-q", "HEAD", cwd=named, expected=1)
    log = repo/".git/worktrees/visibility/logs/HEAD"
    records = log.read_bytes().splitlines()
    expected = IDENT if identity else b" <>"
    check(records and all(line[82:].startswith(expected+b" ") for line in records), "reflog identity")
    git("worktree", "remove", "--force", "--", str(named))
    check(not named.exists() and not list((repo/".git/worktrees").glob("*")), "fixture leak")
    proof.update(tree=plan.TREE, local=identity, effective=identity, strict=strict,
                 reflog="fixture" if identity else "empty", detached=True, clean=True)
    return commit


def child(cell, folder, binary, payload, force_error=False):
    proof, local, snapshots, mapped = {}, {}, {}, {}
    child_env = dict(ENV)

    class Observer(RepairExecutor):
        async def start(self, ticket, spec, row):
            task_id = await super().start(ticket, spec, row)
            local[task_id.encode()] = row["permit"]
            return task_id

        async def _consume(self, events, ticket, row):
            marks = snapshots[str(row["permit"])] = {}

            async def observed():
                async for event in events:
                    state = event["status"]["state"]
                    if state in ("admitted", "provisioning", "running"):
                        marks.setdefault(state, self.now())
                    yield event
            await super()._consume(observed(), ticket, row)

    def warnings(logs):
        mapped.update(plan.fallback_permits(logs, local))
        return COUNTS(logs)

    async def execute(argv, tree, env, launcher):
        if argv[:2] == ["/usr/bin/git", "worktree"]:
            if not cell["identity"]:
                env = dict(env, **EMPTY)
            if force_error and argv[2] == "remove":
                return 128, b"", b"fatal: synthetic private-example/commondir"
        return await EXECUTE(argv, tree, env, launcher)

    with patch.object(measure, "RepairExecutor", Observer), \
         patch.object(measure, "ENV", child_env), patch.object(run, "execute", execute), \
         patch.object(measure, "fallback_counts", warnings), \
         patch.object(run, "fixture", lambda root: prepare(root, cell, child_env, proof)):
        data = asyncio.run(measure.child(cell["case"], folder, binary, payload))
    data.update(arm=cell["arm"], fixture=proof, snapshots=snapshots,
                fallback_permits=mapped or None, injected=force_error)
    return data


def output(*argv):
    return subprocess.check_output(argv, cwd=ROOT, env=ENV, timeout=10, text=True).strip()


def guard():
    total = top = builds = 0
    for line in output("/bin/ps", "-A", "-o", "%cpu=,ucomm=").splitlines():
        cpu, _, name = line.strip().partition(" ")
        value = float(cpu)
        total += value
        top = max(top, value)
        if name.strip() in {"cargo", "rustc", "clang", "clang++", "ld", "hocketd", "cc", "cmake"}:
            builds += value > 20
    return dict(total=round(total, 1), top=top, builds=builds, load=os.getloadavg()[0],
                free=shutil.disk_usage(tempfile.gettempdir()).free)


def metadata(binary):
    check(binary.is_absolute() and plan.digest_file(binary) == plan.BINARY, "wrong binary")
    check(not output("/usr/bin/git", "status", "--porcelain", "--untracked-files=no"),
          "dirty tracked files")
    check(resource.getrlimit(resource.RLIMIT_NOFILE)[0] >= 1200, "descriptor limit")
    payload, version = output("/usr/bin/python3", "-I", "-B", "-c",
        "import platform,sys;print(sys.executable);print(platform.python_version())").splitlines()
    info = dict(driver_commit=output("/usr/bin/git", "rev-parse", "HEAD"),
                runtime_commit=plan.RUNTIME, protocol_commit=plan.PROTOCOL,
                daemon=plan.BINARY, runtime_version=output(str(binary), "--version"),
                driver=platform.python_version(), payload=version, installed=measure.installed(),
                system=platform.system(), cpu=os.cpu_count(), kernel=platform.release(),
                machine=platform.machine(), git=output("/usr/bin/git", "--version"), inputs=plan.inputs())
    check(info["system"] == "Darwin" and info["cpu"] == 12 and info["driver"] == "3.12.16"
          and info["payload"] == "3.9.6" and info["git"].startswith("git version 2.54.")
          and info["runtime_version"] == "hocketd 0.1.0", "wrong build environment")
    return info, payload


def sequence(folder, mode, binary, info, payload):
    folder.mkdir()
    manifest = dict(info, mode=mode, plan=plan.schedule("full" if mode == "plan" else mode),
                    order=[], state="planned")
    def save():
        tmp = folder/"series.tmp"
        tmp.write_text(json.dumps(manifest, indent=2)+"\n")
        tmp.replace(folder/"series.json")
    save()
    if mode == "plan":
        return
    for index, cell in enumerate(manifest["plan"], 1):
        record = dict(index=index, arm=cell["arm"], outcome="preflight", guards=[])
        manifest["order"].append(record)
        manifest["state"] = "running"
        save()
        try:
            begin = time.monotonic()
            while True:
                record["guards"].append(guard())
                if plan.healthy(record["guards"][-1]):
                    break
                if time.monotonic()-begin >= 300:
                    record["outcome"] = "host-stop"
                    raise ValueError("host guard")
                time.sleep(10)
            check(metadata(binary) == (info, payload), "inputs changed")
            record.update(start=time.time_ns(), outcome="active")
            save()
            print("Start", index, cell["arm"], cell["case"], flush=True)
            cmd = [sys.executable, "-I", "-B", __file__, "child", mode, str(index),
                   str(folder), str(binary), payload]
            data = run_cell(cmd, cell["case"], False, folder)
            record.update(end=time.time_ns(), outcome=data["outcome"])
            name = f"cell-{index:02d}.json.gz"
            raw = json.dumps(data, separators=(",", ":")).encode()
            (folder/name).write_bytes(gzip.compress(raw, mtime=0))
            record.update(file=name, sha256=plan.digest_file(folder/name))
            check(data["outcome"] == "complete" and data["injected"] is False, "failed child")
            record["outcome"] = "invalid-evidence"
            plan.qualify(data, cell, info["installed"], smoke=mode == "smoke")
            rows = verify.check_paired(data, cell["case"], verify.source(), owners=True)
            verify.exported(folder)
            record["outcome"] = "complete"
            print("Verified", index, len(rows), "stages and cleanup", flush=True)
            save()
        except BaseException as error:
            record["error"] = type(error).__name__
            manifest["state"] = "stopped"
            save()
            raise SystemExit(f"Stopped cell {index}: {record['outcome']}")
    manifest["state"] = "finished"
    save()


if __name__ == "__main__":
    if sys.argv[1] == "child":
        _, _, mode, number, dest, binary, payload = sys.argv
        cell = plan.schedule(mode)[int(number)-1]
        print(json.dumps(child(cell, Path(dest), Path(binary), payload, mode == "fault"),
                         separators=(",", ":")))
    else:
        _, mode, dest, binary = sys.argv
        path = Path(binary)
        sequence(Path(dest), mode, path, *metadata(path))
