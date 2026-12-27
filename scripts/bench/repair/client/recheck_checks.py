"""Live checks also usable without a runtime to audit the short controls."""
import json
import re

import candidate as gates
from candidate import check
import candidate_events as events
import candidate_probe as legacy

INVALID = {
    "overridden": "[user]\nuseConfigOnly = oops\nuseConfigOnly = true",
    "user-overflow": "[user]\nuseConfigOnly = 2147483648",
    "core-overflow": "[core]\nlogAllRefUpdates = 2147483648",
}
PROBES = legacy.PROBES + [("candidate", "auto", k) for k in INVALID]


def job(mode, i):
    if mode == "probe":
        role, backend, variant = PROBES[i]
        return dict(role=role, backend=backend, variant=variant, debug=role == "candidate")
    check(mode in ("smoke", "fault"), "preflight only")
    return legacy.workload(mode, i)


def strict(a, b):
    return json.dumps(a, sort_keys=True) == json.dumps(b, sort_keys=True)


def trace(logs, local, debug, result):
    """Archive only a local ordinal, operation and result, in stdout order."""
    order = result["order"] = []
    for raw in logs.splitlines():
        line = re.sub(rb"\x1b\[[0-9;]*m", b"", raw).strip()
        if events.WARNING in line:
            op, key = events.warning_key(line)
            order.append([local.get(key), op+"-warning", events.HEAD in line])
        elif events.CREATE in line:
            match = events.EVENT.search(line)
            check(match, "malformed create")
            order.append([local.get(match[1]), match[2].decode(), match[3] == b"true"])
    result.update(events.reconcile(logs, local, debug=debug))
    return result["fallbacks"]


def functional(r, i):
    spec = job("probe", i)
    variant = spec["variant"]
    bad = variant in INVALID or variant == "invalid-date"
    debug = spec["debug"]
    warn = bad or variant == "partial" or i == 2
    check(strict({k: r[k] for k in spec}, spec)
          and strict(r["initial_fixture"], gates.prior.environment(variant == "configured"))
          and strict(r["installed"], gates.inputs()[1]), "probe roles or fixture")
    check(all(r[k] is True for k in ("sent", "acknowledged", "closed", "clear", "read_back",
                                      "cleanup", "config_unchanged"))
          and r["entered"] is (not bad) and r["artifact"] is (not bad)
          and r["terminal"] == ("failed" if bad else "completed") and strict(r["daemon_exit"], 0),
          "probe lifecycle")
    # Exactly one permit per daemon. Rebuild the expected transition sequence
    # independently of the parser. A warning's last field flags HEAD/reflog.
    head = r["fallbacks"]["head_reflog"]
    check(type(head) is int and head in (0, 1)
          and (variant in INVALID or head == int(warn)), "HEAD warning subtype")
    expected = []
    if debug:
        expected.append([1, "primary", not warn])
    if warn:
        expected.append([1, "create-warning", bool(head)])
        if debug:
            expected.append([1, "fallback", not bad])
    bucket = "unknown" if not debug else "failed" if bad else "cli" if warn else "gix"
    counts = {k: int(k == bucket) for k in ("gix", "cli", "failed", "unknown")}
    check(strict(r["order"], expected) and strict(r["created"], counts)
          and strict(r["create_events"], {k: [1]*v for k, v in counts.items()} if debug else None)
          and strict(r["fallbacks"], dict(create=int(warn), head_reflog=head,
                                          remove=0, unknown=0))
          and strict(r["fallback_permits"], dict(create=[1]*int(warn), remove=[])), "create evidence")
    adds, other = r["cli_add"], r["other_git_errors"]
    if bad:
        check(r["failure"] == "both-failed" and all(type(x) is int and x > 0 for x in other),
              "failure class")
        check(strict(adds, [128]) or (variant in INVALID and adds == [] and 128 in other),
              "wrong or unobserved Git failure")
    else:
        check(r["failure"] is None and not other and strict(adds, [0] if i in (0, 2, 5) else []),
              "unexpected external Git")
    return bucket


def fault(data):
    report = {}
    audit = data["audit"]
    check(strict(data["case"], gates.cell("B", 0, 8)["case"]) and data["commit"] == gates.verify.FIXTURE
          and strict(data["fixture"], gates.prior.environment(False))
          and data["installed"] == gates.inputs()[1] and strict(audit["live_after_join"], 0)
          and data["fallback_permits"] is None and not data["snapshots"], "wrong fault context")
    legacy.exercise_fault(data, report)
    ops = audit["operations"]
    first, = (e for e in ops if e["error"] not in (None, "CancelledError"))
    failed, halt = first["failed_us"], audit["halt"]["us"]
    check(all(e["begin"] < failed and (e["error"] != "CancelledError" or e["failed_us"] >= halt)
              for e in ops), "operation after failure")
    issued = {r["permit"]: r for r in gates.identity_report.receipt_map(data).values()
              if r["permit"] is not None}
    held = []
    for p in range(1, len(issued)+1):
        r = issued[p]
        start = r["dispatch"]
        check(start == r["send"] == r["ack"] and start < failed and start <= r["release"],
              "dispatch at or after failure")
        check(not failed <= r["release"] < halt, "release before halt")
        if r["suspend"] is None:
            check(all(e["end"] <= r["release"] for e in ops if e["permit"] == p),
                  "release during active operation")
        held = [t for t in held if t >= start]
        held.append(r["release"])
        check(len(held) <= 2, "permit overlap or ambiguous handoff")
    r = issued[first["permit"]]
    if r["suspend"] is None:
        check(failed <= halt <= first["end"] <= r["release"], "early return of failed permit")
    else:
        check(r["kind"] == "read" and r["release"] <= first["begin"], "invalid resume")
    report.update(last_dispatch=max(r["dispatch"] for r in issued.values()), failure=failed,
                  halt=halt, operation_end=first["end"], release=r["release"])
    return report
