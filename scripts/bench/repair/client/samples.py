"""Synthetic verifier inputs. Nothing in this module launches or records a trial."""
import gzip
import json
from unittest.mock import patch

import candidate as gates
import verify
import synthetic


def installed(legacy=False):
    sdk = verify.ROOT/"sdk/python/src/hocket"
    files = {p.name: gates.digest_file(p) for p in sdk.glob("*.py")}
    if legacy:
        files["calls.py"] = files.pop("call_queue.py")
        files["__init__.py"] = verify.digest((sdk/"__init__.py").read_bytes().replace(
            b"from .call_queue import", b"from .calls import"))
    path = gates.HERE/"candidate.lock.json"
    gates.check(gates.digest_file(path) == gates.LOCK_SHA, "fixture dependency lock")
    versions = json.loads(path.read_bytes())["versions"]
    return dict(files=files, versions=versions)


class FixtureInputs:
    """Supply the installed package inventory normally read from a historical run."""
    @classmethod
    def setUpClass(cls):
        super().setUpClass()
        cls.folder = synthetic.temporary(cls)
        synthetic.fixtures(cls.folder)
        replacement = patch.object(gates, "reference", return_value=installed())
        replacement.start()
        cls.addClassCleanup(replacement.stop)


def encode(data, rows):
    data["rows"] = synthetic.pack(rows, data["keys"])
    for i, row in enumerate(data["rows"], 1):
        row[data["keys"].index("receipt")] = i
    return data


