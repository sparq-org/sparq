#!/usr/bin/env python3
"""Is `main` green, and may this commit be released? Read-only, `gh api` REST only.

Only `ci-fast` gates a merge. Every other suite runs AFTER the merge, on the push to main,
so a regression those suites catch reaches main before anyone sees it. Two callers need the
same answer from here:

  * the merge script, before it merges the next pull request — `scripts/main_health.py`
    reports every suite's newest finished run on main, the commit it ran on, and the merges
    that landed since that suite last passed (the suspects for a revert);
  * the release path — `scripts/main_health.py --commit <sha>` refuses a tag whose source
    commit is not covered by green runs of every suite.

RULES THIS FILE KEEPS:
  * UNKNOWN IS NOT GREEN. No finished run, a listing this script could not read, or a
    workflow whose filters it cannot parse all exit non-zero. A release is refused on an
    unknown exactly as on a red.
  * A CANCELLED RUN IS NOT A VERDICT. The post-merge concurrency groups keep only the
    newest waiting run, so a replaced run concludes `cancelled` with nothing to say; this
    script reads back to the newest run that actually reached a verdict.
  * A PATH-FILTERED SUITE NEEDS NO RUN ON EVERY COMMIT. zk-toolchain only runs when the ZK
    tree moves. A commit counts as covered when the newest verdict at or before it passed
    AND no later commit up to it touched that workflow's `on.push.paths`. A suite whose
    push leg has NO paths filter needs a passing run on the commit itself.

Exit codes: 0 every suite passed · 1 at least one suite is red · 2 nothing red but at least
one answer is unknown. `--commit` uses the same codes for the commit it is asked about.

    GITHUB_REPOSITORY=owner/repo scripts/main_health.py [--commit <sha>] [--json]

This script never writes: no issue, no dispatch, no tag. It only reads.
"""
from __future__ import annotations

import argparse
import functools
import json
import os
from pathlib import Path
import re
import subprocess
import sys

sys.path.insert(0, str(Path(__file__).resolve().parent))
from lib.bot_issues import gh  # noqa: E402
from lib.workflow_triggers import trigger_paths  # noqa: E402

ROOT = Path(__file__).resolve().parents[1]
WORKFLOWS = ROOT / ".github/workflows"

# The suites whose green-ness defines a healthy main. `ci-fast` is the one required check,
# so it is here too: a merge that reds it on main is the same emergency. Advisory lanes
# (deploy-lint, deploy-terraform-lint) are deliberately absent — their findings are
# swallowed by design, so they cannot be red. scripts/tests/test_pr_trigger_policy.py keeps
# this list inside the set of workflows that run post-merge.
SUITES = (
    "ci-fast.yml",
    "zk-toolchain.yml",
    "zk-exact-evaluator.yml",
    "zk-native-composition.yml",
    "proof-methods.yml",
    "gui.yml",
    "js.yml",
    "python.yml",
    "site-e2e.yml",
    "site-e2e-hero.yml",
    "site-visual.yml",
    "windows-store.yml",
    "lws-conformance.yml",
    "vectors-aarch64.yml",
    "xpath-differential.yml",
    "notation3tests.yml",
    "docs.yml",
    "sparql-crdt-lean.yml",
    "zk-sparql-lean.yml",
    "vc-api-interop.yml",
)
# A run that reached a verdict. `cancelled` is not one of these: see the header.
VERDICTS = ("success", "failure", "timed_out", "startup_failure")
PASSED, RED, UNKNOWN = "passed", "red", "unknown"
# How far back this script will walk main, and how many of a workflow's runs it reads. Past
# either bound every answer is unknown, never green.
COMMIT_LIMIT, RUN_LIMIT = 300, 100
SHA_RE = re.compile(r"[0-9a-f]{40}|[0-9a-f]{64}")


class Unreadable(RuntimeError):
    """The forge could not be read, so the answer is unknown — never green."""


def rest(path: str):
    """One REST read, `path` relative to the current repository."""
    try:
        return json.loads(gh("api", f"repos/{os.environ['GITHUB_REPOSITORY']}/{path}"))
    except (OSError, subprocess.SubprocessError, ValueError, KeyError) as error:
        raise Unreadable(f"could not read {path}: {error}") from error


