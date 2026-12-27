"""Versioned gates for the bounded #39 recheck. No formal releases are authorized."""
import hashlib
import json
from pathlib import Path
from zipfile import ZipFile

import candidate as gates
import candidate_probe as legacy
from candidate import HERE, ROOT, check, digest_file

REGISTRATION = "6d8d01e782885054afb66520269685353eeb8b5d"
LOCK = "0c34bb6721735ef1414907d449f6b4f3bb6c40b15f14117f1dc71d0b76ff60eb"
SECOND = "ac181b7b5b87cfefcfbfd5ca9a6d332ccecddd06"
PIN = HERE/"recheck-pin.json"
SCRIPTS = ("candidate.py", "candidate_probe.py", "candidate_events.py", "identity_report.py",
           "session_guard.py", "recheck_gate.py", "recheck.py", "recheck_checks.py")


def registration():
    path = HERE/"recheck.lock.json"
    check(digest_file(path) == LOCK, "wrong recheck lock")
    lock = json.loads(path.read_bytes())
    check(lock["scope"] == "recheck-only" and lock["protocol"] == digest_file(HERE/"RECHECK.md")
          and lock["dependencies"] == gates.LOCK_SHA, "protocol or dependency lock")
    return lock


def chain(lock):
    base, retired, candidate = (lock[k] for k in ("baseline", "retired", "candidate"))
    check(base["commit"] == retired["parent"] == gates.prior.RUNTIME
          and retired["commit"] == candidate["parent"] == gates.CANDIDATE
          and candidate["commit"] == SECOND
          and len({r["sha256"] for r in (base, retired, candidate)}) == 3, "release chain")
    for r in (base, retired, candidate):
        rev = r["commit"]
        check(gates.git("show", "-s", "--format=%P %T", rev).decode().split() == [r["parent"], r["tree"]]
              and hashlib.sha256(gates.git("show", rev+":Cargo.lock")).hexdigest() == lock["cargo"],
              "wrong parents, source or dependencies")


def binding(driver):
    """The only addition after the driver is its pin. Copy it to the private receipt directory."""
    lock = registration()
    return dict(scope="recheck-only", registration=REGISTRATION, lock=LOCK, driver=driver,
                tree=gates.git("rev-parse", driver+"^{tree}").decode().strip(),
                scripts={name: digest_file(HERE/name) for name in SCRIPTS},
                releases={role: lock[role] for role in ("baseline", "candidate")},
                formal_enabled=False, formal_excluded=[gates.CANDIDATE, SECOND])


def driver_gate(approved, folder):
    check(len(approved) == 40 and gates.git("rev-parse", "HEAD").decode().strip() == approved,
          "wrong binding checkout")
    check(not gates.git("status", "--porcelain", "--untracked-files=normal"), "dirty checkout")
    check(digest_file(folder/"manifest.json") == digest_file(PIN), "wrong local manifest")
    pin = json.loads(PIN.read_bytes())
    driver = pin["driver"]
    check(pin == binding(driver) and pin["formal_enabled"] is False, "changed pin or script")
    for child, parent in ((approved, driver), (driver, REGISTRATION),
                          (REGISTRATION, registration()["history"])):
        check(gates.git("show", "-s", "--format=%P", child).decode().strip() == parent,
              "driver ancestry")
    check(gates.git("diff", "--name-only", driver, approved).decode().splitlines()
          == [PIN.relative_to(ROOT).as_posix()], "non-pin changes")
    return pin


def releases(lock, folder, baseline, candidate):
    for role, binary in (("baseline", baseline), ("candidate", candidate)):
        item = lock[role]
        record = folder/(role+".txt")
        check(digest_file(record) == item["build_sha256"], "wrong receipt")
        lines = record.read_text().splitlines()
        check(lines[:3] == [item["commit"], item["tree"], lock["cargo"]+"  Cargo.lock"]
              and "cargo build --release --frozen --offline -p hocketd -j 2" in lines
              and lines[-1] == f"{item['version']} SHA-256 {item['sha256']}", "build mismatch")
        check(binary.is_absolute() and not binary.is_symlink() and binary.is_file()
              and digest_file(binary) == item["sha256"], "wrong executable")
    # Do not execute either file, even for --version, until both digests pass.
    for role, binary in (("baseline", baseline), ("candidate", candidate)):
        gates.binary(binary, lock[role])


def admit(args):
    pin = driver_gate(args.checkout, args.pair)
    lock = registration()
    chain(lock)
    deps, _ = gates.inputs()
    gates.plan()
    legacy.environment(deps)
    gates.check_wheels(args.wheels, deps["wheels"])
    releases(lock, args.pair, args.baseline, args.candidate)
    return pin


def installed(wheels):
    from importlib.metadata import distributions
    import measure
    packages = list(distributions())
    info = measure.installed()
    gates.check_install(info, [(d.name, d.version) for d in packages])
    # Compare installed package bytes to the actual locked input wheels.
    deps, _ = gates.inputs()
    by_name = {d.name.lower().replace("_", "-"): d for d in packages}
    for name in deps["wheels"]:
        key = name.split("-")[0].replace("_", "-")
        if key in ("setuptools", "sniffio"):  # locked wheelhouse only
            continue
        with ZipFile(wheels/name) as wheel:
            for path in wheel.namelist():
                if not path.endswith("/") and ".dist-info/" not in path:
                    check(Path(by_name[key].locate_file(path)).read_bytes() == wheel.read(path),
                          "installed dependency mismatch")
    return info
