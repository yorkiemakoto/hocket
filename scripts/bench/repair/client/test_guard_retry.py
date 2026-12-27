"""Fault injection limited to the supervisor's process table reads."""
import json
import os
from pathlib import Path
import signal
import socket
import subprocess
import sys
import tempfile
import time
import unittest
from unittest.mock import patch

import session_guard as guard


# Either the dispatcher owns the listener or it exits 8 leaving its own
# independent group behind. Only the test knows the leaf's identity.
PROGRAM = """
import json, os, socket, sys, time
from pathlib import Path
root, mode = Path(sys.argv[1]), sys.argv[2]
ready = root.parent/'ready'
worker, anchor = os.getpid(), os.getppid()
if mode == 'crash':
    if os.fork():
        while not ready.exists():
            time.sleep(.005)
        print('{"partial":1}', flush=True)
        os._exit(8)
    os.setpgid(0, 0)
with socket.socket() as sock:
    sock.bind(('127.0.0.1', 0))
    sock.listen()
    port = sock.getsockname()[1]
    (root/'listener').write_text(str(port))
    due = time.monotonic()+.5
    (root.parent/'owner').write_text(json.dumps(
        [os.getpid(), os.getsid(0), os.getpgrp(), worker, anchor, port, due]))
    ready.touch()
    time.sleep(.5)
    (root.parent/'late').touch()
"""


def belongs(pid, sid):
    try:
        return pid > 1 and sid != os.getsid(0) and os.getsid(pid) == sid
    except ProcessLookupError:
        return False


@unittest.skipUnless(os.name == "posix", "private Unix session")
class EnumerationFailure(unittest.TestCase):
    def exercise(self, mode, persistent=False):
        with tempfile.TemporaryDirectory() as tmp, socket.socket() as control:
            control.bind(("127.0.0.1", 0))
            control.listen()
            home = Path(tmp).resolve()
            root = home/"owned"
            root.mkdir()
            report = {}
            wait, read = guard.select.select, subprocess.check_output
            calls = []

            def expire(*args):
                # Force only the second wait to expire after the owned
                # listener is ready, independent of interpreter startup.
                limit = time.monotonic()+3
                while not (home/"ready").exists() and time.monotonic() < limit:
                    time.sleep(.005)
                self.assertTrue((home/"ready").exists())
                return [], [], []

            def scan(command, *args, **opts):
                if command == ["/bin/ps", "-A", "-o", "pid="]:
                    calls.append(opts["timeout"])
                    if persistent or len(calls) == 1:
                        raise subprocess.TimeoutExpired("injected enumeration", opts["timeout"])
                return read(command, *args, **opts)

            waits = iter([wait, expire] if mode == "timeout" else [])
            argv = [sys.executable, "-IB", "-c", PROGRAM, str(root), mode]
            started = time.monotonic()
            try:
                with patch.object(guard.select, "select", lambda *a: next(waits, wait)(*a)), \
                        patch.object(subprocess, "check_output", scan):
                    if mode == "timeout":
                        with self.assertRaises(subprocess.TimeoutExpired) as ex:
                            guard.bounded(argv, root, report, timeout=5)
                        self.assertEqual((ex.exception.cmd, ex.exception.timeout), ("private worker", 5))
                        self.assertEqual(report["delivery"], "unknown")
                    else:
                        with self.assertRaises(ChildProcessError):
                            guard.bounded(argv, root, report, timeout=5)
                        self.assertEqual(report["returncode"], 8)
                        self.assertEqual(report["reply"], {"partial": 1})
                elapsed = time.monotonic()-started
                pid, sid, group, worker, anchor, port, due = json.loads((home/"owner").read_text())
                self.assertEqual(sid, anchor)
                self.assertNotEqual(sid, os.getsid(0))
                self.assertEqual(pid, group if mode == "crash" else worker)
                self.assertFalse(belongs(pid, sid), "owned listener survived cleanup")
                self.assertFalse(belongs(worker, sid), "dispatcher still stopped")
                self.assertFalse(belongs(anchor, sid), "anchor survived cleanup")
                with socket.socket() as probe:
                    probe.bind(("127.0.0.1", port))
                    probe.listen()
                time.sleep(max(0, due+.1-time.monotonic()))
                self.assertFalse((home/"late").exists())
                with socket.create_connection(control.getsockname(), timeout=1):
                    control.accept()[0].close()
                self.assertGreater(len(calls), 1)
                self.assertNotIn("anchor_timeout", report)
                self.assertEqual(report["enumeration_errors"],
                                 ["TimeoutExpired"]*(len(calls) if persistent else 1))
                if persistent:
                    self.assertLessEqual(len(calls), 3)
                    self.assertLess(elapsed, 8)
                    self.assertEqual(report["cleanup_error"], "TimeoutExpired")
                    self.assertTrue(root.exists())
                    self.assertFalse(report["cleanup_confirmed"])
                    for field in ("empty_before", "empty_after", "listener_before", "listener_after", "removed"):
                        self.assertIsNone(report[field])
                else:
                    self.assertFalse(root.exists())
                    for field in ("empty_before", "empty_after", "listener_before", "listener_after",
                                  "removed", "cleanup_confirmed"):
                        self.assertIs(report[field], True)
            finally:
                # A failing implementation must not leave our worker paused.
                if (home/"ready").exists():
                    pid, sid, _, worker, anchor, port, _ = json.loads((home/"owner").read_text())
                    for owned in {pid, worker}:
                        if sid == anchor and owned != anchor and belongs(owned, sid):
                            os.kill(owned, signal.SIGKILL)
                    limit = time.monotonic()+2
                    while time.monotonic() < limit:
                        if not any(belongs(p, sid) for p in (pid, worker)) and guard.quiet(port):
                            break
                        time.sleep(.01)
                    self.assertFalse(any(belongs(p, sid) for p in (pid, worker)))
                    self.assertTrue(guard.quiet(port))

    def test_timeout_first_scan_fails(self):
        self.exercise("timeout")

    def test_worker_crash_first_scan_fails(self):
        self.exercise("crash")

    def test_persistent_failure_keeps_unknowns(self):
        self.exercise("timeout", persistent=True)

    def test_missing_process_table_after_removal_is_not_an_empty_session(self):
        self.after_removal(persistent=True)

    def test_recovered_scan_still_stops_a_successful_series(self):
        self.after_removal(persistent=False)

    def after_removal(self, persistent):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)/"owned"
            root.mkdir()
            report = {}
            read = subprocess.check_output
            first = True

            def scan(command, *args, **opts):
                nonlocal first
                if not root.exists() and command[0] == "/bin/ps" and (first or persistent):
                    first = False
                    return b""
                return read(command, *args, **opts)

            with patch.object(subprocess, "check_output", scan), self.assertRaises(ValueError):
                guard.bounded([sys.executable, "-IB", "-c", "print('{}')"], root, report)
            self.assertEqual(report["returncode"], 0)
            self.assertIs(report["empty_before"], True)
            self.assertIs(report["removed"], True)
            self.assertIs(report["cleanup_confirmed"], not persistent)
            self.assertEqual(report["enumeration_errors"][0], "ValueError")
            if persistent:
                self.assertIsNone(report["empty_after"])
                self.assertEqual(report["cleanup_error"], "ValueError")
            else:
                self.assertIs(report["empty_after"], True)
