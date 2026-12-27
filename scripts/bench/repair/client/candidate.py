"""Offline plan and release gates for CANDIDATE.md. No load launcher."""
import argparse
import hashlib
import json
from pathlib import Path
import subprocess
import sys

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))
import identity_plan as prior
from identity_plan import ROOT, check, digest_file
import identity_report
import verify

REGISTRATION = "f1787416ae9561d0cd7a1b8853b9d8b6d630d840"
LOCK_SHA = "80aeb7adc8adace7713b9a8fe2f3777f6ac3dbfa468c7ce0a43422c5bd7fcca8"
RULES_SHA = "51364facf035110cc37d18897c5118edecba656bbcd2de3c4815644108d44a77"
BUILD = ROOT/"docs/repair-paired/build.txt"
CANDIDATE = "c761cda6db3e895c9fd8a486c5cc6f1554f7b5b6"
PAIR_SHA = "a6dda85a96835f9e8d92bbc8a6b503b5c49e4b8cecbc41679ed629a1af42dd6b"
ENV = dict(PATH="/usr/bin:/bin", LANG="C", GIT_CONFIG_NOSYSTEM="1", GIT_CONFIG_GLOBAL="/dev/null")


def inputs():
    path = HERE/"candidate.lock.json"
    check(digest_file(path) == LOCK_SHA and digest_file(HERE/"CANDIDATE.md") == RULES_SHA,
          "registration changed")
    lock = json.loads(path.read_bytes())
    return lock, reference(lock)


def reference(lock):
    ref = ROOT/"docs/repair-identity/series.json"
    check(ref.is_file() and BUILD.is_file(),
          "Historical inputs required. See scripts/bench/repair/README.md for the pinned export.")
    check(digest_file(ref) == lock["reference_sha256"], "reference changed")
    old = json.loads(ref.read_bytes())
    check(old["inputs"] == prior.inputs() and old["installed"]["versions"] == lock["versions"]
          and digest_file(BUILD) == lock["baseline"]["build_sha256"], "shared inputs changed")
    return old["installed"]


def cell(arm, seed, n):
    runtime = dict(A="baseline", B=None, C="candidate", D="candidate")[arm]
    return dict(arm=arm, runtime=runtime, identity=arm == "D",
                case=["d" if arm == "B" else "g", n, seed, 4])


def plan():
    lock, _ = inputs()
    history = verify.source()
    windows, cells = [], []
    for seed, order in prior.BLOCKS:
        ids = verify.delays(list(range(len(history))), 1024, seed)
        digest = hashlib.sha256(json.dumps(ids, separators=(",", ":")).encode()).hexdigest()
        windows.append(dict(seed=seed, order=order, total_ms=sum(history[i] for i in ids),
                            indices_sha256=digest))
        cells.extend(cell(a, seed, 1024) for a in order)
    check(windows == lock["windows"], "replay indices or order")
    return dict(registration=REGISTRATION, lock_sha256=LOCK_SHA, windows=windows, plan=cells,
                smoke=[cell(a, 0, 8) for a in "ABDC"], baseline=lock["baseline"],
                candidate=CANDIDATE, pair_sha256=PAIR_SHA, binaries_checked=False,
                repairs=16384, stages=35984, timed_git=2560, launched=0, formal_enabled=False)


def check_wheels(folder, expected):
    actual = {p.name: digest_file(p) for p in folder.iterdir() if p.is_file() and not p.is_symlink()}
    check(actual == expected and len(actual) == len(list(folder.iterdir())), "wheel set or hash")


def check_install(installed, distributions):
    lock, expected = inputs()
    check(installed == expected, "installed SDK or dependency drift")
    packages = sorted((name.lower().replace("_", "-"), version) for name, version in distributions)
    check(packages == sorted(dict(lock["versions"], pip=lock["pip"]).items()),
          "unexpected or missing distribution")


