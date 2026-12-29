"""ci/post-merge.toml: the suites that run on main after merges, and which files start them.

scripts/post_merge_batch.py starts suites from it, scripts/nightly_alert.py records their
results, and the policy tests check it against the workflows.
"""
from __future__ import annotations

from dataclasses import dataclass
import functools
from pathlib import Path
import re
import tomllib

TABLE = Path(__file__).resolve().parents[2] / "ci" / "post-merge.toml"
DEFAULT_HOURS = 3.0
# Who started a run that a workflow dispatched with its own token.
BOT = "github-actions[bot]"


@dataclass(frozen=True)
class Entry:
    """One way to start `workflow`. `paths` None: every change does."""
    workflow: str
    hours: float
    paths: tuple[str, ...] | None
    idle_hours: float | None = None
    own_runs_only: bool = False

    @property
    def any_change(self) -> bool:
        """Does every change start it, but for named exceptions?"""
        return self.paths is None or "**" in self.paths


def read_entries(text: str) -> tuple[dict[str, list[Entry]], list[str]]:
    """The entries by workflow, and what is wrong with the table.

    A mistake in one entry must not stop its suite: an unreadable filter counts every change
    and an unreadable interval becomes the default. A table that is no TOML raises.
    """
    found: dict[str, list[Entry]] = {}
    problems = []
    for number, row in enumerate(tomllib.loads(text).get("suite", []), 1):
        workflow, hours, paths = row.get("workflow"), row.get("hours"), row.get("paths")
        if not isinstance(workflow, str) or not re.fullmatch(r"[\w-]+\.ya?ml", workflow):
            problems.append(f"entry {number}: no workflow file name")
            continue
        if isinstance(hours, bool) or not isinstance(hours, (int, float)) or hours <= 0:
            problems.append(f"{workflow}: `hours` is {hours!r}; using {DEFAULT_HOURS:g}")
            hours = DEFAULT_HOURS
        if paths is not None and not (
                isinstance(paths, list) and any(p and p[0] != "!" for p in paths
                                                if isinstance(p, str))
                and all(isinstance(p, str) and pattern_ok(p) for p in paths)):
            problems.append(f"{workflow}: `paths` cannot be read; every change counts")
            paths = None
        idle = row.get("idle_hours")
        if idle is not None and (isinstance(idle, bool) or not isinstance(idle, (int, float))
                                 or idle < hours):
            problems.append(f"{workflow}: `idle_hours` is {idle!r}; ignored")
            idle = None
        own = row.get("own_runs_only", False)
        if not isinstance(own, bool):
            problems.append(f"{workflow}: `own_runs_only` is {own!r}; ignored")
        for key in sorted(set(row) - {"workflow", "hours", "paths", "idle_hours", "own_runs_only"}):
            problems.append(f"{workflow}: unknown key {key!r}")
        found.setdefault(workflow, []).append(
            Entry(workflow, float(hours), None if paths is None else tuple(paths), idle,
                  own is True))
    if not found:
        raise ValueError("the table names no suite")
    return found, problems


def suites() -> dict[str, list[Entry]]:
    """The entries of the checked-in table by workflow."""
    return read_entries(TABLE.read_text(encoding="utf-8"))[0]


def suite_paths(workflow: str) -> list[str]:
    """Every pattern the table lists for a workflow, first entry first."""
    return [path for entry in suites()[workflow] for path in entry.paths or ["**"]]


def speaks_for_main(run: dict, workflow: str) -> bool:
    """Is this run on main the suite's own? A dispatch always is, unless the table says that a
    person's dispatch does something else."""
    return (run["event"] != "workflow_dispatch"
            or not any(entry.own_runs_only for entry in suites().get(workflow, ()))
            or (run.get("actor") or {}).get("login") == BOT)


def pattern_ok(pattern: str) -> bool:
    """Is this a pattern whose meaning `glob` knows? GitHub also gives `?`, `+` and `[]` one."""
    return bool(re.fullmatch(r"!?[^!?+\[\]\\]+", pattern))


@functools.lru_cache(maxsize=None)
def glob(pattern: str) -> re.Pattern:
    """GitHub's path filter as an expression: `*` stops at a slash, `**` does not, and a
    leading `**/` matches the root too."""
    parts = re.split(r"(\*\*/|\*\*|\*)", pattern)
    known = {"**/": "(?:.*/)?", "**": ".*", "*": "[^/]*"}
    return re.compile("".join(known.get(p, re.escape(p)) for p in parts) + r"\Z", re.DOTALL)


def matches(paths: tuple[str, ...] | None, files) -> str | None:
    """The first of `files` that the filter selects: the last pattern that matches decides."""
    for name in files:
        if paths is None:
            return name
        chosen = False
        for pattern in paths:
            if glob(pattern.removeprefix("!")).match(name):
                chosen = not pattern.startswith("!")
        if chosen:
            return name
    return None
