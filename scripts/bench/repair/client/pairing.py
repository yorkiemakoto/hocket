"""Locked paired schedule and provenance checks. No SDK or process imports."""
import re

MODES = ("pair-smoke", "pair-full")


def schedule(mode):
    if mode == "pair-smoke":
        return [[code, 8, 0, width] for width, order in [(4, "AGD"), (1, "agd")] for code in order]
    if mode != "pair-full":
        raise ValueError("unknown paired mode")
    cells = []
    for seed, order in enumerate(("AGDagd", "gDdAaG", "DdgGAa"), 1):
        groups = [(4, order), (1, order[::-1])]
        for width, sequence in groups[::-1] if seed == 2 else groups:
            cells.extend([code, 1024, seed, width] for code in sequence)
    return cells


def validate_build(meta, *, dry_run=False):
    build = meta["combination"]
    if not (re.fullmatch(r"[a-f0-9]{40}", build["driver_commit"]) and
            (re.fullmatch(r"[a-f0-9]{40}", build["declared_runtime_commit"]) or
             ((dry_run or meta["mode"] == "pair-smoke") and
              build["declared_runtime_commit"] == "unverified")) and
            re.fullmatch(r"[a-f0-9]{64}", build["expected_sha256"]) and
            build["expected_sha256"] == meta["daemon"] and
            build["runtime_version"].startswith("hocketd ") and
            build["git_version"].startswith("git version ") and
            meta["driver"].startswith("3.12.") and meta["cpu"] == 12 and
            meta["system"] == "Darwin"):
        raise ValueError("wrong paired runtime, revision or host")
