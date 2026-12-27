"""Offline archive audit. No SDK, measurement imports, daemon or network."""
import argparse
import collections
import gzip
import json
import math
import sys
from pathlib import Path

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[3]
sys.path[:0] = [str(HERE), str(HERE.parent)]
import pairing
from audit import FIXTURE, check, delays, digest, exports, percentile, source

REJECTED = "1ee6477d88f715d541a0c5fa8543dcb0164fe844d36f21e91a3533c6c76a50fe"
PILOT = "73f09f2ce812834f07346cffa76ad2bac118280d958e90c146740bafd1a37e18"
CODE = "9a5235e8d78a136c0464550cf86b80135a985ddb11ed264b2fbe309ba4316e4e"
PAIRED = "abea81959d2cf0c477014bc4c1ee352c40cb308671645f3f5849eaaa0158ecee"
CURRENT = "4454f5928db7c154155eb561884d4a2cc84d277463ece1e85202adb1903545a9"
WIRED = "6d7721791f879e76b850bca098977764b1a55b2d3526c4fac94312388a5f15e9"
STOP_REVISION = "f06bd07674da1adc97c2e0c61aba5b1ccb59f67252ab6cc05b14395d63ee5e69"
DECISION = "1f817e0021dc08dbf5c05f20a69bb74d3e8059de49aee1605b588890ef0e76ca"
CROSSOVER = "ddcf19934c59a2477722ebd07b83142b9ba462b8f0adaa3a967f9aeedd830571"
PILOT_INIT = "5b0bf2610ee135d9290551cb30db9f5a432fe591e7581358f7d1755b0e85642c"
FIELDS = ("kind id source due submit receipt permit dispatch send ack watch headers first "
          "slot start exit suspend on off cleanup terminal closed done release delay_ms events "
          "notice_us state clear export ok").split()
CURRENT_FIELDS = FIELDS+["close_attempt"]
SAMPLES = "us load free driver_kib daemon_kib waiting live completed".split()


def inputs(meta):
    paths = [HERE/f for f in ("PROTOCOL.md", "bench.sh", "measure.py", "series.py", "pairing.py", "PAIRED.md")]
    paths.append(ROOT/"sdk/python/examples/repair_executor.py")
    paths += [HERE.parent/f for f in ("protocol.py", "run.py", "fair/trial.py", "fair/payload.py",
                                      "fixture/regression.py", "fixture/shipping.py", "fixture/oversize.py")]
    check(digest(b"".join(p.read_bytes() for p in paths)) == CURRENT,
          "measurement source or protocol changed")
    allowed = {"example": (REJECTED, PILOT, CODE), "full": (CODE,), "pilot": (PILOT, CODE)}
    if meta["mode"] in pairing.MODES:
        check(meta["protocol"] in (CURRENT, PAIRED, WIRED), "wrong paired driver")
        pairing.validate_build(meta)
    else:
        check(meta["protocol"] in (*allowed[meta["mode"]], STOP_REVISION, WIRED, PAIRED, CURRENT),
              "wrong series revision")
    sdk = {p.name: digest(p.read_bytes()) for p in (ROOT/"sdk/python/src/hocket").glob("*.py")}
    if meta["protocol"] in (PILOT, REJECTED):
        sdk.pop("calls.py", None)
        sdk.pop("call_queue.py", None)
        sdk["__init__.py"] = PILOT_INIT
    elif meta["protocol"] == CODE and "calls.py" in meta["installed"]["files"] and "call_queue.py" in sdk:
        # Only the module name changed after the recorded wheel. Recreate
        # its import line and verify the queue implementation byte-for-byte.
        sdk["calls.py"] = sdk.pop("call_queue.py")
        init = (ROOT/"sdk/python/src/hocket/__init__.py").read_bytes()
        sdk["__init__.py"] = digest(init.replace(b"from .call_queue import", b"from .calls import"))
    if meta["mode"] == "full":
        check(digest((HERE/"DECISION.md").read_bytes()) == meta["decision"] == DECISION,
              "decision changed")
    check(sdk == meta["installed"]["files"], "installed SDK hash mismatch")
    check(len(meta["daemon"]) == 64 and int(meta["daemon"], 16) > 0, "binary hash")
    return source()


