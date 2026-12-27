"""Untimed configuration probes on the candidate executable, never on measured tasks."""
from unittest.mock import patch

import candidate as gates
from candidate import check
import recheck
import recheck_checks as previous
from recheck_checks import strict

MULTIPLE = "[include]\npath = first.inc\npath = second.inc"
SPACED = '[extensions]\nworktreeConfig = " 1"'
DISABLE = "[core]\nlogAllRefUpdates = false"
ENABLE = "[core]\nlogAllRefUpdates = true"
# Common config tail, additional files in .git, expected result per creation.
EXTRA = {
    "two-sources": (MULTIPLE, {"first.inc": ENABLE, "second.inc": DISABLE}, "cli"),
    "two-sources-invalid": (MULTIPLE, {"first.inc": ENABLE,
                                       "second.inc": "[core]\nlogAllRefUpdates = 2g"}, "failed"),
    "direct": ("[extensions]\nworktreeConfig = true", {"config.worktree": DISABLE}, "gix"),
    "spaced": (SPACED, {"config.worktree": DISABLE}, "cli"),
    "spaced-invalid": (SPACED, {"config.worktree": "[user]\nuseConfigOnly = oops"}, "failed"),
    "directory": ("[include]\npath = refs", {}, "failed"),
    "linked-directory": ('[includeIf "gitdir:**/.git/worktrees/**"]\npath = refs', {}, "failed"),
}
PROBES = previous.PROBES + [("candidate", "auto", k) for k in EXTRA]


def job(i):
    role, backend, variant = PROBES[i]
    return dict(role=role, backend=backend, variant=variant, debug=role == "candidate")


async def probe(root, binary, result):
    variant = result["variant"]
    if variant not in EXTRA:
        return await recheck.probe(root, binary, result)

    import identity_run
    tail, files, _ = EXTRA[variant]
    git = root/"fixture/.git"
    sidecars = {git/k: (v+"\n").encode() for k, v in files.items()}
    prepare, start = identity_run.prepare, identity_run.RepairExecutor.start
    source = {}

    def fixture(*args):
        commit = prepare(*args)
        source["log"] = (git/"logs/HEAD").read_bytes()
        for path, data in sidecars.items():
            with path.open("xb") as out:
                out.write(data)
        return commit

    async def command(executor, ticket, spec, row):
        # Require positive evidence of the linked Git directory as well
        # as the disabled log. Only the successful probes can enter here.
        spec["commands"][0] += (' && d=$(/usr/bin/git rev-parse --absolute-git-dir)'
                                ' && test -f "$d/HEAD" && test ! -e "$d/logs/HEAD"')
        return await start(executor, ticket, spec, row)

    # Reuse the isolated config injection/restore and CLI status recorder.
    with patch.object(identity_run, "prepare", fixture), \
         patch.object(identity_run.RepairExecutor, "start", command), \
         patch.dict(recheck.INVALID, {variant: tail}):
        await recheck.probe(root, binary, result)
    result.update(source_log_unchanged=(git/"logs/HEAD").read_bytes() == source["log"],
                  sidecars_unchanged=all(p.read_bytes() == v for p, v in sidecars.items()),
                  disabled_checked=True if result["terminal"] == "completed" else None)


def functional(r, i):
    if i < len(previous.PROBES):
        return previous.functional(r, i)
    spec = job(i)
    bucket = EXTRA[spec["variant"]][2]
    good, fallback = bucket != "failed", bucket != "gix"
    check(strict({k: r[k] for k in spec}, spec)
          and strict(r["initial_fixture"], gates.prior.environment(False))
          and strict(r["installed"], gates.inputs()[1]), "probe fixture")
    check(all(r[k] is True for k in ("sent", "acknowledged", "closed", "clear", "read_back",
          "cleanup", "config_unchanged", "source_log_unchanged", "sidecars_unchanged"))
          and r["entered"] is r["artifact"] is good
          and r["terminal"] == ("completed" if good else "failed")
          and r["failure"] == (None if good else "both-failed")
          and r["disabled_checked"] is (True if good else None)
          and strict(r["daemon_exit"], 0), "configuration probe lifecycle")
    expected = [[1, "primary", not fallback]]
    if fallback:
        expected.extend([[1, "create-warning", False], [1, "fallback", good]])
    counts = {k: int(k == bucket) for k in ("gix", "cli", "failed", "unknown")}
    check(strict(r["order"], expected) and strict(r["created"], counts)
          and strict(r["create_events"], {k: [1]*v for k, v in counts.items()})
          and strict(r["fallbacks"], dict(create=int(fallback), head_reflog=0, remove=0, unknown=0))
          and strict(r["fallback_permits"], dict(create=[1]*fallback, remove=[])), "attempt sequence")
    adds, other = r["cli_add"], r["other_git_errors"]
    if good:
        check(strict(adds, [0] if fallback else []) and other == [], "CLI create evidence")
    else:
        check((strict(adds, [128]) or (adds == [] and 128 in other))
              and all(type(n) is int and n > 0 for n in other), "unverified Git failure")
    return bucket
