#!/usr/bin/env python3
"""Which of the named crates can this pull request affect? (ci-fast's jobs)

    ci_fast_scope.py [-p] <crate>...

Writes three step outputs:
  affected   space-separated subset of the named crates the change can reach
  any        "true" when that subset is not empty
  filterset  the subset as a nextest filterset, e.g. "package(=a) + package(=b)"

The decision is `ci_select.py`'s: the reverse-dependency closure of the changed crates
plus the audited `ci/path-ownership.toml`. Anything it cannot prove unaffected runs.
All the named crates also run for:
  - every event except a pull request, and a pull request into any branch but main: its
    result stays on the commit when the pull request is retargeted to main;
  - a changed crate manifest or vendored crate: features are unified over the whole build,
    so either can change code the dependency graph calls unaffected;
  - a checkout that is not GitHub's two-parent test merge, an empty diff, and any error.
"""

from __future__ import annotations

import os
import subprocess
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import ci_select  # noqa: E402

ROOT = Path(__file__).resolve().parents[1]


def merge_base_parent(root: Path) -> str:
    """The base branch tip that GitHub's test merge, checked out at HEAD, merged into."""
    line = subprocess.run(
        ["git", "rev-list", "--parents", "-n", "1", "HEAD"],
        cwd=root, check=True, capture_output=True, text=True,
    ).stdout.split()
    if len(line) != 3 or line[0] != os.environ.get("GITHUB_SHA"):
        raise ci_select.SelectorError("HEAD is not this run's two-parent test merge")
    return line[1]


def scope(crates: list[str], root: Path = ROOT) -> tuple[list[str], str]:
    """(affected subset of `crates`, reason)."""
    event = os.environ.get("GITHUB_EVENT_NAME", "")
    if event != "pull_request":
        return crates, f"{event or 'unknown'} event: everything runs"
    if os.environ.get("GITHUB_BASE_REF") != "main":
        return crates, "not a pull request into main: everything runs"
    try:
        # A direct diff of the two trees: exactly what the merge brings to the base.
        paths = ci_select.git_changed_paths(merge_base_parent(root), "HEAD", str(root))
        if not paths:
            return crates, "empty diff: everything runs"
        for path in paths:
            if path.endswith("/Cargo.toml") or path.startswith("vendor/"):
                return crates, f"{path} can change shared dependencies: everything runs"
        selection = ci_select.select(
            paths,
            ci_select.load_metadata(None, str(root)),
            ci_select.load_ownership_map(str(root / "ci/path-ownership.toml")),
        )
        if selection.mode != "selected":
            return crates, selection.reason
    except Exception as exc:  # fail closed: an error never skips a test
        return crates, f"selection failed, everything runs: {exc}"
    unknown = sorted(set(crates) - set(selection.all_members))
    if unknown:
        raise SystemExit(f"::error::not workspace members: {', '.join(unknown)}")
    return [c for c in crates if c in selection.affected], selection.reason


def main(argv: list[str]) -> int:
    crates = [arg for arg in argv if arg != "-p"]
    if not crates:
        raise SystemExit("::error::no crates named")
    affected, reason = scope(crates)
    outputs = {
        "affected": " ".join(affected),
        "any": str(bool(affected)).lower(),
        "filterset": " + ".join(f"package(={c})" for c in affected),
    }
    print(f"{reason}\naffected: {outputs['affected'] or 'none of ' + ' '.join(crates)}")
    with open(os.environ["GITHUB_OUTPUT"], "a", encoding="utf-8") as fh:
        fh.writelines(f"{key}={value}\n" for key, value in outputs.items())
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
