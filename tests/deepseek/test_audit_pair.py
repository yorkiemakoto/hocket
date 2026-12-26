"""Exercise the documented command on temporary copies of the published pair."""

import json
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path


HERE = Path(__file__).resolve().parent
SAMPLE = HERE.parents[1] / "docs" / "deepseek-high-loopback.jsonl"


def sample(indexed=False):
    arms = {row["arm"]: row for row in map(json.loads, SAMPLE.read_text().splitlines())}
    if indexed:
        # Model the new emitter before permuting the two lists independently.
        for arm in arms.values():
            for group in (arm["workflows"], arm["http"]["calls"]):
                for i, row in enumerate(group):
                    row["index"] = i
    return arms


class PairAudit(unittest.TestCase):
    def check(self, arms, error=None):
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp) / "pair.jsonl"
            path.write_text("".join(json.dumps(a) + "\n" for a in arms.values()))
            result = subprocess.run(
                [sys.executable, "-I", "-B", "-O", str(HERE / "audit_pair.py"), str(path)],
                capture_output=True, text=True,
            )
        if error is None:
            self.assertEqual(result.returncode, 0, result.stderr)
        else:
            self.assertEqual(result.returncode, 1)
            self.assertIn(error, result.stderr)
            self.assertFalse(result.stdout)

    def test_original_and_independent_permutations(self):
        lookup = json.loads((HERE / "loopback_ordinals.json").read_text())
        for name, a in sample().items():
            self.assertEqual(lookup[name]["submitted_us"],
                             [w["submitted_us"] for w in a["workflows"]])
            self.assertEqual(lookup[name]["entered_us"],
                             [c["entered_us"] for c in a["http"]["calls"]])
        for indexed in (False, True):
            arms = sample(indexed)
            self.check(arms)
            for arm in arms.values():
                arm["workflows"].reverse()
                calls = arm["http"]["calls"]
                calls.append(calls.pop(0))
            self.check(dict(reversed(list(arms.items()))))

    def test_same_length_overwrite_and_missing_usage(self):
        for name in ("release", "hold"):
            for indexed in (False, True):
                for group in ("workflow", "call"):
                    arms = sample(indexed)
                    arm = arms[name]
                    records = arm["workflows"] if group == "workflow" else arm["http"]["calls"]
                    records[3] = records[2]
                    self.check(arms, f"invalid {group} indices")
                arms = sample(indexed)
                del arms[name]["http"]["calls"][2]["usage"]
                self.check(arms, "31 known usage, 1 unknown usage, 0 unsent")

    def test_local_indices(self):
        for name in ("release", "hold"):
            for bad in (None, -1, 32, True, 1.0):
                for group in ("workflow", "call"):
                    with self.subTest(arm=name, value=bad, group=group):
                        arms = sample(True)
                        arm = arms[name]
                        rows = arm["workflows"] if group == "workflow" else arm["http"]["calls"]
                        if bad is None:
                            del rows[1]["index"]
                        else:
                            rows[1]["index"] = bad
                        self.check(arms, "Pair rejected")

    def test_usage_schema_and_totals(self):
        for field, value in (
            ("completion_tokens", 0), ("completion_tokens", 33),
            ("prompt_tokens", 513), ("prompt_cache_hit_tokens", -1),
            ("prompt_cache_miss_tokens", 5), ("prompt_tokens", 10.0),
            ("completion_tokens", True), ("completion_tokens", None),
        ):
            arms = sample()
            usage = arms["hold"]["http"]["calls"][2]["usage"]
            if value is None:
                del usage[field]
            else:
                usage[field] = value
            self.check(arms, "Pair rejected")
        for field in ("input", "output", "cache_hit", "cache_miss", "usage_count"):
            arms = sample()
            arms["release"]["http"][field] += 1
            self.check(arms, "inconsistent")
        arms = sample()
        arms["release"]["http"]["calls"][2]["usage"]["completion_tokens"] += 1
        self.check(arms, "inconsistent output total")
        # Aggregate cache totals still match, but two individual splits do not.
        arms = sample(True)
        calls = arms["hold"]["http"]["calls"]
        calls[1]["usage"]["prompt_cache_hit_tokens"] += 1
        calls[2]["usage"]["prompt_cache_hit_tokens"] -= 1
        self.check(arms, "invalid per-call usage")

    def test_failure_is_not_zero_usage(self):
        arms = sample(True)
        arm = arms["release"]
        arm["pass"] = False
        arm["http"]["calls"][2]["error"] = "invalid model answer"
        self.check(arms, "incomplete arm")  # Valid usage survives a bad answer.
        call = arm["http"]["calls"][2]
        for key in ("usage", "status", "headers_us", "eof_us", "flushed_us"):
            call[key] = None
        self.check(arms, "1 unknown usage, 0 unsent")
        call["first_write_us"] = None
        self.check(arms, "0 unknown usage, 1 unsent")

    def test_inconsistent_success_flags(self):
        for field, value in (("unknown_usage", 1), ("cost_unknown", True),
                             ("complete", False), ("total_estimate_ncny", 0)):
            arms = sample()
            arms["release"]["http"][field] = value
            self.check(arms, "Pair rejected")
        arms = sample()
        arms["hold"]["http"]["calls"][0]["status"] = 429
        self.check(arms, "failed HTTP call")

    def test_recompute_percentiles_and_http_peak(self):
        for key in ("p50_us", "p95_us", "eof_peak", "eof_peak_us"):
            arms = sample()
            arm = arms["hold"]
            stats = arm["http"] if key.startswith("eof") else arm
            stats[key] += 1
            self.check(arms, "incorrect")


if __name__ == "__main__":
    unittest.main()
