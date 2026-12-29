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
  * BUT READING BACK MUST NOT PRESENT AN OLD ANSWER AS THE CURRENT ONE. A job asking for a
    runner label GitHub no longer provides is never scheduled and ends `cancelled`, which
    looks the same on the run. `unscheduled_job()` tells the two apart from the jobs, and
    such a run is reported as `no verdict since <commit>` over whatever verdict lies below
    it — so a red from weeks ago cannot read as this week's news, and a pass below one
    cannot read as green.
  * A PATH-FILTERED SUITE NEEDS NO RUN ON EVERY COMMIT. zk-toolchain only runs when the ZK
    tree moves. A commit counts as covered when the newest verdict at or before it passed
    AND no later commit up to it touched that workflow's `on.push.paths`. A suite whose
    push leg has NO paths filter needs a passing run on the commit itself.

  * NOT FINISHED IS NOT BROKEN. The version commit lands on main and the tag job starts at
    once, while the suites need an hour or more, so the release gate always refuses the
    first time. With nothing red and only unfinished suites, `--commit` says NOT READY YET
    and prints the one call that runs the tag job again. It still exits non-zero.

Exit codes: 0 every suite passed · 1 at least one suite is red · 2 nothing red but at least
one answer is unknown. `--commit` uses the same codes for the commit it is asked about.

    scripts/main_health.py [--commit <sha>] [--json]

GITHUB_REPOSITORY names the repository; outside a workflow the `origin` remote of this
checkout is used instead, so the merge script needs no environment.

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

