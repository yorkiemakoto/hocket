"""Local admission for SERIES.md. A build binding alone cannot start the series."""
import hashlib
import json
from pathlib import Path
import re

import candidate as gates
from candidate import HERE, ROOT, check, digest_file
import candidate_probe as legacy
import recheck_gate as old
from recheck_checks import strict

REGISTRATION = "364f1aea3ba2a95c50e34ede5fdb4ac85f1941a2"
LOCK = "0c7d5534919abdc57b9ac29180fb3c0b859b7ebf614df656247baf1d08e8d228"
THIRD = "7cf197569708b48c15eb258e95f022dad748d1e0"
CANDIDATE = "cebe20a1413f13326bcad874a827390e5d64d89f"
RUNTIME_REVIEW = "97532dd66dbf5bb83ce6b2cea679732e90927b1b8ab3fc15c6a218e30ed5a85e"
SUPERVISOR_REVIEW = "baf34b8b100d7be8e31f5eec7f9c8bb66062b1b970fce242aff3919e065a9598"
PIN = HERE/"series-pin.json"
APPROVAL = (HERE/"series-approval.json").relative_to(ROOT).as_posix()
SCRIPTS = old.SCRIPTS + ("series_gate.py", "series_probe.py", "series_run.py",
                         "series_audit.py", "test_series_run.py")


def read(path):
    return json.loads(path.read_bytes())


def registration():
    path = HERE/"series.lock.json"
    check(digest_file(path) == LOCK, "wrong release lock")
    lock = read(path)
    check(lock["protocol"] == digest_file(HERE/"SERIES.md")
          and lock["supervisor"] == digest_file(HERE/"session_guard.py")
          and lock["dependencies"] == gates.LOCK_SHA
          and lock["baseline"] == old.registration()["baseline"], "registration drift")
    return lock


def chain(lock):
    line = [lock["baseline"], *lock["ancestors"], lock["candidate"]]
    check([v["commit"] for v in line] == [gates.prior.RUNTIME, gates.CANDIDATE, old.SECOND,
                                          THIRD, CANDIDATE]
          and len({v["sha256"] for v in line}) == len(line)
          and all(p["commit"] == c["parent"] for p, c in zip(line, line[1:])), "release chain")
    for item in line:
        rev = item["commit"]
        check(gates.git("show", "-s", "--format=%P %T", rev).decode().split()
              == [item["parent"], item["tree"]]
              and hashlib.sha256(gates.git("show", rev+":Cargo.lock")).hexdigest() == lock["cargo"],
              "wrong ancestry, tree or Cargo.lock")


def binding(driver, tree):
    lock = registration()
    files = [HERE/name for name in SCRIPTS] + [ROOT/"sdk/python"/name for name in
             ("README.md", "src/hocket/py.typed")]
    return dict(registration=REGISTRATION, lock=LOCK, driver=driver, tree=tree,
                scripts={p.relative_to(ROOT).as_posix(): digest_file(p) for p in files},
                inherited=gates.prior.inputs(), releases={k: lock[k] for k in ("baseline", "candidate")},
                excluded=[item["commit"] for item in lock["ancestors"]], approval_required=True)


def parent(rev):
    check(re.fullmatch("[0-9a-f]{40}", rev), "expected one full commit")
    return gates.git("show", "-s", "--format=%P", rev).decode().strip()


def changes(before, after):
    return gates.git("diff", "--name-only", before, after).decode().splitlines()


def driver_gate(checkout, pair):
    check(gates.git("rev-parse", "HEAD").decode().strip() == checkout, "wrong binding checkout")
    check(not gates.git("status", "--porcelain", "--untracked-files=normal"), "dirty checkout")
    check(digest_file(pair/"manifest.json") == digest_file(PIN), "wrong local manifest")
    pin = read(PIN)
    driver = pin["driver"]
    check(parent(checkout) == driver and parent(driver) == REGISTRATION
          and parent(REGISTRATION) == registration()["history"]
          and changes(driver, checkout) == [PIN.relative_to(ROOT).as_posix()], "wrong driver chain")
    tree = gates.git("rev-parse", driver+"^{tree}").decode().strip()
    check(strict(pin, binding(driver, tree)), "wrong file or pin")
    return pin


def approval(args, *, reserve):
    """The approval object, reviews and exact qualification are intentionally separate."""
    check(args.approval and args.evidence, "no separate launch approval")
    evidence = parent(args.approval)
    check(parent(evidence) == args.checkout and changes(evidence, args.approval) == [APPROVAL]
          and all(p.startswith("docs/repair-series/") or p == "docs/repair-series.md"
                  for p in changes(args.checkout, evidence)), "approval history")
    sums = gates.git("show", evidence+":docs/repair-series/SHA256SUMS")
    check((args.evidence/"SHA256SUMS").read_bytes() == sums, "wrong qualification")
    reviews = [args.pair/(role+"-review.md") for role in ("runtime", "driver")]
    check(all(p.is_file() and p.stat().st_size for p in reviews)
          and [digest_file(p) for p in reviews] == [RUNTIME_REVIEW, SUPERVISOR_REVIEW],
          "wrong independent reviews")
    required = dict(scope="one-w4-series", checkout=args.checkout, candidate=CANDIDATE,
                    evidence=hashlib.sha256(sums).hexdigest(),
                    runtime_review=digest_file(reviews[0]), driver_review=digest_file(reviews[1]))
    check(strict(json.loads(gates.git("show", args.approval+":"+APPROVAL)), required),
          "approval mismatch")
    marker = args.pair/"series-started"
    token = args.approval+"\n"+str(args.output.resolve())+"\n"
    if reserve:
        import series_audit
        series_audit.audit(args.evidence, args.checkout)
        with marker.open("x") as handle:
            handle.write(token)
    else:
        check(marker.read_text() == token, "missing reservation")


def admit(args, *, reserve=False):
    if args.mode == "full":
        check(args.approval and args.evidence, "no separate launch approval")
    pin = driver_gate(args.checkout, args.pair)
    lock = registration()
    chain(lock)
    deps, _ = gates.inputs()
    gates.plan()
    legacy.environment(deps)
    gates.check_wheels(args.wheels, deps["wheels"])
    if args.mode == "full":
        approval(args, reserve=reserve)
    old.releases(lock, args.pair, args.baseline, args.candidate)
    return pin


def installed(wheels):
    import hocket
    info = old.installed(wheels)
    check((Path(hocket.__file__).parent/"py.typed").read_bytes()
          == (ROOT/"sdk/python/src/hocket/py.typed").read_bytes(), "installed SDK marker")
    return info