def rest_pages(path: str, key: str | None, limit: int) -> list[dict]:
    """At most `limit` items of a paginated list, oldest page first."""
    items: list[dict] = []
    for page in range(1, limit // 100 + 2):
        sep = "&" if "?" in path else "?"
        batch = rest(f"{path}{sep}per_page=100&page={page}")
        batch = batch[key] if key else batch
        if not isinstance(batch, list):
            raise Unreadable(f"{path}: expected a list of {key or 'items'}")
        items += batch
        if len(batch) < 100 or len(items) >= limit:
            break
    return items[:limit]


# ---------------------------------------------------------------- pure logic


def as_regex(pattern: str) -> re.Pattern:
    """A workflow path filter as a regex, or refuse what this reader cannot translate.

    Refusing is the point: a pattern translated too narrowly would call a commit inert and
    release an untested one. `!`, character classes and `+` are refused rather than guessed.
    """
    if not pattern or pattern[0] == "!" or set("[]+") & set(pattern):
        raise Unreadable(f"unsupported workflow path filter: {pattern!r}")
    out, index = "", 0
    while index < len(pattern):
        if pattern.startswith("**/", index):
            out, index = out + "(?:.*/)?", index + 3
        elif pattern.startswith("**", index):
            out, index = out + ".*", index + 2
        elif pattern[index] == "*":
            out, index = out + "[^/]*", index + 1
        elif pattern[index] == "?":
            out, index = out + "[^/]", index + 1
        else:
            out, index = out + re.escape(pattern[index]), index + 1
    return re.compile(f"{out}\\Z")


def touches(globs: list[str], files: list[str]) -> bool:
    """Whether a change to `files` is an input of a workflow filtered by `globs`.

    No filter means every file is an input, so an unfiltered lane needs a run on the commit
    itself. That is the safe reading, not an oversight.
    """
    if not globs:
        return True
    matchers = [as_regex(glob) for glob in globs]
    return any(matcher.match(f) for f in files for matcher in matchers)


def newest_verdict(runs: list[dict], rank: dict[str, int] | None = None) -> dict | None:
    """The newest run that reached a verdict, newest first by commit rank then run id.

    `rank` maps a commit to its distance from the head being judged; runs on a commit it
    does not name are not on the history in question and are ignored.
    """
    eligible = [r for r in runs if r.get("conclusion") in VERDICTS
                and (rank is None or r.get("head_sha") in rank)]
    if not eligible:
        return None
    return max(eligible, key=lambda r: (-rank[r["head_sha"]] if rank else 0, r["id"]))


def state_of(run: dict | None) -> str:
    if run is None:
        return UNKNOWN
    return PASSED if run["conclusion"] == "success" else RED


def worst(states) -> str:
    states = list(states)
    return RED if RED in states else UNKNOWN if UNKNOWN in states else PASSED


EXIT = {PASSED: 0, RED: 1, UNKNOWN: 2}


# ---------------------------------------------------------------- the forge


def suite_runs(workflow: str, limit: int | None = None) -> list[dict]:
    """Completed runs of one workflow on main, newest first, bounded by RUN_LIMIT."""
    return rest_pages(f"actions/workflows/{workflow}/runs?branch=main&status=completed",
                      "workflow_runs", limit or RUN_LIMIT)


# Cached: with every suite asked about one commit, the history and the per-commit file lists
# are the same reads over and over, and a release run that made one call per suite per commit
# would spend the token's rate limit on the question rather than answering it.
@functools.lru_cache(maxsize=None)
def main_commits(head: str, limit: int | None = None) -> tuple[dict, ...]:
    """`head` and its ancestors, newest first, bounded by COMMIT_LIMIT."""
    return tuple(rest_pages(f"commits?sha={head}", None, limit or COMMIT_LIMIT))


@functools.lru_cache(maxsize=None)
def commit_files(sha: str) -> tuple[str, ...]:
    """Every path the commit changed, or refuse when the forge truncated the list."""
    data = rest(f"commits/{sha}")
    files = data.get("files")
    if not isinstance(files, list):
        raise Unreadable(f"{sha}: no file list")
    if len(files) >= 300:  # GitHub caps a commit's file list; past it, assume it touches all
        raise Unreadable(f"{sha}: file list is capped at {len(files)} entries")
    return tuple(f["filename"] for f in files)


def health(workflow: str) -> dict:
    """One suite's newest verdict on main, and the merges since it last passed."""
    report = {"workflow": workflow, "state": UNKNOWN, "commit": None, "run": None,
              "suspects": [], "note": ""}
    try:
        runs = suite_runs(workflow)
    except Unreadable as error:
        report["note"] = str(error)
        return report
    latest = newest_verdict(runs)
    report["state"] = state_of(latest)
    if latest is None:
        report["note"] = "no finished run on main reached a verdict"
        return report
    report.update(commit=latest["head_sha"], run=latest["html_url"])
    if report["state"] == RED:
        passing = next((r for r in runs if r.get("conclusion") == "success"), None)
        if passing is None:
            report["note"] = "no passing run on main to compare against"
            return report
        try:
            compared = rest(f"compare/{passing['head_sha']}...{latest['head_sha']}")
            report["suspects"] = [{"sha": c["sha"], "title": c["commit"]["message"].split("\n")[0]}
                                  for c in compared.get("commits", [])]
        except Unreadable as error:
            report["note"] = str(error)
    return report


def coverage(workflow: str, commit: str) -> dict:
    """Whether `commit` is covered by a green run of `workflow`, failing closed.

    Covered means: the newest verdict at or before `commit` on main passed, AND no commit
    between that run's commit and `commit` touched this workflow's `on.push.paths`.
    """
    report = {"workflow": workflow, "state": UNKNOWN, "commit": None, "run": None, "note": ""}
    try:
        globs = trigger_paths(WORKFLOWS / workflow, "push")
        history = main_commits(commit)
        if not history or history[0]["sha"] != commit:
            raise Unreadable(f"the forge did not answer about {commit}")
        # Bounded: a run older than COMMIT_LIMIT commits is not in `rank`, so it cannot
        # cover this commit and the answer below is unknown rather than green.
        rank = {c["sha"]: index for index, c in enumerate(history)}
        run = newest_verdict(suite_runs(workflow), rank)
        if run is None:
            raise Unreadable("no finished run on main reached a verdict at or before this commit")
        report.update(commit=run["head_sha"], run=run["html_url"], state=state_of(run))
        if report["state"] != PASSED:
            report["note"] = "the newest run at or before this commit did not pass"
            return report
        later = [c["sha"] for c in history[:rank[run["head_sha"]]]]
        # A passing run ON the commit itself needs no further argument, whatever the filters.
        changed = [path for sha in later for path in commit_files(sha)]
        if later and touches(globs, changed):
            report["state"] = UNKNOWN
            report["note"] = (f"{len(later)} commit(s) since {run['head_sha'][:12]} touched this "
                             f"workflow's inputs and no later run passed")
    except Unreadable as error:
        report["state"] = UNKNOWN
        report["note"] = str(error)
    return report


# ---------------------------------------------------------------- reporting


def render(reports: list[dict], commit: str | None) -> str:
    mark = {PASSED: "PASS", RED: "RED ", UNKNOWN: "????"}
    subject = f"commit {commit}" if commit else "main"
    lines = [f"Full-suite health for {subject}:"]
    for report in reports:
        at = f" at {report['commit'][:12]}" if report["commit"] else ""
        note = f" — {report['note']}" if report["note"] else ""
        lines.append(f"  {mark[report['state']]} {report['workflow']}{at}{note}")
        for suspect in report["suspects"] if "suspects" in report else []:
            lines.append(f"         suspect {suspect['sha'][:12]} {suspect['title']}")
        if report["state"] != PASSED and report["run"]:
            lines.append(f"         run {report['run']}")
    overall = worst(r["state"] for r in reports)
    if overall == PASSED:
        lines.append("Every suite passed.")
    else:
        unresolved = [r["workflow"] for r in reports if r["state"] != PASSED]
        lines.append(f"NOT GREEN: {', '.join(unresolved)}.")
        lines.append("Fix or revert on main; re-run a suite with "
                     "`gh api -X POST repos/$GITHUB_REPOSITORY/actions/workflows/"
                     "<workflow>/dispatches -f ref=main`.")
        if commit:
            lines.append(f"Refusing to treat {commit} as a release source.")
    return "\n".join(lines)


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--commit", help="judge this commit as a release source, not main's tip")
    parser.add_argument("--json", action="store_true", help="print the reports as JSON")
    parser.add_argument("--workflow", action="append", metavar="FILE",
                        help="only this suite (repeatable); defaults to every suite")
    args = parser.parse_args(argv)
    suites = args.workflow or list(SUITES)
    unknown = [w for w in suites if not (WORKFLOWS / w).is_file()]
    if unknown:
        parser.error(f"no such workflow: {', '.join(unknown)}")
    if args.commit and not SHA_RE.fullmatch(args.commit):
        parser.error("--commit takes a full commit SHA")
    reports = [coverage(w, args.commit) if args.commit else health(w) for w in suites]
    print(json.dumps(reports, indent=2) if args.json else render(reports, args.commit))
    return EXIT[worst(r["state"] for r in reports)]


if __name__ == "__main__":
    sys.exit(main())