# The suites whose green-ness defines a healthy main. `ci-main` is here because it runs the
# required check's own suite again after the merge, over the per-job layout: a merge that
# reds it is the same emergency. (`ci-fast.yml` itself runs on pull requests and in the
# merge queue only, so it has no run on main to read.) Advisory lanes
# (deploy-lint, deploy-terraform-lint) are deliberately absent — their findings are
# swallowed by design, so they cannot be red. scripts/tests/test_pr_trigger_policy.py keeps
# this list inside the set of workflows that run post-merge.
SUITES = (
    "ci-main.yml",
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
# How many suspects to print. A suite that has not passed for weeks has hundreds, and a
# wall of them is not a triage aid; the count and the newest are what say how bad it is.
SUSPECT_LIMIT = 10
# How many newer cancelled runs to look inside before giving up on finding a stalled one.
STALL_SCAN_LIMIT = 10
PASSED, RED, UNKNOWN = "passed", "red", "unknown"
# How far back this script will walk main, and how many of a workflow's runs it reads. Past
# either bound every answer is unknown, never green.
COMMIT_LIMIT, RUN_LIMIT = 300, 100
SHA_RE = re.compile(r"[0-9a-f]{40}|[0-9a-f]{64}")


class Unreadable(RuntimeError):
    """The forge could not be read, so the answer is unknown — never green."""


REMOTE_RE = re.compile(r"(?:github\.com[:/])([^/\s]+/[^/\s]+?)(?:\.git)?\Z")


@functools.lru_cache(maxsize=None)
def repository() -> str:
    """`owner/repo`: the workflow environment, else this checkout's origin remote.

    A merge script runs this from a shell, where GITHUB_REPOSITORY is not set; reporting a
    KeyError per suite told the caller nothing. The remote is the same answer the operator
    would give, and an unreadable remote is still unknown, never green.
    """
    return os.environ.get("GITHUB_REPOSITORY") or remote_url()


def remote_url() -> str:
    """`owner/repo` from `git remote get-url origin`."""
    try:
        url = subprocess.run(["git", "remote", "get-url", "origin"], check=True,
                             stdout=subprocess.PIPE, text=True,
                             cwd=str(ROOT)).stdout.strip()
    except (OSError, subprocess.SubprocessError) as error:
        raise Unreadable(
            "GITHUB_REPOSITORY is unset and the origin remote could not be read "
            f"({error}); pass the repository in the environment") from error
    found = REMOTE_RE.search(url)
    if not found:
        raise Unreadable(
            f"GITHUB_REPOSITORY is unset and {url!r} is not a GitHub remote; "
            "pass the repository in the environment")
    return found.group(1)


def rest(path: str):
    """One REST read, `path` relative to the current repository."""
    try:
        return json.loads(gh("api", f"repos/{repository()}/{path}"))
    except Unreadable:
        raise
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
def run_jobs(run_id: int) -> tuple[dict, ...]:
    """Every job of one run."""
    data = rest(f"actions/runs/{run_id}/jobs?per_page=100")
    jobs = data.get("jobs") if isinstance(data, dict) else None
    if not isinstance(jobs, list):
        raise Unreadable(f"run {run_id}: no job list")
    return tuple(jobs)


# A job that got as far as an answer of its own. `skipped` counts: a conditional job that
# did not apply is settled, not outstanding.
SETTLED = frozenset({"success", "failure", "timed_out", "skipped"})


def unscheduled_job(run: dict) -> str | None:
    """The job of a cancelled run that no runner ever took, if that is what happened.

    A replaced run and a run holding an unschedulable job both conclude `cancelled`, and
    the run itself does not say which. The jobs do. A run is stalled when:

      * at least one job SUCCEEDED, so the run was really progressing and not just queued;
      * at least one job was cancelled having never been assigned a runner; and
      * every OTHER job settled — nothing was cancelled while a runner was executing it.

    The last clause is what rules out a replacement, and it is not optional: a run replaced
    ten minutes in has a finished job or two and a pile of never-assigned ones, and without
    it `gui.yml` reported such a run as stalled. When a push supersedes a run, whatever is
    executing is killed WITH its runner recorded; when an image no longer exists, the rest
    of the run finishes normally and that one job is all that is left.
    """
    try:
        jobs = run_jobs(run["id"])
    except Unreadable:
        return None  # no evidence either way; the run's own verdict stands
    unscheduled = [j for j in jobs
                   if j.get("conclusion") == "cancelled" and not j.get("runner_name")]
    if not unscheduled or not any(j.get("conclusion") == "success" for j in jobs):
        return None
    outstanding = [id(j) for j in unscheduled]
    if not all(j.get("conclusion") in SETTLED for j in jobs if id(j) not in outstanding):
        return None  # something was killed mid-flight: an ordinary replacement
    return unscheduled[0].get("name") or "an unnamed job"


def stalled_since(runs: list[dict], verdict: dict | None) -> tuple[dict, str] | None:
    """The newest run above `verdict` that ended cancelled with a job no runner took."""
    scanned = 0
    for run in runs:
        if verdict is not None and run["id"] == verdict["id"]:
            break
        if run.get("conclusion") != "cancelled":
            continue
        scanned += 1
        if scanned > STALL_SCAN_LIMIT:
            break
        job = unscheduled_job(run)
        if job:
            return run, job
    return None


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
        else:
            try:
                compared = rest(f"compare/{passing['head_sha']}...{latest['head_sha']}")
                merges = [{"sha": c["sha"], "title": c["commit"]["message"].split("\n")[0]}
                          for c in compared.get("commits", [])]
                report["suspect_count"] = len(merges)
                report["suspects"] = merges[:SUSPECT_LIMIT]
            except Unreadable as error:
                report["note"] = str(error)
    stalled = stalled_since(runs, latest)
    if stalled:
        run, job = stalled
        report["state"] = worst([report["state"], UNKNOWN])
        report["stalled"] = {"commit": run["head_sha"], "job": job, "run": run["html_url"]}
        report["note"] = (
            f"no verdict since {run['head_sha'][:12]}: {job} was never assigned a runner, "
            "so the run ended cancelled" + (
                f" and the newest verdict below it is {latest['head_sha'][:12]}"
                if latest is not None else ""))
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


def named_repository() -> str:
    """`owner/repo` for a message, or a placeholder when even that is unreadable."""
    try:
        return repository()
    except Unreadable:
        return "<owner/repo>"


def rerun_command() -> str:
    """The exact call that runs this workflow's failed jobs again.

    Inside a workflow GITHUB_RUN_ID names this very run, so the command is literal and can
    be pasted. Outside one there is no run to name.
    """
    run_id = os.environ.get("GITHUB_RUN_ID") or "<run id>"
    return f"gh api -X POST repos/{named_repository()}/actions/runs/{run_id}/rerun-failed-jobs"


def render(reports: list[dict], commit: str | None) -> str:
    mark = {PASSED: "PASS", RED: "RED ", UNKNOWN: "????"}
    subject = f"commit {commit}" if commit else "main"
    lines = [f"Full-suite health for {subject}:"]
    for report in reports:
        at = f" at {report['commit'][:12]}" if report["commit"] else ""
        note = f" — {report['note']}" if report["note"] else ""
        lines.append(f"  {mark[report['state']]} {report['workflow']}{at}{note}")
        shown = report.get("suspects") or []
        total = report.get("suspect_count", len(shown))
        if total:
            lines.append(f"         {total} merge(s) since this suite last passed")
        for suspect in shown:
            lines.append(f"         suspect {suspect['sha'][:12]} {suspect['title']}")
        if total > len(shown):
            lines.append(f"         ... and {total - len(shown)} more, "
                         f"up to {report['commit'][:12]}")
        if report.get("stalled"):
            lines.append(f"         stalled run {report['stalled']['run']}")
        if report["state"] != PASSED and report["run"]:
            lines.append(f"         run {report['run']}")
    overall = worst(r["state"] for r in reports)
    if overall == PASSED:
        lines.append("Every suite passed.")
        return "\n".join(lines)
    unresolved = [r["workflow"] for r in reports if r["state"] != PASSED]
    if overall == UNKNOWN and commit:
        # The ordinary release shape: the version commit lands, the tag job starts at
        # once, and the suites need an hour or more. Nothing is wrong — the answer is not
        # in yet. Saying so, with the one call that asks again, is the difference between
        # a release that waits and a release someone thinks is broken.
        lines.append(f"NOT READY YET: {', '.join(unresolved)} "
                     "— no suite is red, these have not finished on this commit.")
        lines.append(f"Wait for them, then run the tag job again:\n  {rerun_command()}")
        lines.append(f"Refusing to treat {commit} as a release source until then.")
        return "\n".join(lines)
    lines.append(f"NOT GREEN: {', '.join(unresolved)}.")
    lines.append("Fix or revert on main; re-run a suite with "
                 f"`gh api -X POST repos/{named_repository()}/actions/workflows/"
                 "<workflow>/dispatches -f ref=main`.")
    if commit:
        lines.append(f"Refusing to treat {commit} as a release source.")
        lines.append(f"Once it is green, run the tag job again:\n  {rerun_command()}")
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
