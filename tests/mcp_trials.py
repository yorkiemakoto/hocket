"""Two real MCP clients and the interactive Hocket CLI, using no model credentials."""
import difflib
import http.client
import json
import os
from pathlib import Path
import pty
import re
import select
import shlex
import subprocess
import tempfile
import time
from contextlib import contextmanager

BIN = Path(os.getenv("CARGO_TARGET_DIR", "target")).resolve() / "debug"
ENV = {"PATH": os.environ["PATH"], "NO_COLOR": "1", "RUST_LOG": "hocketd=info",
       "GIT_CONFIG_NOSYSTEM": "1", "GIT_CONFIG_GLOBAL": "/dev/null"}


@contextmanager
def daemon(root, *flags):
    process = subprocess.Popen(
        [BIN / "hocketd", "--addr", "127.0.0.1:0", "--enable-mcp",
         "--database", "tasks.db", "--workspaces-root", "spaces",
         "--command-timeout-ms", "15000", *flags],
        cwd=root, env=ENV, stdout=subprocess.PIPE, text=True)
    try:
        assert select.select([process.stdout], [], [], 15)[0], "startup timeout"
        line = process.stdout.readline()
        match = re.search(r"listening addr=127\.0\.0\.1:(\d+)", line)
        assert match, line
        yield int(match[1])
    finally:
        process.terminate()
        try:
            assert process.wait(timeout=15) == 0
        finally:
            if process.poll() is None:
                process.kill()
                process.wait()
            process.stdout.close()


class Client:
    def __init__(self, port, name):
        self.http = http.client.HTTPConnection("127.0.0.1", port, timeout=15)
        self.counter = 0
        self.rpc("initialize", protocolVersion="2025-03-26", capabilities={},
                 clientInfo={"name": name, "version": "1"})
        self.rpc("notifications/initialized")
        self.tools = {t["name"] for t in self.rpc("tools/list")["tools"]}

    def rpc(self, method, **params):
        self.counter += 1
        message = dict(jsonrpc="2.0", method=method, params=params)
        if not method.startswith("notifications/"):
            message["id"] = self.counter
        self.http.request("POST", "/mcp", json.dumps(message), {
            "Content-Type": "application/json", "Accept": "application/json, text/event-stream"})
        response = self.http.getresponse()
        data = response.read()
        if "id" not in message:
            assert response.status == 202 and not data
            return
        reply = json.loads(data)
        assert response.status == 200 and reply.get("id") == self.counter, reply
        assert "result" in reply, reply
        return reply["result"]

    def call(self, tool, *, error=None, **args):
        name = "hocket_" + tool
        assert name in self.tools, name
        result = self.rpc("tools/call", name=name, arguments=args)
        text = result["content"][0]["text"]
        assert result["isError"] == (error is not None), (name, text)
        if name == "hocket_get_task_logs" and not error:
            return text
        value = json.loads(text)
        if error is not None:
            assert value["status"] == error, value
        return value

    def wait(self, task, state="completed"):
        deadline = time.monotonic() + 15
        while time.monotonic() < deadline:
            result = self.call("get_task", id=task["id"])
            if result["status"]["state"] in ("completed", "cancelled", "failed"):
                assert result["status"]["state"] == state, result
                return result
            time.sleep(.02)
        raise AssertionError("task timeout")


def git(repo, *args):
    return subprocess.check_output(["git", "-c", "user.name=Hocket",
                                    "-c", "user.email=test@localhost", *args], cwd=repo, env=ENV)


def pin(trial):
    return {"id": trial["id"], "revision": trial["revision"]}


def patch(before, after, path="capacity.py"):
    return "".join(difflib.unified_diff(before.splitlines(True), after.splitlines(True),
                                        "a/" + path, "b/" + path))


