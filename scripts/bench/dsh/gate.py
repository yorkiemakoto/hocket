import os, sys, json, tempfile, subprocess as sp, re
from pathlib import Path

junit = len(sys.argv) == 4 and sys.argv[2] == "junit"
root = Path(sys.argv[3]).resolve() if junit else Path(__file__).resolve().parent
n = sys.argv[1]
d = json.loads((root / "state" / (n + ".json")).read_text())
check = root.parent / "checks/bin/python"
cwd = Path.cwd().resolve()
assert cwd.is_relative_to(root), cwd
assert not (cwd / "src").is_symlink()
prefix = cwd / "src" if d["repo"] != "pydata/xarray" else cwd
tests = d["fail"] + d["guard"]
if junit or sys.argv[2:] == ["audit"]:
    tests += d["held"]
with tempfile.TemporaryDirectory(dir=root / "tmp") as scratch:
    out = Path(scratch)
    for p in [cwd, prefix, root, out]:
        assert re.fullmatch("[a-zA-Z0-9_./-]+", str(p))
    profile = f"""(version 1)
(deny default)
(allow process-exec (subpath "/Library/Developer/CommandLineTools") (subpath "/System/Library/Frameworks") (literal "/usr/bin/python3") (subpath "{root.parent}/checks"))
(allow process-fork)
(allow sysctl-read)
(allow file-map-executable)
(allow file-read* (subpath "/usr") (subpath "/Library/Apple") (subpath "/private/var/db/dyld") (subpath "/private/var/db/timezone"))
(allow mach-lookup)
(allow file-read-metadata)
(allow file-read* (literal "/"))
(allow file-read* (subpath "/System") (subpath "/usr/lib") (subpath "/usr/share") (subpath "/dev") (subpath "/Library/Developer/CommandLineTools") (subpath "/private/etc") (subpath "{root.parent}/checks") (subpath "{cwd}") (subpath "{out}"))
(allow file-write* (literal "/dev/null") (subpath "{out}"))
(deny network*)"""
    env = {
        "HOME": scratch,
        "TMPDIR": scratch,
        "LANG": "en_US.UTF-8",
        "PATH": str(check.parent) + ":/usr/bin:/bin",
        "PYTEST_DISABLE_PLUGIN_AUTOLOAD": "1",
        "PYTHONHASHSEED": "0",
        "PYTHONPATH": str(prefix),
        "PYTHONDONTWRITEBYTECODE": "1",
        "PYTHONNOUSERSITE": "1",
        "PYTEST_ADDOPTS": "",
        "OPENBLAS_NUM_THREADS": "1",
        "OMP_NUM_THREADS": "1",
        "VECLIB_MAXIMUM_THREADS": "1",
        "HYPOTHESIS_STORAGE_DIRECTORY": scratch,
    }
    args = [
        str(check),
        "-B",
        "-W",
        "ignore",
        "-m",
        "pytest",
        "-q",
        "-p",
        "no:cacheprovider",
        "-o",
        "addopts=",
        "-o",
        "filterwarnings=",
        "--tb=short",
        "--disable-warnings",
        "-vv",
        "--color=no",
        *(["-p", "pytester"] if d["repo"] == "pytest-dev/pytest" else []),
        *tests,
    ]
    if junit:
        args.append("--junitxml=" + str(out / "actual.xml"))
    result = sp.run(
        (
            args
            if sys.argv[2:] == ["dsh"]
            else ["/usr/bin/sandbox-exec", "-p", profile, *args]
        ),
        env=env,
        stdout=sp.PIPE,
        stderr=sp.STDOUT,
        timeout=34,
    )
    if junit:
        from xml.etree import ElementTree

        suite = ElementTree.parse(out / "actual.xml")
        cases = suite.findall(".//testcase")
        passed = (
            result.returncode == 0
            and len(cases) == len(tests)
            and not any(
                suite.findall(".//" + kind) for kind in ("failure", "error", "skipped")
            )
        )
        print(json.dumps(dict(passed=passed, count=len(cases))))
        sys.exit(0)
    body = result.stdout.decode("utf8", "replace")
    outcomes = []
    for test in tests:
        matches = re.findall(
            r"^" + re.escape(test) + r"\s+(PASSED|FAILED|ERROR|SKIPPED|XFAIL|XPASS)\b",
            body,
            re.M,
        )
        outcomes.append(matches[0].lower() if len(matches) == 1 else "unknown")
    ok = result.returncode == 0 and outcomes.count("passed") == len(tests)
    if not ok and "unknown" in outcomes:
        print(body[-1800:])
    print(
        "CHECK_RESULT",
        json.dumps(dict(exit=result.returncode, ok=ok, outcomes=outcomes)),
    )
    sys.exit(0 if ok else 1)
