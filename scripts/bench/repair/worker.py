"""Common command payload. No returned text is interpreted as code."""
import os
import sys
import time

_, root, phase, index = sys.argv
start = time.clock_gettime_ns(time.CLOCK_MONOTONIC)
with open(root + "/events", "wb", buffering=0) as pipe:
    pipe.write(f"{phase} {index} {start}\n".encode())

import json

repo = root + "/fixture/"
name = ("shipping", "oversize")[int(index) % 2]
source = name + ".py"
with open(repo + source) as f:
    code = f.read()
with open(source, "w") as f:
    f.write(code)

if phase == "git":
    # Read the committed index against a private working copy of this file.
    os.execve("/usr/bin/git", ["git", "--no-optional-locks", "--git-dir=" + repo + ".git",
              "--work-tree=.", "diff", "--quiet", "HEAD", "--", source],
              {"PATH": "/usr/bin:/bin", "GIT_CONFIG_NOSYSTEM": "1",
               "GIT_CONFIG_GLOBAL": "/dev/null", "LANG": "C"})

with open(repo + "regression.py") as src, open("regression.py", "w") as dst:
    dst.write(src.read())
sys.path.insert(0, os.getcwd())
from regression import failures

job = root + "/artifacts/" + index
if phase == "read":
    broken = failures(name)
    if len(broken) != 1:
        raise ValueError("expected a single failing boundary")
    request = {"source": code, "failure": broken[0],
               "instruction": "Fix the fee boundary. Choose strict or inclusive."}
    with open(job + ".request", "w") as f:
        json.dump(request, f)
elif phase == "fix":
    # The only edits are local literals. Even an unrecognized valid JSON object fails.
    with open(job + ".answer", "rb") as f:
        answer = f.read(65)
    before, after = {
        b'{"rule":"inclusive"}': (" > ", " >= "),
        b'{"rule":"strict"}': (" >= ", " > "),
    }[answer]
    if code.count(before) != 1:
        raise ValueError("wrong repair")
    repaired = code.replace(before, after)
    with open(source, "w") as f:
        f.write(repaired)
    if failures(name):
        raise ValueError("regression")
    import difflib
    with open(job + ".patch", "w") as f:
        f.writelines(difflib.unified_diff(code.splitlines(True), repaired.splitlines(True),
                                          "a/" + source, "b/" + source))
    with open(job + ".report", "w") as f:
        json.dump({"module": name, "passed": 3, "failed": 0}, f)
else:
    raise ValueError("unknown phase")
