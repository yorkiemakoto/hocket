#!/usr/bin/env python3
"""Check the links in a Markdown file: internal anchors and relative paths.

GitHub builds an anchor from a heading by lowercasing it, dropping everything
that is not a word character, a space or a hyphen, and turning spaces into
hyphens; a repeated heading gets a -1, -2 suffix. Headings and links inside
fenced code blocks are ignored, so shell comments in examples are not headings.

External URLs are only checked with --external: a checker that goes red when
someone else's site is down is noise.
"""

from __future__ import annotations

import argparse
import re
import sys
import urllib.error
import urllib.request
from pathlib import Path

# \x60 is the backtick, kept out of the source so the pattern stays readable.
FENCE = re.compile(r"^\s*(?:\x60{3}|~{3})")
HEADING = re.compile(r"^(#{1,6})\s+(.*?)\s*#*\s*$")
LINK = re.compile(r"\[[^\]]*\]\(\s*([^)\s]+)(?:\s+\"[^\"]*\")?\s*\)")


def slug(heading: str) -> str:
    text = heading.strip().lower()
    text = re.sub(r"[^\w\- ]", "", text)
    return text.replace(" ", "-")


def visible_lines(path: Path) -> list[tuple[int, str]]:
    """Line numbers and text for everything outside fenced code blocks."""
    lines: list[tuple[int, str]] = []
    in_fence = False
    for number, line in enumerate(path.read_text(encoding="utf-8").splitlines(), 1):
        if FENCE.match(line):
            in_fence = not in_fence
            continue
        if not in_fence:
            lines.append((number, line))
    return lines


def anchors(lines: list[tuple[int, str]]) -> set[str]:
    seen: dict[str, int] = {}
    found: set[str] = set()
    for _, line in lines:
        match = HEADING.match(line)
        if not match:
            continue
        base = slug(match.group(2))
        if not base:
            continue
        count = seen.get(base, 0)
        seen[base] = count + 1
        found.add(base if count == 0 else f"{base}-{count}")
    return found


def reachable(url: str, timeout: float) -> bool:
    request = urllib.request.Request(url, headers={"User-Agent": "hocket-link-check"})
    try:
        with urllib.request.urlopen(request, timeout=timeout) as response:
            return response.status < 400
    except urllib.error.HTTPError as error:
        return error.code < 400
    except Exception:
        return False


def main() -> int:
    parser = argparse.ArgumentParser(description="Check Markdown links and anchors.")
    parser.add_argument("path", nargs="?", default="README.md")
    parser.add_argument("--external", action="store_true", help="also fetch http(s) URLs")
    parser.add_argument("--timeout", type=float, default=10.0)
    args = parser.parse_args()

    path = Path(args.path)
    lines = visible_lines(path)
    known = anchors(lines)
    problems: list[str] = []

    for number, line in lines:
        for target in LINK.findall(line):
            if target.startswith("#"):
                if target[1:] not in known:
                    problems.append(f"{path}:{number}: no heading for {target}")
            elif target.startswith(("http://", "https://")):
                if args.external and not reachable(target, args.timeout):
                    problems.append(f"{path}:{number}: {target} did not answer")
            elif target.startswith("mailto:"):
                continue
            else:
                local = target.split("#", 1)[0]
                if local and not (path.parent / local).exists():
                    problems.append(f"{path}:{number}: missing file {local}")

    for problem in problems:
        print(problem)
    if problems:
        print(f"{len(problems)} broken link(s)")
        return 1
    print(f"{path}: links ok")
    return 0


if __name__ == "__main__":
    sys.exit(main())
