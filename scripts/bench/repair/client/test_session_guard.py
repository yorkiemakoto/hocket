"""An owned native group and a grandchild with its own listener."""
import os
from pathlib import Path
import socket
import subprocess
import sys
import tempfile
import time
import unittest
from unittest.mock import patch

import session_guard as guard

LEAF = """
from pathlib import Path
import os, socket, sys, time
root = Path(sys.argv[1])
s = socket.socket()
s.bind(('127.0.0.1', 0))
s.listen()
(root/'listener').write_text(str(s.getsockname()[1]))
(root/'ready').touch()
if sys.argv[2] != 'normal':
    time.sleep(3)
    (root.parent/'late').touch()
"""

WORKER = """
import asyncio, os, sys
from pathlib import Path
root, mode, directory, command = sys.argv[1:]
sys.path[:0] = [directory, str(Path(directory).parent)]
import run, session_guard
root = Path(root)
async def test():
    with session_guard.command_groups(root):
        task = asyncio.create_task(run.execute([sys.executable, '-IB', '-c', command,
                                                str(root), mode], root, run.ENV, 'native'))
        if mode != 'normal':
            while not (root/'ready').exists():
                await asyncio.sleep(.005)
        print('{"partial":1}', flush=True)
        if mode == 'crash':
            os._exit(8)
        assert (await task)[0] == 0
asyncio.run(test())
"""


@unittest.skipUnless(sys.version_info >= (3, 11) and os.name == 'posix', "Python 3.11 Unix groups")
class Session(unittest.TestCase):
    def exercise(self, mode):
        with tempfile.TemporaryDirectory() as tmp, socket.socket() as other:
            other.bind(('127.0.0.1', 0))
            other.listen()
            root = Path(tmp).resolve()/'worker'
            root.mkdir()
            report = {}
            original = guard.select.select

            def deadline(*args):
                if mode == 'timeout' and (root/'reply').exists():
                    # The second wait starts once we have a PID. Expire
                    # deterministically with a listener and reply in hand.
                    limit = time.monotonic()+2
                    while not (root/'reply').stat().st_size and time.monotonic() < limit:
                        time.sleep(.005)
                    return [], [], []
                return original(*args)

            waits = iter((original, deadline))
            with patch.object(guard.select, 'select', lambda *a: next(waits, original)(*a)):
                argv = [sys.executable, '-IB', '-c', WORKER, str(root), mode,
                        str(Path(__file__).resolve().parent), LEAF]
                if mode == 'normal':
                    guard.bounded(argv, root, report, 5)
                else:
                    expected = ChildProcessError if mode == 'crash' else subprocess.TimeoutExpired
                    with self.assertRaises(expected):
                        guard.bounded(argv, root, report, 5)
            self.assertEqual(report['reply'], {'partial': 1})
            self.assertEqual(report['left_at_exit'] > 0, mode != 'normal')
            for k in ('empty_before', 'listener_before', 'empty_after', 'listener_after', 'removed'):
                self.assertIs(report[k], True)
            self.assertFalse(root.exists())
            self.assertFalse(guard.quiet(other.getsockname()[1]))
            self.assertFalse((root.parent/'late').exists())
            return report

    def test_timeout(self):
        self.exercise('timeout')

    def test_crash(self):
        self.assertEqual(self.exercise('crash')['returncode'], 8)

    def test_normal(self):
        self.assertEqual(self.exercise('normal')['returncode'], 0)

    def test_preserve_original_and_unknown(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)/'worker'
            root.mkdir()
            report = {}
            with patch.object(guard.shutil, 'rmtree', side_effect=OSError), self.assertRaises(ChildProcessError):
                guard.bounded([sys.executable, '-IB', '-c', 'raise SystemExit(4)'], root, report)
            self.assertEqual(report['returncode'], 4)
            self.assertEqual(report['cleanup_error'], 'OSError')
            self.assertEqual(report['delivery'], 'unknown')
            self.assertIsNone(report['removed'])
