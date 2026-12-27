"""Reconcile drained stdout after HTTP acknowledgements, without retaining task IDs."""
import re

from identity_plan import check

WARNING = b"primary worktree backend failed, using fallback"
HEAD = b"Could not initialize the linked worktree HEAD and its reflog"
CREATE = b"hocket_core::worktree: worktree create"
EVENT = re.compile(rb'\bDEBUG +hocket_core::worktree: worktree create task="([^"\s/]+)" '
                   rb'backend="(primary|fallback)" success=(true|false)$')


def warning_key(line):
    fields = re.findall(rb' (task|path)=([^\s]+)', line)
    check(len(fields) == 1, "ambiguous warning")
    key, token = fields[0]
    if token.startswith(b'"') and token.endswith(b'"'):
        token = token[1:-1]
    # Reject a malformed path before taking its last component.
    check(token and b'"' not in token, "malformed warning field")
    if key == b"path":
        return "remove", token.rsplit(b"/", 1)[-1]
    return "create", token


def reconcile(logs, local, *, debug=False):
    """Use one map per daemon. A permit may have two attempts but only one create."""
    permits = set(local.values())
    check(local and all(type(p) is int for p in local.values())
          and permits == set(range(1, len(local)+1)), "missing or duplicate permit")
    mapped = dict(create=[], remove=[])
    attempts = {p: [] for p in permits}
    counts = dict(create=0, remove=0, unknown=0, head_reflog=0)
    for raw in logs.splitlines():
        line = re.sub(rb"\x1b\[[0-9;]*m", b"", raw).strip()
        if WARNING in line:
            op, key = warning_key(line)
            p = local.get(key)
            check(p is not None and p not in mapped[op], "unmapped or duplicate warning")
            if debug and op == "create":
                check(attempts[p] == [(b"primary", False)], "warning outside fallback transition")
            mapped[op].append(p)
            counts[op] += 1
            if op == "create" and HEAD in line:
                counts["head_reflog"] += 1
        elif CREATE in line:
            match = EVENT.search(line)
            check(debug and match and match[1] in local, "unexpected create event")
            attempts[local[match[1]]].append((match[2], match[3] == b"true"))

    # A warning records an attempt only. Info-level runs never receive
    # positive backend counts by subtraction from successful commands.
    by_permit = dict(gix=[], cli=[], failed=[], unknown=[])
    for p in sorted(permits):
        calls = attempts[p]
        if not debug:
            by_permit["unknown"].append(p)
            continue
        if calls == [(b"primary", True)]:
            check(p not in mapped["create"], "successful primary with fallback warning")
            by_permit["gix"].append(p)
        else:
            check(len(calls) == 2 and calls[0] == (b"primary", False)
                  and calls[1][0] == b"fallback" and p in mapped["create"],
                  "incomplete or contradictory create trace")
            by_permit["cli" if calls[1][1] else "failed"].append(p)
    return dict(fallbacks=counts, fallback_permits=mapped,
                created={name: len(ids) for name, ids in by_permit.items()},
                create_events=by_permit if debug else None)
