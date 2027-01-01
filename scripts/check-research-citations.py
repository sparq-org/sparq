#!/usr/bin/env python3
"""List the `path/file.rs:123` citations in research/ that point past the end of the file.

Design records cite source lines as evidence. The source then moves on, and nothing tells the
reader that the line is gone (#4525). This is a report, not a gate: it exits 0 whatever it finds.
`scripts/preflight.py` prints it for the records that a diff changes.

    python3 scripts/check-research-citations.py              # every record under research/
    python3 scripts/check-research-citations.py research/x.md
    python3 scripts/check-research-citations.py --all        # also citations of unknown files

What it can't see: a citation inside the file that now shows other code. A short name such as
`lib.rs:900` can mean many files, so it is listed only if the line exists in none of them. Files
that are not in this repository are counted, not listed, because many records cite other projects.
Cite a function, type or test by name where you can. A name survives an edit above it.
"""

from __future__ import annotations

import argparse
import re
import subprocess
import sys
from dataclasses import dataclass
from pathlib import Path

REPO_ROOT = Path(__file__).resolve().parent.parent

SUFFIXES = "rs|nr|py|sh|js|mjs|cjs|ts|tsx|toml|yml|yaml|json|typ|md"
LINES = r"\d+(?:[-–]\d+)?"
CITATION_RE = re.compile(
    rf"(?P<path>[\w.@-]+(?:/[\w.@-]+)*\.(?:{SUFFIXES})):(?P<lines>{LINES}(?:,\s?{LINES})*)(?!\w|[.:]\d)"
)


@dataclass(frozen=True)
class Citation:
    record: str
    at: int
    path: str
    lines: str

    @property
    def last(self) -> int:
        return max(int(n) for n in re.findall(r"\d+", self.lines))


def citations(record: str, text: str) -> list[Citation]:
    return [
        Citation(record, at, m["path"], m["lines"])
        for at, line in enumerate(text.splitlines(), 1)
        for m in CITATION_RE.finditer(line)
    ]


class Tree:
    """The tracked files, found by any trailing part of their path."""

    def __init__(self, root: Path, tracked: list[str]) -> None:
        self.root = root
        self.by_name: dict[str, list[str]] = {}
        for path in tracked:
            self.by_name.setdefault(path.rsplit("/", 1)[-1], []).append(path)
        self._length: dict[str, int] = {}

    def matches(self, cited: str) -> list[str]:
        return [p for p in self.by_name.get(cited.rsplit("/", 1)[-1], [])
                if p == cited or p.endswith("/" + cited)]

    def length(self, path: str) -> int:
        if path not in self._length:
            file = self.root / path
            self._length[path] = (
                len(file.read_bytes().splitlines()) if file.is_file() else 0)
        return self._length[path]


def past_the_end(found: list[Citation], tree: Tree) -> tuple[list[str], list[str]]:
    """(citations past the end of every file they can mean, citations of a file not here)"""
    stale, unknown = [], []
    for c in found:
        where = f"{c.record}:{c.at}: `{c.path}:{c.lines}`"
        files = tree.matches(c.path)
        if not files:
            unknown.append(f"{where} names no file in this repository")
            continue
        longest = max(files, key=tree.length)
        if c.last > tree.length(longest):
            which = longest if len(files) == 1 else f"the longest of {len(files)}, {longest},"
            stale.append(f"{where} but {which} has {tree.length(longest)} lines")
    return stale, unknown


def main(argv: list[str] | None = None) -> int:
    ap = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    ap.add_argument("records", nargs="*", help="Markdown files (default: all of research/)")
    ap.add_argument("--all", action="store_true", help="also list citations of unknown files")
    ap.add_argument("--root", type=Path, default=REPO_ROOT, help="repository root (for the tests)")
    args = ap.parse_args(argv)

    tracked = subprocess.run(["git", "ls-files", "-z"], cwd=args.root, capture_output=True,
                             text=True, check=True).stdout.split("\0")[:-1]
    records = args.records or [
        p for p in tracked if p.startswith("research/") and p.endswith(".md")]
    found = [c for r in records if (args.root / r).is_file()
             for c in citations(r, (args.root / r).read_text(encoding="utf-8"))]
    stale, unknown = past_the_end(found, Tree(args.root, tracked))
    for line in stale + (unknown if args.all else []):
        print(line)
    print(f"{len(found)} citations of a source line in {len(records)} records: {len(stale)} past the "
          f"end of the file, {len(unknown)} of a file that is not in this repository.")
    return 0


if __name__ == "__main__":
    sys.exit(main())