def exercise(root):
    repo = root / "my project"
    repo.mkdir()
    git(repo, "init", "-q", "--template=")
    src = repo / "capacity.py"
    source = ("def accepts(size, limit):\n    return size <= limit\n\n\n"
              "def title():\n    # edited while both agents work\n    return 'committed'\n")
    src.write_text(source)
    (repo / "verify.py").write_text("from capacity import accepts\nassert not accepts(3, 3)\n")
    raw = repo / "raw bytes.txt"
    raw.write_bytes(b"original\n")
    removed = repo / "removed"
    removed.write_text("old")
    git(repo, "add", ".")
    git(repo, "commit", "-qm", "base")
    src.write_text(source.replace("committed", "staged"))
    git(repo, "add", "capacity.py")
    original = source.replace("committed", "in progress")
    src.write_text(original)
    # A clean filter would normalize these line endings during ordinary staging.
    (repo / ".gitattributes").write_text("*.txt text eol=lf\n")
    raw.write_bytes(b"unstaged\r\n")
    removed.unlink()
    (repo / "notes.txt").write_text("keep me")
    index = repo / ".git/index"
    before = index.read_bytes()
    with daemon(root, "--max-workspaces", "1") as port:
        limited = Client(port, "quota")
        limited.call("start_trials", repo=str(repo), names=["a", "b"], error=507)
        assert limited.call("list_trials") == []
        limited.http.close()
    with daemon(root) as port:
        a, b = Client(port, "minimal"), Client(port, "refactor")
        assert a.tools == b.tools and "hocket_apply_trial" not in a.tools
        a.call("start_trials", repo=str(repo), names=["same", "same"], error=400)
        first, second = a.call("start_trials", repo=str(repo), names=["minimal", "refactor"])
        assert first["group"] == second["group"] and first["tree"] == second["tree"]
        assert first["id"] != second["id"] and first["revision"] != second["revision"]
        assert b.call("list_trials", group=first["group"]) == [first, second]
        for client, trial in [(a, first), (b, second)]:
            assert client.call("read_trial", **pin(trial), path=src.name)["text"] == original
            client.call("read_trial", **pin(trial), path="notes.txt", error=400)
        assert a.call("read_trial", **pin(first), path=raw.name)["text"] == "unstaged\r\n"
        a.call("read_trial", **pin(first), path=removed.name, error=400)
        a.call("read_trial", **pin(first), path="../notes.txt", error=400)
        a.call("merge_trial", **pin(first), name="unchanged", error=409)
        a.call("read_trial", id=first["id"], revision=second["revision"], path=src.name, error=404)
        minimal = original.replace(" <= ", " < ")
        other = original.replace("size <= limit", "size != limit  # '$(false)'")
        edit = a.call("edit_trial", **pin(first), patch=patch(original, minimal), idempotency_key="A")
        alternative = b.call("edit_trial", **pin(second), patch=patch(original, other))
        left, right = a.wait(edit), b.wait(alternative)
        assert a.call("edit_trial", **pin(first), patch=patch(original, minimal),
                      idempotency_key="A")["id"] == left["id"]
        a.call("edit_trial", **pin(first), patch=patch(original, minimal), error=409)
        chosen = dict(id=first["id"], revision=left["workspace"]["saved"]["revision"])
        rejected = dict(id=second["id"], revision=right["workspace"]["saved"]["revision"])
        assert a.call("read_trial", **chosen, path=src.name)["text"] == minimal
        assert b.call("read_trial", **rejected, path=src.name)["text"] == other
        assert src.read_text() == original and before == index.read_bytes()
        print("Two MCP clients edited the same uncommitted snapshot independently.")
        # A test-only barrier outside both trials. Hold the two checks open
        # while the user changes the working tree, without relying on timing.
        release = root / "continue"
        barrier = f"while [ ! -f {shlex.quote(str(release))} ]; do sleep 0.05; done; python3 -B verify.py"
        old = a.call("check_trial", **chosen, command=barrier)
        old_b = b.call("check_trial", **rejected, command=barrier)
        deadline = time.monotonic() + 10
        while not all(a.call("get_task", id=t["id"])["status"]["state"] == "running"
                      for t in (old, old_b)):
            assert time.monotonic() < deadline, "two checks did not start"
            time.sleep(.02)
        current = original.replace("in progress", "user update")
        src.write_text(current)
        (repo / "new_test.py").write_text(
            "from capacity import accepts, title\nassert title() == 'user update'\n"
            "assert not accepts(4, 3)\nprint('new regression passed')\n")
        git(repo, "add", "new_test.py")
        before = index.read_bytes()
        a.call("drop_trial", id=first["id"], error=409)
        release.touch()
        assert pin(a.wait(old)["workspace"]) == chosen
        assert pin(b.wait(old_b)["workspace"]) == rejected
        merged = pin(a.call("merge_trial", **chosen, name="checked"))
        a.call("merge_trial", **chosen, name="checked", error=409)
        b.call("edit_trial", **merged, patch=patch(minimal, original), error=409)
        diff = a.call("diff_trial", **merged)
        assert pin(diff) == merged and "+    return size < limit" in diff["diff"]
        assert "new_test.py" not in diff["diff"] and "user update" not in diff["diff"]
        b.call("review_trial", **merged, task_id=old["id"], error=409)
        cmd = "python3 -B verify.py && python3 -B new_test.py"
        failed = pin(b.call("merge_trial", **rejected, name="alternative"))
        failure = b.wait(b.call("check_trial", **failed, command=cmd), "failed")
        b.call("review_trial", **failed, task_id=failure["id"], error=409)
        check = b.wait(b.call("check_trial", **merged, command=cmd))
        assert pin(check["workspace"]) == merged
        assert "new regression passed" in a.call("get_task_logs", id=check["id"])
        approved = dict(**merged, task_id=check["id"])
        assert a.call("review_trial", **approved)["diff"] == diff["diff"]
        assert src.read_text() == current and index.read_bytes() == before
        a.http.close()
        b.http.close()
        print("Both candidates passed the original check. Only the selected merge passed the new regression.")
    with daemon(root) as port:
        reviewer = Client(port, "reviewer")
        assert reviewer.call("review_trial", **approved)["diff"] == diff["diff"]
        src.write_text(current.replace("size <= limit", "size == 0"))
        conflict = reviewer.call("merge_trial", **chosen, name="conflict", error=409)
        assert src.name in conflict["detail"] and "size == 0" in src.read_text()
        assert reviewer.call("read_trial", **chosen, path=src.name)["text"] == minimal
        assert len(reviewer.call("list_trials")) == 4
        src.write_text(current)
        apply(repo, port, approved, "approval declined", answer="no")
        apply(repo, port, approved, "tracked files changed", change=lambda: src.write_text(current + "\n"))
        assert src.read_text() == current + "\n"
        src.write_text(current)
        original_head = git(repo, "rev-parse", "HEAD").decode().strip()
        other_head = git(repo, "commit-tree", "HEAD^{tree}", "-p", "HEAD",
                         "-m", "same files").decode().strip()
        apply(repo, port, approved, "HEAD or tracked files changed",
              change=lambda: git(repo, "update-ref", "HEAD", other_head))
        assert src.read_text() == current and index.read_bytes() == before
        git(repo, "update-ref", "HEAD", original_head)
        apply(repo, port, approved, "Applied")
        assert src.read_text() == minimal.replace("in progress", "user update")
        assert (repo / "notes.txt").read_text() == "keep me"
        assert index.read_bytes() == before
        assert raw.read_bytes() == b"unstaged\r\n" and not removed.exists()
        assert git(repo, "show", ":capacity.py").decode() == source.replace("committed", "staged")
        print("Verified after restart. Decline, conflict and stale checkout blocked. Index and local edits preserved.")
        reviewer.call("merge_trial", **chosen, name="empty", error=409)
        add = "--- /dev/null\n+++ b/notes.txt\n@@ -0,0 +1 @@\n+candidate\n"
        new = reviewer.wait(reviewer.call("edit_trial", **chosen, patch=add, include_new=["notes.txt"]))
        collision = pin(reviewer.call("merge_trial", id=first["id"],
                                     revision=new["workspace"]["saved"]["revision"], name="new"))
        passing = reviewer.wait(reviewer.call("check_trial", **collision, command=cmd))
        apply(repo, port, dict(**collision, task_id=passing["id"]), "untracked paths")
        assert (repo / "notes.txt").read_text() == "keep me" and index.read_bytes() == before
        for trial in reviewer.call("list_trials", group=first["group"]):
            reviewer.call("drop_trial", id=trial["id"])
        assert reviewer.call("list_trials") == []
        reviewer.http.close()


def apply(repo, port, approved, expected, *, answer=None, change=None):
    # Exercise the real interactive prompt. The CLI accepts no unattended approval flag.
    master, slave = pty.openpty()
    command = [BIN / "hocket", "--server", f"http://127.0.0.1:{port}", "apply-trial",
               approved["id"], approved["revision"], "--verified-by", approved["task_id"]]
    proc = subprocess.Popen(command, cwd=repo, env=ENV, stdin=slave, stdout=slave, stderr=slave)
    output = b""
    try:
        while b"to apply without staging:" not in output:
            assert select.select([master], [], [], 5)[0], output
            output += os.read(master, 4096)
        if change:
            change()
        os.write(master, (answer or approved["revision"]).encode() + b"\n")
        rc = proc.wait(timeout=10)
        while select.select([master], [], [], .1)[0]:
            output += os.read(master, 4096)
        assert (rc == 0) == (expected == "Applied") and expected.encode() in output, output
    finally:
        if proc.poll() is None:
            proc.kill()
            proc.wait()
        os.close(master)
        os.close(slave)


if __name__ == "__main__":
    with tempfile.TemporaryDirectory() as temp:
        exercise(Path(temp).resolve())
    print("All trials retired.")