def exported(folder):
    exports(folder)
    for i, name in enumerate(("shipping", "oversize")):
        request = json.loads((folder/f"{i}.request").read_bytes())
        check(request == dict(source=(HERE.parent/"fixture"/(name+".py")).read_text(),
              failure=([5000, 0, 499], [2000, 0, 300])[i],
              instruction="Fix the fee boundary. Choose strict or inclusive."), "wrong failing input")
        # Python structural equality alone accepts false for 0 and 3.0 for 3.
        report = json.loads((folder/f"{i}.report").read_bytes())
        check(all(type(v) is int for v in (*request["failure"], report["passed"], report["failed"])),
              "noninteger fixture or report")
        token = ("inclusive", "strict")[i]
        check((folder/f"{i}.answer").read_bytes() == ('{"rule":"'+token+'"}').encode(),
              "wrong response")


def cases(mode):
    if mode in pairing.MODES:
        return pairing.schedule(mode)
    if mode == "example":
        return [["G", 8, 0, 4]]
    if mode == "pilot":
        return [[a, 128, 0, 4] for a in "APG"]
    check(mode == "full", "unknown series")
    return [[a, 1024, i//6+1, 4] for i, a in enumerate("APGgpapgaAGPGaPpAg")] + [
        [a, 128, 0, 16] for a in "GAag"]


def plan(n):
    count = {8: 12, 128: 56, 1024: 160}[n]
    events = {}
    for i in range(count+1):
        t = i*40000 if n == 8 else min(40, i)*100000 + max(0, i-40)*250000
        events["git", i] = t
        if i and i%4 == 0:
            events["digest", i//4-1] = t + (20000 if n == 8 else 50000)
    return events


def rejected(data):
    n = data["case"][1]
    good, repairs = {}, set()
    for raw in data["rows"]:
        r = dict(zip(data["keys"], raw))
        if r.get("ok") is True and type(r.get("done")) is int:
            if r["kind"] == "git":
                good[r["id"]] = r["done"]
            if r["kind"] == "fix" and 0 <= r["id"] < n:
                repairs.add(r["id"])
    times = [good.get(i, math.inf)-t for (kind, i), t in plan(n).items() if kind == "git"]
    return (f"Rejected {data['outcome']}, Git including zero {sum(t < 1e6 for t in times)}/"
            f"{len(times)} below 1 s, p95 {percentile(times,95)} us, "
            f"{n-len(repairs)}/{n} repairs missing")


def delivery(rows, planned, sdk):
    """Keep conditional fixes in the plan even if the read never finished."""
    def count(field):
        return sum(r.get(field) is not None for r in rows)
    sent, ack = count("send"), count("ack")
    terminal = count("terminal") if sdk else None
    return dict(planned=planned, received=count("submit"), dispatched=count("dispatch"),
                sent=sent, ack=ack, terminal=terminal, unconfirmed=sent-ack,
                unresolved=ack-terminal if sdk else None, unsent=planned-sent,
                closed=count("closed") if sdk else None, verified=count("done"))


def partial_clocks(row, sdk):
    # POST can be unacknowledged, a stream can fail before a snapshot,
    # and the command can start before its create response reaches us.
    def precedes(a, b):
        if row.get(b) is not None:
            check(type(row.get(a)) is int and type(row[b]) is int and 0 <= row[a] <= row[b],
                  f"partial clock order: {a} -> {b}")

    for a, b in (("submit", "dispatch"), ("dispatch", "send"), ("send", "ack"),
                 ("send", "start"), ("start", "exit"), ("exit", "done")):
        precedes(a, b)
    if not sdk:
        for a, b in (("ack", "slot"), ("slot", "start"), ("exit", "cleanup"),
                     ("cleanup", "done"), ("exit", "suspend"), ("suspend", "on"), ("on", "off")):
            precedes(a, b)
        if row["send"] is not None:
            check(row["dispatch"] == row["send"] == row["ack"], "native dispatch")
        if row["suspend"] is not None:
            check(row["kind"] == "read", "native suspension")
            precedes("suspend", "release")
            precedes("release", "on")
            precedes("off", "cleanup")
        elif row["release"] is not None:
            for field in ("dispatch", "slot", "start", "exit", "cleanup", "done"):
                if row[field] is not None:
                    precedes(field, "release")
        if row["done"] is not None:
            check((row["kind"] == "read") == (row["suspend"] is not None), "native wait")
        return
    for a, b in (("ack", "watch"), ("watch", "headers"), ("headers", "first"),
                 ("first", "terminal"), ("headers", "closed"), ("closed", "done"),
                 ("terminal", "done"), ("first", "suspend")):
        precedes(a, b)
    if "close_attempt" in row:
        precedes("headers", "close_attempt")
        precedes("close_attempt", "closed")
        if row["send"] is not None:
            check(row["release"] is not None, "missing permit return")
        if row["headers"] is not None:
            check(row["close_attempt"] is not None, "missing stream exit attempt")
    if row["exit"] is not None:
        precedes("exit", "terminal")
    if row["suspend"] is not None:
        check(row["kind"] == "read" and row["release"] == row["suspend"], "invalid suspension")
        for field in ("start", "exit"):
            if row[field] is not None:
                precedes(field, "suspend")
        for field in ("terminal", "close_attempt", "closed"):
            precedes("suspend", field)
    # Unlike headers, a first event or terminal may never arrive. A read
    # that already released its ticket on suspension can keep observing.
    last = "terminal" if row["terminal"] is not None else "first"
    if row[last] is not None:
        precedes(last, "close_attempt")
        precedes(last, "closed")
    if row["suspend"] is None and row["release"] is not None:
        for field in ("dispatch", "send", "ack", "watch", "headers", "first", "terminal",
                      "close_attempt", "closed", "done"):
            if row.get(field) is not None:
                precedes(field, "release")


def loss(data, case, history=None):
    path, n, seed, width = case
    expected = plan(n)
    fields = data.get("keys", FIELDS)
    check(fields in (FIELDS, CURRENT_FIELDS), "partial schema")
    sdk = path.upper() not in ("A", "D")
    rows = {}
    diagnostics = data.get("diagnostics", {})
    invalid_completed = []
    previous = 0
    permits = set()
    waits = None
    for j, raw in enumerate(data.get("rows", []), 1):
        check(len(raw) == len(fields), "partial column count")
        row = dict(zip(fields, raw))
        kind, i = key = row["kind"], row["id"]
        check(key not in rows and row["receipt"] == j and type(i) is int, "partial receipt")
        check(type(row["due"]) is int and type(row["submit"]) is int and
              0 <= row["due"] <= row["submit"] and previous <= row["submit"], "partial arrival")
        previous = row["submit"]
        if row["dispatch"] is not None:
            permit = row["permit"]
            check(type(permit) is int and permit > 0 and permit not in permits, "partial permit")
            permits.add(permit)
        if kind in ("read", "fix"):
            check(0 <= i < n and row["source"] == (i*width//n+seed)%width, "partial repair")
        else:
            check(key in expected and row["due"] == expected[key] and
                  row["source"] == (i+seed)%width, "partial short command")
        partial_clocks(row, sdk)
        check((row["ok"] is True) == (row["done"] is not None), "partial result")
        if sdk:
            terminal = row["state"] in ("completed", "failed", "cancelled")
            check(terminal == (row["terminal"] is not None), "partial terminal")
            # The executor stores sanitized hints (including "unknown")
            # for error-bearing completions, even with clear leases.
            if row["state"] == "completed" and (
                    row["clear"] is not True or str(j) in diagnostics):
                check(row["ok"] is not True, "invalid completed marked successful")
                invalid_completed.append(row["terminal"])
        if row["ok"] is True:
            check(row["submit"] <= row["start"] <= row["exit"] <= row["done"]
                  and type(row["release"]) is int
                  and (not sdk or (type(row["events"]) is int and row["events"] >= 1
                       and type(row["notice_us"]) is int and row["clear"] and row["state"] == "completed"
                       and row["closed"] <= row["done"])), "invalid partial success")
            if kind == "read":
                if waits is None:
                    waits = delays(history if history is not None else source(), n, seed or 81000)
                check(row["due"] == 0 and type(row["delay_ms"]) is int and row["delay_ms"] == waits[i],
                      "partial replay")
            if kind == "fix":
                check(type(row["export"]) is int and row["export"] == i%2
                      and rows.get(("read", i), {}).get("ok") is True
                      and row["due"] == rows["read", i]["done"], "partial export")
        rows[key] = row
    all_stages = delivery(list(rows.values()), 2*n+len(expected), sdk)
    shorts = delivery([row for key, row in rows.items() if key in expected], len(expected), sdk)
    stops = [r["terminal"] for r in rows.values() if r["state"] in ("failed", "cancelled")]
    stops.extend(invalid_completed)
    after_failure = sorted(r["permit"] for r in rows.values()
                           if stops and r["send"] is not None and r["send"] > min(stops))
    halt = data.get("audit", {}).get("halt")
    if fields == CURRENT_FIELDS:
        if path.upper() == "D" and all_stages["dispatched"]:
            audit = data["audit"]
            entered = sum(r["start"] is not None for r in rows.values())
            # An early failure can precede the first successful Git operation.
            # Once a dependent milestone exists its counter must also exist.
            check(audit.get("live_after_join") == 0, "missing native cleanup")
            for name, minimum, maximum in (
                    ("git_add", entered, all_stages["sent"]),
                    ("git_remove", all_stages["verified"], entered)):
                if minimum or name in audit:
                    check(type(audit.get(name)) is int and minimum <= audit[name] <= maximum,
                          "inconsistent partial Git counter")
            if data["outcome"] == "ValueError" and all_stages["verified"] < all_stages["sent"]:
                check(halt and halt["error"] == "ValueError", "missing native halt")
        if halt:
            check(halt["sent"] == all_stages["sent"] and halt["issued"] == all_stages["dispatched"]
                  and all(r[k] is None or r[k] <= halt["us"] for r in rows.values()
                          for k in ("dispatch", "send")), "dispatch after stop")
        check(not stops or (halt and not after_failure), "missing or late stop")
        if sdk and rows:
            check(data["audit"]["live_after_join"] == 0 and
                  data["audit"]["unconfirmed_closes"] == sum(
                      r["headers"] is not None and r["closed"] is None for r in rows.values()),
                  "inconsistent cleanup")
    repairs = [r["done"] for r in rows.values() if r["kind"] == "fix" and r["ok"] is True]
    end_busy = max(repairs) if len(repairs) == n else math.inf

    def distribution(kind, actual=False, busy=False, endpoint="done"):
        values = []
        for key, due in expected.items():
            if key[0] != kind or key == ("git", 0) or (busy and due >= end_busy):
                continue
            r = rows.get(key, {})
            values.append(r[endpoint]-(r["submit"] if actual else due)
                          if r.get(endpoint) is not None else math.inf)
        return values
    zero = rows.get(("git", 0), {})
    stamps = [r[k] for r in rows.values() for k in
              "submit dispatch send ack watch headers first slot start exit on off cleanup "
              "terminal close_attempt closed done release".split() if type(r.get(k)) is int]
    stamps.extend(s[0] for s in data.get("samples", []))
    return dict(case=case, outcome=data["outcome"], timed=distribution("git"),
                actual=distribution("git", True), digest=distribution("digest"),
                busy=distribution("git", busy=True), busy_actual=distribution("git", True, True),
                entry=distribution("git", False, True, "start"),
                actual_entry=distribution("git", True, True, "start"),
                zero=zero.get("done") if zero.get("ok") else None, permit=zero.get("permit"),
                missing=sum(rows.get(key, {}).get("submit") is None for key in expected),
                late=sum((rows.get(key, {}).get("submit") or 0) > t+10000 for key, t in expected.items()
                         if key[0] == "git" and key[1]),
                incomplete=sum(rows.get(key, {}).get("ok") is not True for key in expected),
                first_missing=sum(rows.get(("read", i), {}).get("start") is None for i in range(n)),
                repairs=sum(rows.get(("fix", i), {}).get("ok") is True for i in range(n)),
                failures=len(stops), invalid_completed=len(invalid_completed),
                failed=sum(r["state"] == "failed" for r in rows.values()),
                cancelled=sum(r["state"] == "cancelled" for r in rows.values()),
                unconfirmed_closes=sum(r["headers"] is not None and r["closed"] is None
                                       for r in rows.values()) if sdk else None,
                stages=all_stages, short=shorts, after_failure=after_failure,
                last=max(stamps, default=None), diagnostics=data.get("diagnostics", {}))


def validate(data, case, history):
    path, n, seed, width = case
    sdk = path.upper() not in ("A", "D")
    check(data["outcome"] == "complete", rejected(data))
    check(not data.get("diagnostics"), "success with error diagnostics")
    check(data["case"] == case and data["commit"] == FIXTURE and data["keys"] in (FIELDS, CURRENT_FIELDS)
          and data["removed"] is True and 1 <= data["peak_live"] <= 32, "cell metadata")
    expected = plan(n)
    waits = delays(history, n, seed or 81000)
    bound = {8: 60, 128: 120, 1024: 300}[n]*1000000
    count = 2*n + len(expected)
    check(len(data["rows"]) == count, "incomplete stage count")
    records, checks = {}, []
    prev = 0
    for j, row in enumerate(data["rows"], 1):
        check(len(row) == len(data["keys"]), "field count")
        r = dict(zip(data["keys"], row))
        kind, i = key = r["kind"], r["id"]
        check(type(i) is int and key not in records and r["receipt"] == j and r["ok"] is True,
              "receipt or outcome")
        check(prev <= r["submit"] and 0 <= r["due"] <= r["submit"] <= r["dispatch"] <=
              r["send"] <= r["ack"] <= r["done"] <= bound and
              r["send"] <= r["start"] <= r["exit"] <= r["done"], "clock order")
        prev = r["submit"]
        if j <= n+1:
            check(key == (("read", j-1) if j <= n else ("git", 0)), "initial submissions")
        if kind in ("read", "fix"):
            check(0 <= i < n and r["source"] == (i*width//n+seed)%width, "repair owner")
            if kind == "read":
                check(r["due"] == 0 and r["delay_ms"] == waits[i], "historical delay")
            else:
                check(r["due"] == records["read", i]["done"] and type(r["export"]) is int
                      and r["export"] == i%2, "fix dependencies")
        else:
            check(key in expected and r["due"] == expected[key] and r["source"] == (i+seed)%width,
                  "short command schedule")
            checks.append(key)
        if sdk:
            check(r["ack"] <= r["watch"] <= r["headers"] <= r["first"] <= r["terminal"]
                  <= r["closed"] <= r["done"] and r["exit"] <= r["terminal"]
                  and r["state"] == "completed" and r["clear"] is True and r["events"] >= 1
                  and type(r["notice_us"]) is int, "incomplete SDK path")
            if data["keys"] == CURRENT_FIELDS:
                check(r["terminal"] <= r["close_attempt"] <= r["closed"], "stream exit")
            check(r["slot"] is None or r["first"] <= r["slot"] <= r["terminal"], "SSE slot")
        else:
            check(r["dispatch"] == r["send"] == r["ack"] <= r["slot"] <= r["start"]
                  and r["exit"] <= r["cleanup"] <= r["done"] and all(r[k] is None for k in
                  ("events", "notice_us", "clear", "watch", "headers", "first", "state",
                   "terminal", "closed")), "asyncio path")
        if kind == "read" and r["suspend"] is not None:
            check(r["exit"] <= r["suspend"] <= r["release"] <= r["done"], "suspension")
            if not sdk or r["on"] is not None:
                check(r["suspend"] <= r["on"] <= r["off"] <= r["done"], "stream interval")
        else:
            check(r["done"] <= r["release"] and r["suspend"] is None and
                  r["on"] is None and r["off"] is None, "permit release")
            check(sdk or kind != "read", "local wait missing")
        if kind != "read":
            check(r["delay_ms"] is None, "unexpected delay")
        check(kind == "fix" or r["export"] is None, "unexpected artifact")
        records[key] = r
    check(checks == list(expected), "missing or reordered check")
    ordered = sorted(records.values(), key=lambda r: r["permit"])
    prev = records["git", 0]["submit"]
    leases, live, origins = [], [], collections.defaultdict(list)
    for j, r in enumerate(ordered, 1):
        t = r["dispatch"]
        check(r["permit"] == j and prev <= t, "dispatch or overlapping POST")
        prev = r["ack"] if sdk else t
        leases = [x for x in leases if x > t]+[r["release"]]
        live = [x for x in live if x > t]+[r["done"]]
        check(len(leases) <= 2 and len(live) <= data["peak_live"], "concurrency")
        lane = (r["source"], r["kind"] if r["kind"] in ("read", "fix") else "singleton")
        if width == 1 and r["kind"] == "read":
            lane += (r["id"]//(n//4),)
        origins[lane].append(r["receipt"])
    check(all(x == sorted(x) for x in origins.values()), "within-call or continuation order")
    audit = data["audit"]
    if path.upper() == "D":
        check(audit["git_add"] == audit["git_remove"] == count, "incomplete Git checkout cycle")
    if data["keys"] == CURRENT_FIELDS:
        check("halt" not in audit and audit["live_after_join"] == 0 and (not sdk or
              audit["daemon_exit"] == audit["unconfirmed_closes"] == 0), "incomplete teardown")
    check(audit["clean_source"] and audit["trees_clear"] and bool(audit.get("read_back")) == sdk
          and max(r["done"] for r in ordered) <= audit["checked_us"] <= audit["shutdown_us"]
          <= data["removed_us"], "verification or cleanup")
    check(data["samples"] and data["sample_keys"] == SAMPLES, "missing telemetry")
    prev, high = -1, 0
    for t, load, free, driver, daemon, waiting, live, done in data["samples"]:
        high = high+1 if load > 18 else 0
        check(prev < t <= bound and 0 <= load and high < 30 and free > 8*1024**3
              and driver > 0 and (daemon > 0) == sdk and driver+daemon < 512*1024
              and 0 <= waiting <= count and 0 <= live <= data["peak_live"]
              and 0 <= done <= n+len(expected), "sample or guard")
        prev = t
    return records


def operations(data, rows, *, guarded=True):
    """Audit new CLI events without inferring missing exit codes on cancellation."""
    audit = data["audit"]
    journal = audit["operations"]
    issued = {r["permit"]: r for r in rows.values() if r["permit"] is not None}
    groups = collections.defaultdict(list)
    order = ["add", "setup", "command", "output", "remove", "result"]
    last_git = previous = 0
    errors = []
    halt = audit.get("halt")
    for seq, e in enumerate(journal, 1):
        row = issued[e["permit"]]
        op = e["op"]
        check(e["seq"] == seq and (e["kind"], e["id"]) == (row["kind"], row["id"])
              and row["slot"] <= e["begin"] <= e["end"] and previous <= e["begin"]
              and (not halt or e["begin"] <= halt["us"]), "operation or stop order")
        previous = e["begin"]
        for peer in e["peers"]:
            check(0 < peer < seq and journal[peer-1]["end"] >= e["begin"], "invalid peer")
        if op in ("add", "remove"):
            check(row["slot"] <= e["ready"] <= e["begin"] and
                  (not guarded or last_git <= e["begin"]), "registry overlap")
            last_git = e["end"]
        if e["error"] is not None:
            errors.append(e)
            for peer in e["at_failure"]:
                check(1 <= peer <= len(journal) and peer != seq
                      and journal[peer-1]["begin"] <= e["failed_us"] <= journal[peer-1]["end"],
                      "invalid failure peer")
            check(e["begin"] <= e["failed_us"] <= e["end"] and row["done"] is None
                  and (halt or e["error"] == "CancelledError"), "inconsistent operation failure")
            if e["code"] is not None:
                check(type(e["code"]) is int and e["code"] != 0 and
                      (op == "command" or (op in ("add", "remove") and e.get("git"))),
                      "inconsistent error code")
        elif op in ("add", "remove", "command"):
            check(type(e["code"]) is int and e["code"] == 0, "invalid exit code")
        groups[e["permit"]].append(op)
    if errors and halt and halt["error"] != "CancelledError":
        check(any(e["failed_us"] <= halt["us"] and e["error"] == halt["error"] for e in errors)
              or all(e["error"] == "CancelledError" for e in errors), "late failure report")
    for permit, row in issued.items():
        ops = groups[permit]
        check(ops == order[:len(ops)] and (row["done"] is None or ops == order),
              "incomplete or repeated operations")
    for op in ("add", "remove"):
        check(audit.get("git_"+op, 0) == sum(e["op"] == op and e["error"] is None
                                           for e in journal), "incorrect operation count")


def check_paired(data, case, history, *, owners, journal=True):
    rows = validate(data, case, history)
    check(data["audit"]["registrations_clear"] is True, "residual registration")
    if owners:
        check(data["audit"]["owners_clear"] is True, "residual ownership")
    if journal and case[0].upper() == "D":
        check("operations" in data["audit"], "missing CLI journal")
        operations(data, rows)
    return rows


def unknown_loss(data, case):
    # No reliable child reply. Latencies still have their full denominators,
    # but absence of evidence cannot establish any delivery or cleanup count.
    record = loss(dict(outcome=data["outcome"]), case)
    for scope in ("stages", "short"):
        for k in record[scope]:
            if k != "planned":
                record[scope][k] = None
    for k in ("repairs", "first_missing", "failed", "cancelled", "invalid_completed",
              "failures", "missing", "incomplete", "late", "unconfirmed_closes", "after_failure"):
        record[k] = None
    record["missing_report"] = data["missing_report"]
    return record


def check_auto_stop(data, record):
    check(data["outcome"] == "ValueError" and record["failures"] and
          record["diagnostics"], "wrong auto stop")
    # Older wheels did not capture either cleanup field.
    if data["keys"] == CURRENT_FIELDS:
        check(data["audit"].get("daemon_exit") == 0 and
              data["audit"].get("unconfirmed_closes") == 0, "unsafe auto stop")


def verify(folder, prior=None):
    meta = json.loads((folder/"series.json").read_bytes())
    history, sequence = inputs(meta), cases(meta["mode"])
    seen, last, losses = [], 0, []
    auto_stop = None
    last_stop = False
    files = set()
    if (folder/"cross.json").exists():
        prior = prior or ROOT/"docs/repair-client"
        check(not (prior/"cross.json").exists(), "nested crossover")
        info = json.loads((folder/"cross.json").read_bytes())
        parent, _ = verify(prior)
        check(info["prior"] == digest((prior/"series.json").read_bytes()) and
              info["protocol"] == CROSSOVER == digest((HERE/"CROSSOVER.md").read_bytes()
              +(HERE/"cross.py").read_bytes()) and parent["state"] == "auto-rejected",
              "wrong crossover source or parent")
        check(all(parent[k] == meta[k] for k in ("daemon", "driver", "payload", "installed",
              "system", "machine", "cpu", "kernel", "protocol", "decision")), "different host or SDK")
        check([t["case"][0] for t in parent["order"] if t["case"][1:] == [128, 0, 16]
               and t["outcome"] == "complete"] == ["A", "a"], "missing A/a")
        last = max(x.get("end", 0) for x in parent["order"])
        sequence = [[a, 128, 0, 16] for a in "pP"]
        meta["mode"] = "crossover"
    for j, entry in enumerate(meta["order"]):
        name = f"cell-{j+1:02}.json.gz"
        check(j < len(sequence) and entry["case"] == sequence[j], "serial order")
        if auto_stop and entry["case"][0].upper() == "G":
            check(entry["outcome"] == "not-started", "auto retried")
            losses.append(loss(entry, entry["case"]))
            continue
        files.add(name)
        data = json.loads(gzip.decompress((folder/name).read_bytes()))
        check(entry["case"] == sequence[j] and last <= entry["start"] < entry["end"]
              and entry["free"] >= 10*1024**3 and entry["load"] <= 8 and
              data["case"] == entry["case"] and data["outcome"] == entry["outcome"],
              "order, resources or environment")
        last = entry["end"]
        if "missing_report" in data:
            check(meta["protocol"] in (PAIRED, CURRENT) and meta["state"] == "arm-stop"
                  and j == len(meta["order"])-1 and data["outcome"] in
                  ("child-error", "invalid-report", "invalid-evidence"), "invalid child stop")
            losses.append(unknown_loss(data, sequence[j]))
            last_stop = True
            continue
        check(data["installed"] == meta["installed"], "wrong SDK")
        check(data["keys"] == (CURRENT_FIELDS if meta["protocol"] in (CURRENT, PAIRED, WIRED, STOP_REVISION) else FIELDS),
              "wrong fields for driver")
        if data["outcome"] != "complete":
            setup = (meta["protocol"] in (PAIRED, CURRENT) and data["outcome"] == "setup-error"
                     and data.get("setup_error") and not data["rows"] and data["commit"] is None)
            cleanup = meta["protocol"] in (PAIRED, CURRENT) and data.get("cleanup_error")
            check(setup or (data["commit"] == FIXTURE and (data["removed"] is True or cleanup)),
                  rejected(data))
            record = loss(data, sequence[j], history)
            if meta["protocol"] == CURRENT and not setup and sequence[j][0].upper() == "D":
                partial = [dict(zip(data["keys"], raw)) for raw in data["rows"]]
                operations(data, {r["receipt"]: r for r in partial})
            losses.append(record)
            if name == meta.get("auto_stop"):
                check(meta["mode"] == "full" and sequence[j][0].upper() == "G", "wrong auto stop")
                check_auto_stop(data, record)
                auto_stop = name
            else:
                check(meta["state"] == "arm-stop" and j == len(meta["order"])-1, rejected(data))
                last_stop = True
            continue
        try:
            if meta["mode"] in pairing.MODES:
                records = check_paired(data, sequence[j], history,
                                       owners=meta["protocol"] in (PAIRED, CURRENT),
                                       journal=meta["protocol"] == CURRENT)
            else:
                records = validate(data, sequence[j], history)
        except (TypeError, KeyError, ValueError) as exc:
            raise ValueError(f"{name}: {exc}") from exc
        seen.append((data, records))
    check({p.name for p in folder.glob("*.json.gz")} == files, "unexpected or missing files")
    check(meta.get("auto_stop") == auto_stop, "missing auto stop")
    if meta["state"] in ("arm-stop", "host-stop"):
        if meta["state"] == "arm-stop":
            check(last_stop, "missing final stop")
        else:
            stop = meta["stop"]
            check(len(meta["order"]) < len(sequence) and stop["case"] == sequence[len(meta["order"])]
                  and (stop["load"] > 8 or stop["free"] < 10*1024**3), "invalid pre-start pause")
        for case in sequence[len(meta["order"]):]:
            losses.append(loss(dict(outcome="not-started"), case))
    else:
        check((meta["state"] == "finished" and not losses or
              meta["state"] == "auto-rejected" and auto_stop) and
              len(seen)+len(losses) == len(sequence), "unfinished or mixed series")
    if seen:
        try:
            exported(folder)
        except (OSError, ValueError) as exc:
            # Partial forensic copies can omit exports. Keep the rejection
            # while still exposing both stops and the untouched suffix.
            if not losses:
                raise
            stopped = [f"{r['case']} {r['outcome']} {r['repairs']}/{r['case'][1]} repairs, "
                       f"{len(r['timed'])} timed Git" for r in losses if r["outcome"] != "not-started"]
            suffix = sum(r["outcome"] == "not-started" for r in losses)
            raise ValueError(f"invalid exports, {stopped}, {suffix} unstarted") from exc
    meta["losses"] = losses
    return meta, seen


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("folder", type=Path)
    parser.add_argument("--prior", type=Path)
    flags = parser.add_mutually_exclusive_group()
    flags.add_argument("--write", action="store_true")
    flags.add_argument("--check", action="store_true")
    args = parser.parse_args()
    folder = args.folder
    meta, records = verify(folder, args.prior)
    from readout import table, collect, combine, q
    summary = table(meta, records)
    files = [folder/"series.json", *sorted(folder.glob("*.json.gz"))]
    if meta["mode"] == "crossover":
        files.append(folder/"cross.json")
    if records:
        files += [folder/f"{i}.{ext}" for i in (0, 1) for ext in ("request","answer","patch","report")]
    hashes = "".join(digest(f.read_bytes())+"  "+f.name+"\n" for f in files)
    for name, content in (("rounds.md", summary), ("SHA256SUMS", hashes)):
        if args.write:
            (folder/name).write_text(content)
        if args.check:
            check((folder/name).read_bytes() == content.encode(), name+" mismatch")
    print(f"Verified {len(records)} complete {meta['mode']} runs, {sum(len(r) for d,r in records)} stages in those runs")
    cells = [collect(*r) for r in records]
    paired = "combination" in meta
    pools = list(combine(cells, paired)) if not paired or meta["state"] == "finished" else []
    for result in pools or cells:
        print(result["label"], q(result["v"]["busy"]), "us",
              ("pass" if result["ok"] else "miss") if "pool" in result["label"] else "diagnostic")
    if meta["losses"]:
        print("Archive contains rejected or unstarted plans.")
        print(summary.split("## Completed cells")[0])
        if not paired:
            print("The frozen Unsent column counts missing outer receipts. Here unsent counts missing sends.")
        for item in meta["losses"]:
            if "missing_report" in item:
                print(*item["case"], item["outcome"], item["missing_report"],
                      "delivery, outcomes and cleanup unknown")
            else:
                print(*item["case"], item["outcome"], "permits sent after failure", item["after_failure"])
            if item["unconfirmed_closes"] is not None:
                print(" ", *(f"{k}={item[k]}" for k in
                              ("failed", "cancelled", "invalid_completed", "unconfirmed_closes")))
            for scope in ("stages", "short"):
                print(" ", scope, *(f"{k}={v}" for k, v in item[scope].items() if v is not None))
        if not args.check and not args.write:
            raise SystemExit(1)


if __name__ == "__main__":
    main()