def cell(case, arm=None, legacy=False):
    path, n, seed, width = case
    sdk = path.upper() not in ("A", "D")
    rows = []
    waits = verify.delays(verify.source(), n, seed or 81000)
    # Keep the last repair beyond the last timed request. Use disjoint
    # short intervals so the synthetic journal has unambiguous owners.
    step = 40000 if n == 1024 else 100000
    shift = 1000000 if n == 1024 and arm == "A" else 0
    for i, delay in enumerate(waits):
        t = shift + 10 + i*step
        source = (i*width//n+seed)%width
        rows.append(synthetic.stage("read", i, 0, t, source, delay))
        rows.append(synthetic.stage("fix", i, t+8, t+10, source))
    for (kind, i), due in verify.plan(n).items():
        r = synthetic.stage(kind, i, due, due+shift+100+i*10, (i+seed)%width)
        r["submit"] += i
        rows.append(r)
    ops = []
    for permit, row in enumerate(sorted(rows, key=lambda r: r["dispatch"]), 1):
        row["permit"] = permit
        t = row["dispatch"]
        if sdk:
            row.update(watch=t+1, headers=t+1, first=t+1, terminal=t+6, closed=t+7,
                       close_attempt=t+6, events=2, notice_us=1, state="completed", clear=True,
                       cleanup=None, on=None, off=None)
        elif path.upper() == "D":
            for op, offset in zip(("add", "setup", "command", "output", "remove", "result"),
                                  (1, 1, 2, 3, 7, 8)):
                ops.append(dict(seq=len(ops)+1, op=op, kind=row["kind"], id=row["id"],
                                permit=permit, ready=t+offset, begin=t+offset, end=t+offset,
                                peers=[], code=0, error=None))
    audit = dict(clean_source=True, trees_clear=True, read_back=sdk, registrations_clear=True,
                 owners_clear=True, live_after_join=0, daemon_exit=0, unconfirmed_closes=0,
                 checked_us=50000000, shutdown_us=50000001)
    data = dict(case=case, commit=verify.FIXTURE, installed=installed(legacy), outcome="complete",
                keys=verify.FIELDS if legacy else verify.CURRENT_FIELDS, peak_live=2, removed=True,
                audit=audit, removed_us=50000002, sample_keys=verify.SAMPLES,
                samples=[[1, 1, 2**40, 1, int(sdk), 0, 1, 0]])
    if ops:
        audit.update(operations=ops, git_add=len(rows), git_remove=len(rows))
    if arm:
        data.update(arm=arm, fixture=gates.prior.environment(arm == "D"), injected=False,
                    fallback_permits=None, snapshots={})
        if sdk:
            count = len(rows) if arm == "A" else 0
            audit.update(fallbacks=dict(create=count, head_reflog=count, remove=0, unknown=0))
            data.update(fallback_permits=dict(create=list(range(1, count+1)), remove=[]),
                        snapshots={str(i+1): {} for i in range(len(rows))})
    return encode(data, rows)


def failed_sdk(data):
    """Legacy post-stop send with one failure, unresolved ACKs and one unknown POST."""
    data.update(outcome="ValueError")
    n = data["case"][1]
    if n == 8:  # Verification failed after every stage had a completion.
        return data
    rows = [dict(zip(data["keys"], row)) for row in data["rows"]]
    # Reproduce the two historical denominators without storing their clocks.
    reads, fixes, shorts, received = (127, 119, 68, 71) if n == 128 else (17, 11, 18, 38)
    bulk = [r for r in rows if r["kind"] == "read"]
    repairs = [r for r in rows if r["kind"] == "fix"]
    probes = [r for r in rows if r["kind"] in ("git", "digest")][:received]
    good = bulk[:reads] + repairs[:fixes] + probes[:shorts]
    pending = bulk[reads:reads+2] + probes[shorts+1:shorts+2]
    if n == 128:
        pending += repairs[fixes:fixes+2]
    fail, post = probes[shorts], probes[shorts+2]
    sent = good + pending + [fail, post]
    for permit, r in enumerate(sent, 1):
        r["permit"] = permit
    sent_keys = {(r["kind"], r["id"]) for r in sent}
    for r in bulk[reads:] + probes[shorts:] + repairs[fixes:fixes+2]:
        for key in data["keys"][6:]:
            if key != "permit":
                r[key] = None
        if (r["kind"], r["id"]) not in sent_keys:
            r["permit"] = None
    for r in pending + [fail, post]:
        r.update(dispatch=42000000, send=42000000, ack=42000000)
    fail.update(watch=42000001, headers=42000002, first=42000003, terminal=42000004, state="failed")
    post.update(dispatch=42000005, send=42000005, ack=None)
    encode(data, bulk + probes + repairs[:fixes + (2 if n == 128 else 0)])
    failure = next(r for r in data["rows"] if r[data["keys"].index("state")] == "failed")
    data.update(diagnostics={str(failure[data["keys"].index("receipt")]): ["unknown"]})
    return data


def series(folder, mode):
    folder.mkdir(exist_ok=True)
    synthetic.fixtures(folder)
    meta = dict(mode=mode, state="arm-stop", daemon="1"*64, protocol=verify.CODE,
                installed=installed(True), order=[], decision=verify.DECISION)
    for i, case in enumerate(verify.cases(mode), 1):
        data = cell(case, legacy=True)
        if (mode != "full" and case[0] == "G") or i == 4:
            failed_sdk(data)
            if mode == "full":
                meta["auto_stop"] = "cell-04.json.gz"
        name = f"cell-{i:02d}.json.gz"
        (folder/name).write_bytes(gzip.compress(json.dumps(data).encode(), 1))
        meta["order"].append(dict(case=case, start=i, end=i+1, load=1, free=2**40,
                                  outcome=data["outcome"]))
        if i == 5:
            break
    (folder/"series.json").write_text(json.dumps(meta))


def interrupted(overlap=False):
    """One failed removal or two conflicting adds with a cancelled peer."""
    data = cell(["d", 8, 0, 4], "B")
    rows = [dict(zip(data["keys"], row)) for row in data["rows"]]
    # One complete repair, then two active permits and one waiting request.
    picked = [rows[0], next(r for r in rows if r["kind"] == "fix"), rows[1], rows[2], rows[3]]
    for i, row in enumerate(picked[2:]):
        picked[i+2] = dict(kind="read", id=row["id"], due=0, submit=0, source=row["source"])
        if i < 2:
            t = 40+i
            picked[i+2].update(permit=i+3, dispatch=t, send=t, ack=t, slot=t+1, release=65+i)
    # Complete read/fix occupy permits 1 and 2. Keep their original operations.
    operations = data["audit"]["operations"][:12]
    if not overlap:
        picked[2].update(start=44, exit=45, cleanup=46)
        for op in ("add", "setup", "command", "output"):
            operations.append(dict(seq=len(operations)+1, op=op, kind="read", id=1, permit=3,
                                   ready=43, begin=43, end=44, peers=[], code=0, error=None))
    errors = [("ValueError", 128), ("CancelledError", None)] if overlap else [("ValueError", 128)]
    for i, (error, code) in enumerate(errors):
        operations.append(dict(seq=len(operations)+1, op="add" if overlap else "remove", kind="read",
                               id=i+1, permit=i+3, ready=50+i, begin=50+i, end=60+i,
                               peers=[13] if i else [], code=code, error=error, failed_us=55+i,
                               at_failure=[14-i] if overlap else [], git=["commondir"] if code else []))
    data.update(outcome="ValueError", injected=True)
    data["audit"].update(operations=operations, git_add=2 if overlap else 3, git_remove=2,
                         halt=dict(us=56, error="ValueError", sent=4, issued=4))
    return encode(data, picked)


def qualification(root, audit, probe):
    """Exercise the candidate archive reader end to end on temporary files."""
    lock, sdk = gates.inputs()
    (root/"plan.json").write_text(json.dumps(gates.plan()))
    guard = dict(free=2**40, load=1, builds=0, top=0, total=0)
    for name, mode, state in (("rejected", "probe", "stopped"), ("functional", "probe", "passed"),
                              ("fault", "fault", "expected-stop"), ("smoke", "smoke", "passed")):
        folder = root/name
        folder.mkdir()
        synthetic.fixtures(folder)
        records = []
        for i in range(len(probe.PROBES) if mode == "probe" else 4):
            r = dict(probe.workload(mode, i), state="unrun")
            records.append(r)
            if name == "rejected" or (mode == "fault" and i):
                continue
            r.update(state="passed", removed=True, guards=[guard])
            if mode == "probe":
                bad = r["variant"] == "invalid-date"
                warn = r["variant"] in ("partial", "invalid-date") or i == 2
                primary = r["debug"] and not warn
                counts = dict(gix=int(primary), cli=int(r["variant"] == "partial"),
                              failed=int(bad), unknown=int(not r["debug"]))
                r.update(installed=sdk, initial_fixture=gates.prior.environment(r["variant"] == "configured"),
                         created=counts, create_events={k:[1]*v for k,v in counts.items()} if r["debug"] else None,
                         sent=True, acknowledged=True, closed=True, read_back=True, cleanup=True, daemon_exit=0,
                         cli_add=[128] if bad else [0] if warn or i == 0 else [],
                         terminal="failed" if bad else "completed", artifact=not bad,
                         fallbacks=dict(create=int(warn), head_reflog=int(warn), remove=0, unknown=0),
                         fallback_permits=dict(create=[1]*int(warn), remove=[]),
                         confirmed="both-failed" if bad else "forced-gix" if i == 1 else
                         "gix" if primary else "git-cli")
            else:
                if mode == "fault":
                    data = interrupted()
                    r.update(state="injected-stop", planned=32, received=5, dispatched=4, sent=4,
                             ack=4, terminal=None, unconfirmed=0, unresolved=None, unsent=28,
                             closed=None, verified=2)
                else:
                    data = cell(gates.cell(r["arm"], 0, 8)["case"], r["arm"])
                    r.update(verified=32)
                path = folder/f"cell-{i+1:02d}.json.gz"
                path.write_bytes(gzip.compress(json.dumps(data).encode()))
                r.update(file=path.name, outcome=data["outcome"], sha256=gates.digest_file(path))
        meta = dict(scope="qualification-only", mode=mode, registration=gates.REGISTRATION,
                    lock_sha256=gates.LOCK_SHA, pair_sha256=gates.PAIR_SHA, state=state, records=records,
                    releases=dict(baseline=gates.prior.BINARY, candidate=audit.NEW),
                    platform=lock["platform"], tools=lock["tools"], pip=lock["pip"], sdk_wheel=lock["sdk_wheel"],
                    scripts={k:gates.digest_file(gates.HERE/k) for k in
                             ("candidate.py", "candidate_probe.py", "candidate_events.py")},
                    driver=audit.FIRST if name == "rejected" else audit.DRIVER)
        if name == "rejected":
            meta.update(error="ValueError")
        if name == "functional":
            functional = records
        (folder/"series.json").write_text(json.dumps(meta))
    (root/"SHA256SUMS").write_text("".join(
        f"{gates.digest_file(p)}  {p.relative_to(root).as_posix()}\n"
        for p in sorted(root.rglob("*")) if p.is_file()))
    audit.audit(root)
    return functional