def read_output(*cmd):
    return subprocess.check_output(cmd, env=ENV, cwd=ROOT, stderr=subprocess.DEVNULL, timeout=10)


def git(*args):
    return read_output("/usr/bin/git", *args)


def binary(path, declaration):
    check(path.is_absolute() and path.is_file() and digest_file(path) == declaration["sha256"],
          "missing or wrong binary for role")
    check(read_output(str(path), "--version").decode().strip() == declaration["version"],
          "runtime version")


def declared_pair(folder):
    lock, _ = inputs()
    check(folder is not None and (folder/"manifest.json").is_file(), "missing local pair manifest")
    check((HERE/"candidate-pair.sha256").read_text() == PAIR_SHA+"  manifest.json\n"
          and digest_file(folder/"manifest.json") == PAIR_SHA, "pair lock mismatch")
    manifest = json.loads((folder/"manifest.json").read_bytes())
    check(manifest["scope"] == "preflight-only" and manifest["registration"] == REGISTRATION
          and manifest["baseline"] == lock["baseline"]
          and manifest["candidate"]["commit"] == CANDIDATE
          and manifest["candidate"]["sha256"] != prior.BINARY, "mixed releases")
    for role in ("baseline", "candidate"):
        record = manifest[role]
        path = folder/(role+".txt")
        check(digest_file(path) == record["build_sha256"], "build record hash")
        lines = path.read_text().splitlines()
        check(lines[0] == record["commit"]
              and lines[-1] == f"{record['version']} SHA-256 {record['sha256']}", "build identity")
    return manifest


def check_pair(folder, original, candidate):
    pair = declared_pair(folder)
    check(git("rev-parse", CANDIDATE+"^").decode().strip() == prior.RUNTIME, "wrong base")
    for role, path in (("baseline", original), ("candidate", candidate)):
        record = pair[role]
        rev = record["commit"]
        lines = (folder/(role+".txt")).read_text().splitlines()
        check(git("rev-parse", rev+"^{tree}").decode().strip() == lines[1]
              and hashlib.sha256(git("show", rev+":Cargo.lock")).hexdigest()+"  Cargo.lock" == lines[2],
              "source tree or Cargo.lock")
        binary(path, record)
    return pair


def validate_smoke(data, arm, folder):
    """Candidate warning totals are observations, never a selection criterion."""
    _, installed = inputs()
    spec = cell(arm, 0, 8)
    check(data["injected"] is False and data["fixture"]["effective"] is spec["identity"]
          and data["fixture"]["local"] is spec["identity"], "fixture or injection")
    if arm != "B":
        check(set(data["fallback_permits"]) == {"create", "remove"}
              and all(type(row[data["keys"].index("permit")]) is int for row in data["rows"]),
              "warning or permit schema")
    prior.qualify(data, spec, installed, smoke=arm == "A")
    rows = verify.check_paired(data, spec["case"], verify.source(), owners=True)
    identity_report.observe(data, rows)
    verify.exported(folder)
    return len(rows)


def main():
    p = argparse.ArgumentParser(description=__doc__)
    modes = p.add_subparsers(dest="mode", required=True)
    modes.add_parser("plan")
    modes.add_parser("full")
    pair = modes.add_parser("check-pair")
    pair.add_argument("--pair", type=Path, required=True)
    pair.add_argument("--baseline", type=Path, required=True)
    pair.add_argument("--candidate", type=Path, required=True)
    args = p.parse_args()
    if args.mode == "plan":
        print(json.dumps(plan(), indent=2))
    elif args.mode == "full":
        raise SystemExit("Preflight only. Formal review and launch manifest missing. No launch.")
    else:
        print(json.dumps(check_pair(args.pair, args.baseline, args.candidate)))


if __name__ == "__main__":
    try:
        main()
    except (OSError, KeyError, TypeError, IndexError, ValueError, subprocess.SubprocessError) as e:
        raise SystemExit(str(e) if type(e) is ValueError else type(e).__name__) from None
