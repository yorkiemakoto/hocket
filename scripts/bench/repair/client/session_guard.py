"""One isolated Unix session per controlled worker, including separate command groups."""
import asyncio
import contextlib
import json
import os
from pathlib import Path
import re
import select
import shutil
import signal
import socket
import subprocess
import sys
import time
from unittest.mock import patch

# One budget across the initial inventory, sweeps, both checks and anchor
# shutdown. Leave room for a full ps call and reserve the last two seconds
# for the anchor. Never restart the budget on a failed observation.
CLEANUP_SECONDS = 7
PS_SECONDS = 2
ANCHOR_SECONDS = 2
MAX_SCAN_FAILURES = 3


@contextlib.contextmanager
def command_groups(root):
    """Keep run.execute's killpg boundary without letting its session escape.

    The daemon already creates its command groups with setpgid. The
    benchmark's Python 3.12 native launcher would otherwise use setsid.
    """
    launch = asyncio.create_subprocess_exec

    async def start(*args, **opts):
        if opts.pop("start_new_session", False):
            opts["process_group"] = 0
        process = await launch(*args, **opts)
        if "--addr" in args and "127.0.0.1:0" in args:
            read = process.stdout.readline

            async def address():
                first = await read()
                match = re.search(rb"127\.0\.0\.1:(\d+)", first)
                if match:
                    (root/"listener").write_bytes(match[1])
                return first
            process.stdout.readline = address
        return process

    with patch.object(asyncio, "create_subprocess_exec", start):
        yield


def anchor(argv):
    # Remain the live session leader until the controller completes both
    # checks. Even an abruptly orphaned daemon or process group keeps its SID.
    if os.getsid(0) != os.getpid():
        raise RuntimeError("missing private session")
    with open(Path(os.environ["TMPDIR"])/"reply", "xb") as out:
        pid = os.fork()
        if pid == 0:
            # Don't dispatch before the supervisor has our PID, even if
            # the deadline expires during startup.
            if os.read(0, 1) != b"1":
                os._exit(2)
            os.dup2(out.fileno(), 1)
            os.dup2(os.open(os.devnull, os.O_RDONLY), 0)
            os.execv(argv[0], argv)
        print(pid, flush=True)
        print(os.waitstatus_to_exitcode(os.waitpid(pid, 0)[1]), flush=True)
    sys.stdin.buffer.read(1)


def members(leader):
    sid = leader.pid
    if leader.poll() is not None or os.getsid(sid) != sid:
        raise RuntimeError("lost session owner")
    # Enumerate numeric IDs only. No matching by executable, argv or paths.
    raw = subprocess.check_output(["/bin/ps", "-A", "-o", "pid="], timeout=PS_SECONDS)
    pids = list(map(int, raw.split()))
    if sid not in pids:
        raise ValueError("incomplete process inventory")
    owned = []
    for pid in pids:
        try:
            if pid != sid and os.getsid(pid) == sid:
                owned.append(pid)
        except ProcessLookupError:
            continue
    return owned


def send_owned(leader, pid, sig):
    try:
        if (pid > 1 and pid != leader.pid and leader.poll() is None
                and os.getsid(leader.pid) == leader.pid == os.getsid(pid)):
            os.kill(pid, sig)
    except ProcessLookupError:
        pass


def quiet(port):
    if port is None:
        return None
    with socket.socket() as sock:
        sock.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
        try:
            sock.bind(("127.0.0.1", port))
            return True
        except OSError:
            return False


