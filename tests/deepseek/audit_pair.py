"""Offline validation of two complete HTTP arm records. No provider access."""

import json
import sys
from collections import Counter
from pathlib import Path


class InvalidPair(ValueError):
    pass


def require(condition, reason):
    if not condition:
        raise InvalidPair(reason)


def unique_object(pairs):
    obj = dict(pairs)
    require(len(obj) == len(pairs), "duplicate JSON field")
    return obj


def number(value):
    # JSON booleans and floats compare equal to some Python integers.
    require(type(value) is int and value >= 0, "expected a nonnegative integer")
    return value


def check_indices(records, n, name, legacy, key):
    require(isinstance(records, list) and len(records) == n, f"invalid {name} count")
    if legacy is None:
        indices = [number(r.get("index")) for r in records]
    else:
        # Only the frozen, pre-index loopback pair has these unique timestamps.
        # Never assign indices by enumerating the candidate records.
        lookup = {stamp: i for i, stamp in enumerate(legacy[key])}
        indices = [lookup.get(number(r[key]), -1) for r in records]
    require(sorted(indices) == list(range(n)), f"invalid {name} indices")


def check_usage(h):
    fields = ("prompt_tokens", "completion_tokens", "prompt_cache_hit_tokens",
              "prompt_cache_miss_tokens")
    totals = Counter()
    known = unknown = unsent = 0
    for c in h["calls"]:
        u = c.get("usage")
        if u is None:
            # Mirror Call::possibly_sent. A missing flush alone proves nothing.
            if any(c.get(k) is not None for k in
                   ("first_write_us", "flushed_us", "headers_us", "eof_us")):
                unknown += 1
            else:
                unsent += 1
            continue
        require(isinstance(u, dict) and u.keys() == set(fields), "invalid usage fields")
        prompt, output, hits, misses = (number(u[k]) for k in fields)
        require(1 <= prompt <= 512 and 1 <= output <= 32 and hits + misses == prompt,
                "invalid per-call usage")
        known += 1
        totals.update(input=prompt, output=output, cache_hit=hits, cache_miss=misses)
    require(not unknown and not unsent,
            f"{known} known usage, {unknown} unknown usage, {unsent} unsent")
    require(h["cost_unknown"] is False and number(h["usage_count"]) == known,
            "inconsistent usage coverage")
    for key, value in totals.items():
        require(number(h[key]) == value, f"inconsistent {key} total")
    if h["source"] == "loopback":
        require(h["known_estimate_ncny"] is None and h["total_estimate_ncny"] is None,
                "unexpected loopback estimate")
    else:
        require(number(h["known_estimate_ncny"]) == number(h["total_estimate_ncny"]) > 0,
                "inconsistent estimate")


def check_arm(a, n, cap, legacy):
    h = a["http"]
    check_indices(a["workflows"], n, "workflow", legacy, "submitted_us")
    check_indices(h["calls"], n, "call", legacy, "entered_us")
    check_usage(h)
    require(a["pass"] is True and a["timeline_complete"] is True and h["complete"] is True
            and a["git_ok"] is True and a["stopped"] is None, "incomplete arm")
    for record, keys in (
        (a, ("errors", "lagged", "leases_left", "worktrees_left")),
        (h, ("unsent", "unknown_usage", "missing_flush", "missing_eof",
             "response_without_flush", "http_429", "retries")),
    ):
        require(all(number(record[k]) == 0 for k in keys), "failure or residual counters")
    require(number(a["terminal_events"]) == 2 * n + 1
            and number(a["ok"]) == number(a["latency_samples"]) == n
            and number(h["flushed"]) == number(h["eof"]) == number(h["eof_windows"]) == n,
            "inconsistent sample counts")

    first = number(a["first_submit_us"])
    last = first + number(a["elapsed_us"])
    durations = []
    for w in a["workflows"]:
        start, finish = number(w["submitted_us"]), number(w["completed_us"])
        require(w["result"] == "ok" and first <= start <= finish <= last, "invalid workflow")
        durations.append(finish - start)
    durations.sort()
    for p in (50, 95):
        rank = (p * n + 99) // 100
        require(number(a[f"p{p}_us"]) == durations[rank - 1], "incorrect percentile")

    delta = Counter()
    for c in h["calls"]:
        require(number(c["status"]) == 200 and c["error"] is None, "failed HTTP call")
        entered, write, left, headers, right, end = (
            number(c[k]) for k in ("entered_us", "first_write_us", "flushed_us",
                                   "headers_us", "eof_us", "end_us")
        )
        require(first <= entered <= write <= left <= headers <= right <= end <= last
                and left < right, "invalid HTTP boundaries")
        delta[left] += 1
        delta[right] -= 1
    spans = Counter()
    previous = active = 0
    for t in sorted(delta):
        spans[active] += t - previous
        active += delta[t]
        previous = t
    peak = max(spans)
    require(active == 0 and 2 <= peak <= cap, "invalid overlap")
    for prefix in ("eof_peak", "http_peak"):
        require(number(h[prefix]) == peak and number(h[prefix + "_us"]) == spans[peak],
                "incorrect HTTP peak")


def audit(path):
    pair = [json.loads(line, object_pairs_hook=unique_object)
            for line in path.read_text(encoding="utf-8").splitlines()]
    require(len(pair) == 2 and {a["arm"] for a in pair} == {"hold", "release"},
            "expected one arm of each kind")
    settings = {(number(a["n"]), number(a["stream_cap"]), a["http"]["source"])
                for a in pair}
    require(len(settings) == 1, "mismatched arms")
    n, cap, source = settings.pop()
    require(2 <= cap <= n <= 1024 and source in ("loopback", "deepseek"), "invalid settings")
    legacy = None
    if not any("index" in r for a in pair for rows in (a["workflows"], a["http"]["calls"])
               for r in rows):
        require((n, cap, source) == (32, 32, "loopback"), "missing indices")
        legacy = json.loads(Path(__file__).with_name("loopback_ordinals.json").read_text())
    for a in pair:
        try:
            check_arm(a, n, cap, legacy[a["arm"]] if legacy else None)
        except InvalidPair as error:
            raise InvalidPair(f'{a["arm"]} arm, {error}') from error


if __name__ == "__main__":
    if len(sys.argv) != 2:
        sys.exit("Usage: python3 tests/deepseek/audit_pair.py PAIR.jsonl")
    try:
        audit(Path(sys.argv[1]))
    except InvalidPair as error:
        sys.exit(f"Pair rejected. {error}")
    except (OSError, ValueError, KeyError, TypeError, AttributeError):
        sys.exit("Pair rejected. Unreadable, missing or malformed data.")
    print("Both arms passed the offline audit.")