def cleanup(leader, worker, root, report, deadline):
    # Freeze the one dispatcher first. Never let a timeout release a
    # permit into another submission. Terminate only this private session.
    if worker:
        send_owned(leader, worker, signal.SIGSTOP)
    first_failure = None

    def scan():
        nonlocal first_failure
        while time.monotonic() + PS_SECONDS <= deadline:
            try:
                return members(leader)
            except (OSError, subprocess.SubprocessError, ValueError) as exc:
                first_failure = first_failure or exc
                failures = report.setdefault("enumeration_errors", [])
                failures.append(type(exc).__name__)
                # The anchor supplied this PID before dispatch. Even when
                # discovery fails, don't strand a stopped worker. Recheck
                # ownership at signal time, then retry only discovery.
                if worker and "returncode" not in report:
                    send_owned(leader, worker, signal.SIGKILL)
                if len(failures) >= MAX_SCAN_FAILURES:
                    raise first_failure
                time.sleep(.02)
        raise first_failure or TimeoutError("session cleanup deadline")

    active = scan()
    if first_failure is None:
        report["left_at_exit"] = len(active)
    while active:
        for pid in active:
            send_owned(leader, pid, signal.SIGKILL)
        time.sleep(.02)
        active = scan()
    port = int((root/"listener").read_bytes()) if (root/"listener").exists() else None
    report.update(empty_before=True, listener_before=quiet(port))
    if report["listener_before"] is False:
        raise RuntimeError("private session still active")
    shutil.rmtree(root)
    report["removed"] = not root.exists()
    report.update(empty_after=not scan(), listener_after=quiet(port))
    if not report["removed"] or not report["empty_after"] or report["listener_after"] is False:
        raise RuntimeError("incomplete private cleanup")
    return first_failure


def bounded(argv, root, report, timeout=90):
    """Keep structured replies and the original exception even if cleanup also fails."""
    env = dict(PATH="/usr/bin:/bin", LANG="C", HOME=str(root), TMPDIR=str(root),
               GIT_CONFIG_NOSYSTEM="1", GIT_CONFIG_GLOBAL="/dev/null")
    report.update(left_at_exit=None, empty_before=None, empty_after=None, removed=None, listener_before=None,
                  listener_after=None, delivery="unknown", cleanup_confirmed=False)
    error = worker = None
    limit = time.monotonic()+timeout
    leader = subprocess.Popen([sys.executable, "-IB", __file__, *argv], env=env, start_new_session=True,
                              bufsize=0, stdout=subprocess.PIPE, stdin=subprocess.PIPE,
                              stderr=subprocess.DEVNULL)
    # Popen.__exit__ would add an unbounded wait after a failed shutdown.
    with leader.stdin, leader.stdout:
        def receive():
            if not select.select([leader.stdout], [], [], max(0, limit-time.monotonic()))[0]:
                raise subprocess.TimeoutExpired("private worker", timeout)
            return int(leader.stdout.readline())

        try:
            worker = receive()
            leader.stdin.write(b"1")
            report["returncode"] = receive()
            if report["returncode"]:
                raise ChildProcessError("worker exit")
        except BaseException as exc:
            error = exc
        try:
            # The reply file survives a non-zero exit, unlike a pipe that
            # can be held open by a grandchild. Never export partial text.
            if error and worker:
                send_owned(leader, worker, signal.SIGSTOP)
            raw = (root/"reply").read_bytes()
            if raw:
                reply = json.loads(raw)
                if not isinstance(reply, dict):
                    raise ValueError("invalid worker reply")
                report.update(delivery="reported", reply=reply)
            elif error is None:
                raise ValueError("missing worker reply")
        except Exception as exc:
            report["reply_error"] = type(exc).__name__
            error = error or exc
        deadline = time.monotonic()+CLEANUP_SECONDS
        try:
            failure = cleanup(leader, worker, root, report, deadline-ANCHOR_SECONDS)
            # Even a recovered inventory fault stops the series. An
            # earlier worker error still takes precedence.
            error = error or failure
            if report["left_at_exit"] and not error:
                raise RuntimeError("orphan after successful exit")
        except BaseException as exc:
            report["cleanup_error"] = type(exc).__name__
            error = error or exc
        finally:
            leader.stdin.close()
            try:
                status = leader.wait(timeout=min(ANCHOR_SECONDS-0.5, max(0, deadline-time.monotonic())))
                if status == 0:
                    report["cleanup_confirmed"] = "cleanup_error" not in report
                else:
                    report["anchor_error"] = status
                    error = error or ChildProcessError("anchor exit")
            except subprocess.TimeoutExpired as exc:
                report["anchor_timeout"] = True
                error = error or exc
                leader.kill()
                try:
                    leader.wait(timeout=max(0, deadline-time.monotonic()))
                except subprocess.TimeoutExpired:
                    report["anchor_unconfirmed"] = True
    if error:
        raise error


if __name__ == "__main__":
    anchor(sys.argv[1:])
