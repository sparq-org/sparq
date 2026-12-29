#!/usr/bin/env python3
"""Is `main` green, and may this commit be released? Read-only, `gh api` REST only.

Only `ci-fast` gates a merge. Every other suite runs AFTER the merge, once for several merges
(scripts/post_merge_batch.py), so a regression those suites catch reaches main before anyone
sees it. Two callers need an answer from here, and they are asking different questions:

  * the merge script, before it merges the next pull request — `scripts/main_health.py`
    reports, per suite, the newest run on `main` itself, whatever its status, and when that
    run has reached no verdict, the last verdict before it and the merges since the last
    green one (the suspects for a revert). A pass from before the newest merges is reported
    as one: the suite has not run on them yet;
  * the release path — `scripts/main_health.py --commit <sha>` allows a tag only when every
    suite has a PASSING RUN ON THAT EXACT COMMIT.

THE RELEASE RULE IS DELIBERATELY BLUNT: a passing run whose `head_sha` IS the commit, from
this repository, started by `push`, `schedule` or `workflow_dispatch`, on any branch. No
ancestry, no path filters, no "an earlier run covers it". The clever version asked whether
each suite's inputs had moved since its last pass, and it was wrong in a way that could not
be fixed from the outside: when a version commit's run was replaced, failed, or never
started, NOTHING anyone could do would make that commit green, because every remedy runs a
later commit. A run can always be put on an exact commit — dispatch the suite on a branch
that points at it — so this rule can always be satisfied, and `dispatch_commands()` prints
the commands that satisfy it.

RULES THIS FILE KEEPS:
  * UNKNOWN IS NOT GREEN. No run, a listing this script could not read, a run still
    queued or in progress: all exit non-zero. A release is refused on an unknown exactly
    as on a red.
  * `cancelled` HAS THREE MEANINGS AND ONLY THE JOB'S ANNOTATIONS TELL THEM APART. GitHub
    writes `cancelled` for a run a newer push replaced (no verdict, nothing to do), for a job
    that ran out of time (red: the lane is hanging) and for a job no runner ever accepted
    (no verdict, and the remedy is to start the run again — not to wait and not to fix the
    code). `lib/run_outcomes.py` holds those checks; the timeout one is shared with
    `scripts/nightly_alert.py` so the alert that opens an issue and the report the merge
    script trusts cannot disagree about whether a lane is failing. A report that names the
    third case also prints the command that clears it.
  * ONLY THIS REPOSITORY'S OWN RUNS COUNT. `branch=main` matches the head branch NAME, so a
    `pull_request` run from a fork whose branch is called `main` appears in that list — and
    on a pull request the workflow file comes from the fork. Only `push`, `schedule` and
    `workflow_dispatch` runs whose head repository is this one are read.
  * A RUN BEING RE-RUN IS NOT A PASS. Listing only `completed` runs would drop a failing
    run the moment someone re-ran it and let the previous pass answer in its place, so no
    status filter is used and an unfinished newest run reads as unknown.
  * NOT FINISHED IS NOT BROKEN. The version commit lands on main and the tag job starts
    within seconds, while the suites need far longer, so the release gate always
    refuses the first time. With nothing red it says NOT READY YET and prints what to do.

Exit codes: 0 every suite passed · 1 at least one suite is red · 2 nothing red but at least
one answer is unknown. `--commit` uses the same codes for the commit it is asked about.

    scripts/main_health.py [--commit <sha>] [--release-plz] [--json]

GITHUB_REPOSITORY names the repository; outside a workflow the `origin` remote of this
checkout is used instead, so the merge script needs no environment.

This script never writes: no issue, no dispatch, no tag, no branch. It only reads, and it
prints the commands for a person or an agent to run.
"""
from __future__ import annotations

import argparse
from concurrent.futures import ThreadPoolExecutor
import functools
import json
import os
from pathlib import Path
import re
import subprocess
import sys

sys.path.insert(0, str(Path(__file__).resolve().parent))
from lib import post_merge  # noqa: E402
from lib.bot_issues import gh  # noqa: E402
from lib.release_tags import Unreadable as TagUnreadable  # noqa: E402
from lib.release_tags import release_tag_exists, workspace_version  # noqa: E402
from lib.run_outcomes import (job_timed_out, no_runner_took_it,  # noqa: E402
                             stopped_from_outside)

ROOT = Path(__file__).resolve().parents[1]
WORKFLOWS = ROOT / ".github/workflows"

# The suites whose green-ness defines a healthy main, and which a release commit must have a
# passing run of. `ci-main` is here because it runs the required check's own suite again
# after the merge, over the per-job layout: a merge that reds it is the same emergency.
# (`ci-fast.yml` itself runs on pull requests and in the merge queue only, so it has no run
# on main to read.) Advisory lanes (deploy-lint, deploy-terraform-lint) are deliberately
# absent: their findings are swallowed by design, so they cannot be red. Three suites below
# still pass when part of what they run fails: `site-visual` and `site-e2e-hero` are advisory
# (their failures open an issue instead), and `notation3tests` only reports its score. The
# same holds for the advisory macOS rows and the desktop end-to-end job of `gui`.
# scripts/tests/test_pr_trigger_policy.py keeps this list inside the set of workflows that
# run post-merge, and scripts/tests/test_main_health.py requires every one of them to accept
# a `workflow_dispatch`: without that, a commit with no run could never be made releasable.
SUITES = (
    "ci-main.yml",
    "zk-toolchain.yml",
    "zk-exact-engine.yml",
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
    "lws-flip-drill.yml",
    "vectors-aarch64.yml",
    "xpath-differential.yml",
    "notation3tests.yml",
    "docs.yml",
    "sparql-crdt-lean.yml",
    "zk-sparql-lean.yml",
    "vc-api-interop.yml",
)
# Events that are this repository's own answer about a commit. A `pull_request` run is the
# contributor's answer about their merge preview, and its workflow file is theirs.
TRUSTED_EVENTS = frozenset({"push", "schedule", "workflow_dispatch"})
# Conclusions that are a plain verdict. `cancelled` is not one: see the header.
RED_CONCLUSIONS = frozenset({"failure", "timed_out", "startup_failure"})
# How many suspects to print. A suite that has not passed for weeks has hundreds, and a
# wall of them is not a triage aid; the count and the newest are what say how bad it is.
SUSPECT_LIMIT = 10
PASSED, RED, UNKNOWN = "passed", "red", "unknown"
# How many of a workflow's runs this script reads. Past that bound the answer is unknown,
# never green.
RUN_LIMIT = 100
# How many runs before a silent one are read for the last verdict. Telling a replaced run from
# one that hit its time limit takes a request per job, and a burst of merges leaves dozens.
LOOK_BACK = 10
SHA_RE = re.compile(r"[0-9a-f]{40}|[0-9a-f]{64}")
EXIT = {PASSED: 0, RED: 1, UNKNOWN: 2}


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


def rest_pages(path: str, key: str, limit: int) -> list[dict]:
    """At most `limit` items of a paginated list, oldest page first."""
    items: list[dict] = []
    for page in range(1, limit // 100 + 2):
        sep = "&" if "?" in path else "?"
        batch = rest(f"{path}{sep}per_page=100&page={page}")[key]
        if not isinstance(batch, list):
            raise Unreadable(f"{path}: expected a list of {key}")
        items += batch
        if len(batch) < 100 or len(items) >= limit:
            break
    return items[:limit]


# ---------------------------------------------------------------- reading a run


def ours(run: dict) -> bool:
    """Is this run this repository's own answer, rather than a contributor's preview?"""
    return (run.get("event") in TRUSTED_EVENTS
            and (run.get("head_repository") or {}).get("full_name") == repository())


def suite_runs(workflow: str, *, head_sha: str | None = None,
               limit: int | None = None) -> list[dict]:
    """This repository's own runs of one workflow, newest first.

    With `head_sha`, every branch counts — a suite dispatched on a branch that points at
    the commit is exactly how a commit with no run is made releasable. Without it, only
    `main`. No status filter either way: see the header.
    """
    query = f"head_sha={head_sha}" if head_sha else "branch=main"
    runs = rest_pages(f"actions/workflows/{workflow}/runs?{query}",
                      "workflow_runs", limit or RUN_LIMIT)
    return sorted((r for r in runs if ours(r)), key=lambda r: r["id"], reverse=True)


@functools.lru_cache(maxsize=None)
def run_jobs(run_id: int) -> tuple[dict, ...]:
    """Every job of one run."""
    data = rest(f"actions/runs/{run_id}/jobs?per_page=100")
    jobs = data.get("jobs") if isinstance(data, dict) else None
    if not isinstance(jobs, list):
        raise Unreadable(f"run {run_id}: no job list")
    return tuple(jobs)


@functools.lru_cache(maxsize=None)
def job_notes(job_id: int) -> tuple[str, ...]:
    """The failure annotations of one job."""
    data = rest(f"check-runs/{job_id}/annotations?per_page=100")
    if not isinstance(data, list):
        raise Unreadable(f"job {job_id}: no annotation list")
    return tuple(a["message"] or "" for a in data if a.get("annotation_level") == "failure")


# Job conclusions that are something going wrong, as opposed to a pass or a skip.
BAD_JOBS = frozenset({"failure", "cancelled", "timed_out", "startup_failure"})


def job_summary(run: dict) -> dict:
    """What actually went wrong in this run, job by job.

    Three outcomes matter and a run's own conclusion does not distinguish them:

      * `timed_out` — a job hit its limit. GitHub ends that job, and often the whole run, as
        `cancelled`, the same word it uses for a replacement; only the annotation separates
        them. Without this a hanging suite reads as "replaced" forever and never alerts.
      * `unscheduled` — no runner ever accepted the job. GitHub says so outright in a failure
        annotation, for a retired runner image and for a plain capacity shortage alike. The
        run's own conclusion for this is `cancelled` sometimes and `failure` other times
        (v0.1.10's release run concluded `failure` with two such jobs and nothing else wrong),
        so it has to be read from the jobs.
      * `failed` — anything else that went wrong: a real verdict on the code.
      * `collateral` — a job the run's own cancellation killed, or one that simply never
        started and left no annotation. Not a verdict either way.

    An unreadable job or annotation list yields nothing, which leaves the run's own
    conclusion standing — never green.
    """
    found = {"timed_out": [], "unscheduled": [], "failed": [], "collateral": [],
             "passed": [], "readable": True}
    try:
        jobs = run_jobs(run["id"])
    except Unreadable:
        found["readable"] = False
        return found
    for job in jobs:
        name = job.get("name") or "an unnamed job"
        conclusion = job.get("conclusion")
        if conclusion == "success":
            found["passed"].append(name)
        if conclusion not in BAD_JOBS:
            continue
        try:
            notes = job_notes(job["id"])
        except Unreadable:
            found["readable"] = False
            notes = ()
        if job_timed_out(conclusion, notes):
            found["timed_out"].append(name)
        elif no_runner_took_it(notes):
            found["unscheduled"].append(name)
        elif conclusion == "cancelled":
            found["collateral"].append(name)
            if not job.get("runner_name") and not stopped_from_outside(notes):
                # Structural fallback for when annotations are gone or were never written:
                # cancelled with NO runner recorded. A run a newer push replaced kills
                # whatever is EXECUTING, with its runner recorded, which is what keeps this
                # from reading gui.yml's genuinely replaced runs as stalled.
                found.setdefault("never_started", []).append(name)
        else:
            found["failed"].append(name)
    return found


def ran_out_of_time(run: dict) -> bool:
    """Did a job of this run hit its time limit?"""
    return bool(job_summary(run)["timed_out"])


def unscheduled_job(run: dict) -> str | None:
    """A job no runner took, when that is the ONLY thing that went wrong in this run.

    "Only" is the load-bearing word. A run where a test genuinely failed AND a job went
    unacquired is still a verdict on the code, and saying "just run it again" about it would
    be telling someone to ignore a real failure.
    """
    found = job_summary(run)
    if found["timed_out"] or found["failed"]:
        return None
    if found["unscheduled"]:
        return found["unscheduled"][0]
    stalled = found.get("never_started") or []
    if not stalled or not found["passed"]:
        return None
    # The fallback needs every other job settled; `collateral` beyond the stalled ones means
    # something was killed mid-flight, which is what a replacement looks like.
    if set(found["collateral"]) - set(stalled):
        return None
    return stalled[0]


def run_state(run: dict) -> str:
    """PASSED, RED or UNKNOWN for one run."""
    if run.get("status") != "completed":
        return UNKNOWN  # queued or in progress: not ready, and certainly not green
    conclusion = run.get("conclusion")
    if conclusion == "success":
        return PASSED
    if needs_a_rerun(run):
        # Nothing about the code is in question; the run simply never happened.
        return UNKNOWN
    if conclusion in RED_CONCLUSIONS:
        return RED
    if conclusion == "cancelled":
        return RED if ran_out_of_time(run) else UNKNOWN
    return UNKNOWN  # neutral, action_required, skipped, or anything GitHub adds later


def describe(run: dict) -> str:
    """Why this run is in the state it is, in words, so the report can be acted on."""
    status, conclusion = run.get("status"), run.get("conclusion")
    if status != "completed":
        return f"{status.replace('_', ' ')} since {run['created_at'][:16].replace('T', ' ')}"
    if conclusion == "success":
        return ""
    if ran_out_of_time(run):
        return "a job exceeded its time limit (GitHub records that as cancelled)"
    job = unscheduled_job(run)
    if job:
        return (f"{conclusion}: no runner ever took {job} — no verdict on the code; "
                "run it again")
    if conclusion == "cancelled":
        return "cancelled, most likely replaced by a newer run — no verdict"
    if conclusion == "startup_failure":
        return "the run could not start"
    if conclusion == "failure":
        return "failed"
    return f"concluded {conclusion} — no verdict"


def needs_a_rerun(run: dict) -> bool:
    """Is this run's silence something a re-run fixes, rather than waiting or a code fix?

    One shape qualifies: a finished run whose only trouble was a job no runner accepted. The
    run's own conclusion for that is `cancelled` sometimes and `failure` other times, so both
    are considered, and `unscheduled_job` refuses whenever anything else also went wrong.
    Every caller that reports an unknown for such a run owes the reader that command.
    """
    return (run.get("status") == "completed"
            and run.get("conclusion") in ("cancelled", "failure")
            and unscheduled_job(run) is not None)


def worst(states) -> str:
    states = list(states)
    return RED if RED in states else UNKNOWN if UNKNOWN in states else PASSED


# ---------------------------------------------------------------- main's health


def suspects(runs: list[dict], newest: dict) -> tuple[int, list[dict]]:
    """(how many merges since the last green run, the first SUSPECT_LIMIT of them)."""
    # The conclusion alone says "passed"; `run_state` would read the jobs of every run since.
    green = next((r for r in runs if r.get("conclusion") == "success"), None)
    if green is None:
        return 0, []
    try:
        compared = rest(f"compare/{green['head_sha']}...{newest['head_sha']}")
    except Unreadable:
        return 0, []
    merges = [{"sha": c["sha"], "title": c["commit"]["message"].split("\n")[0]}
              for c in compared.get("commits", [])]
    # `total_commits` counts them all; `commits` stops at 250, so prefer the count.
    return max(int(compared.get("total_commits") or 0), len(merges)), merges[:SUSPECT_LIMIT]


@functools.lru_cache(maxsize=None)
def merged_since(commit: str) -> tuple[int, tuple[str, ...] | None]:
    """(how many merges main has on top of this commit, the files they changed); None for the
    files when the comparison does not list them all."""
    compared = rest(f"compare/{commit}...main")
    files = compared.get("files")
    if compared.get("status") not in ("ahead", "identical") or files is None or len(files) >= 300:
        return int(compared.get("total_commits") or 0), None
    return int(compared["total_commits"]), tuple(
        name for f in files for name in (f["filename"], f.get("previous_filename")) if name)


def untested(workflow: str, commit: str) -> str:
    """What was merged after the commit this suite passed on, when the suite reads any of it."""
    try:
        count, files = merged_since(commit)
    except Unreadable:
        return "cannot tell what was merged since"
    if files is not None and not any(post_merge.matches(entry.paths, files)
                                     for entry in post_merge.suites().get(workflow, ())):
        return ""
    return f"not run yet on what the {count} merge(s) since then changed"


def health(workflow: str) -> dict:
    """One suite's newest run on main, and what to look at when it is not green."""
    report = {"workflow": workflow, "state": UNKNOWN, "commit": None, "run": None,
              "note": "", "suspects": [], "suspect_count": 0, "rerun": None, "untested": ""}
    try:
        runs = suite_runs(workflow)
    except Unreadable as error:
        report["note"] = str(error)
        return report
    if not runs:
        report["note"] = "no run of this suite on main"
        return report
    newest = runs[0]
    report.update(commit=newest["head_sha"], run=newest["html_url"],
                  state=run_state(newest), note=describe(newest))
    if report["state"] == UNKNOWN and needs_a_rerun(newest):
        report["rerun"] = newest["id"]
    if report["state"] == UNKNOWN:
        # The newest run says nothing, so say what the last thing to say anything said.
        previous = next((r for r in runs[1:LOOK_BACK + 1] if run_state(r) in (PASSED, RED)),
                        None)
        if previous is None:
            report["note"] += f"; no verdict in the {LOOK_BACK} runs before it either"
        else:
            state = run_state(previous)
            report["last_verdict"] = {"state": state, "commit": previous["head_sha"],
                                      "run": previous["html_url"]}
            report["note"] += (f"; the last verdict was {state} at "
                               f"{previous['head_sha'][:12]}")
    if report["state"] != PASSED:
        report["suspect_count"], report["suspects"] = suspects(runs, newest)
    else:
        report["untested"] = report["note"] = untested(workflow, newest["head_sha"])
    return report


# ---------------------------------------------------------------- release coverage


def release_state(workflow: str, commit: str) -> dict:
    """Does `workflow` have a passing run on exactly this commit?"""
    report = {"workflow": workflow, "state": UNKNOWN, "commit": commit, "run": None,
              "note": "", "missing": False, "rerun": None}
    try:
        runs = suite_runs(workflow, head_sha=commit)
    except Unreadable as error:
        report["note"] = str(error)
        return report
    if not runs:
        report["note"] = "no run of this suite on this commit"
        report["missing"] = True
        return report
    newest = runs[0]  # the newest run at this commit decides; re-runs keep the run id
    report.update(run=newest["html_url"], state=run_state(newest), note=describe(newest))
    if report["state"] == UNKNOWN and needs_a_rerun(newest):
        report["rerun"] = newest["id"]
    elif report["state"] == UNKNOWN and newest.get("status") == "completed":
        report["missing"] = True  # finished without judging: only a fresh run can answer
    return report


def main_is_at(commit: str) -> bool:
    """Is `main` still pointing at this commit?"""
    try:
        return rest("commits/main")["sha"] == commit
    except (Unreadable, KeyError, TypeError):
        return False  # assume it moved: the branch recipe works either way


# ---------------------------------------------------------------- reporting


def named_repository() -> str:
    """`owner/repo` for a message, or a placeholder when even that is unreadable."""
    try:
        return repository()
    except Unreadable:
        return "<owner/repo>"


def rerun_command(run_id: int | str | None = None) -> str:
    """The call that runs a run's failed jobs again.

    It takes the `cancelled` ones too, so it also restarts a job no runner ever took, and
    leaves what already finished alone. A whole-run `/rerun` would repeat everything, which
    for a release run means pushing the container image a second time.
    """
    target = run_id or os.environ.get("GITHUB_RUN_ID") or "<run id>"
    return f"gh api -X POST repos/{named_repository()}/actions/runs/{target}/rerun-failed-jobs"


def dispatch_commands(workflows: list[str], commit: str) -> list[str]:
    """Exactly what to run so these suites have a run on this commit.

    This is the half of the blunt release rule that makes it fair: the rule can always be
    satisfied, and these are the commands that satisfy it.
    """
    repo = named_repository()
    if main_is_at(commit):
        return [f"gh api -X POST repos/{repo}/actions/workflows/{w}/dispatches -f ref=main"
                for w in workflows] + [
                    "# when they have all passed, run the tag job again:", rerun_command()]
    branch = f"release-check-{commit[:12]}"
    return (
        [f"# main has moved on, so point a branch at {commit[:12]} and dispatch there:",
         f"gh api -X POST repos/{repo}/git/refs -f ref=refs/heads/{branch} "
         f"-f sha={commit}"]
        + [f"gh api -X POST repos/{repo}/actions/workflows/{w}/dispatches -f ref={branch}"
           for w in workflows]
        + ["# when they have all passed, run the tag job again:", rerun_command(),
           "# and then delete the branch:",
           f"gh api -X DELETE repos/{repo}/git/refs/heads/{branch}"]
    )


def render(reports: list[dict], commit: str | None) -> str:
    mark = {PASSED: "PASS", RED: "RED ", UNKNOWN: "????"}
    subject = f"commit {commit[:12]}" if commit else "main"
    lines = [f"Full-suite health for {subject}:"]
    for report in reports:
        at = f" at {report['commit'][:12]}" if report["commit"] and not commit else ""
        note = f" — {report['note']}" if report["note"] else ""
        lines.append(f"  {mark[report['state']]} {report['workflow']}{at}{note}")
        shown, total = report.get("suspects") or [], report.get("suspect_count", 0)
        if total:
            lines.append(f"         {total} merge(s) since this suite last passed")
        for suspect in shown:
            lines.append(f"         suspect {suspect['sha'][:12]} {suspect['title']}")
        if total > len(shown):
            lines.append(f"         ... and {total - len(shown)} more, up to "
                         f"{report['commit'][:12]}")
        if report["state"] != PASSED and report["run"]:
            lines.append(f"         run {report['run']}")
    overall = worst(r["state"] for r in reports)
    if overall == PASSED:
        behind = [r["workflow"] for r in reports if r.get("untested")]
        lines.append(f"Every suite has a passing run on {commit[:12]}. It may be released."
                     if commit else "Every suite passed." if not behind else
                     "Every suite passed the last time it ran. Not yet known to pass with the "
                     "newest merges: " + ", ".join(behind) + ".")
        return "\n".join(lines)
    red = [r for r in reports if r["state"] == RED]
    unknown = [r for r in reports if r["state"] == UNKNOWN]
    if not commit:
        lines.append("NOT GREEN: " + ", ".join(r["workflow"] for r in red + unknown) + ".")
        lines.append("Fix or revert on main; re-run a suite with "
                     f"`gh api -X POST repos/{named_repository()}/actions/workflows/"
                     "<workflow>/dispatches -f ref=main`.")
        for report in (r for r in unknown if r.get("rerun")):
            lines.append(f"  {report['workflow']} only needs those jobs started again: "
                         f"{rerun_command(report['rerun'])}")
        return "\n".join(lines)
    if red:
        lines.append("RED AT THIS COMMIT: "
                     + ", ".join(r["workflow"] for r in red) + ".")
        lines.append(f"{commit[:12]} cannot be released. Land a new version commit carrying "
                     "the fix, and release that one.")
        lines.append("Only if the failure was not this commit's fault — an infrastructure "
                     "failure, a flake, a timeout with no cause in the diff — re-run that "
                     "suite and ask again:")
        for report in red:
            lines.append(f"  {report['workflow']}: "
                         f"{rerun_command(str(report['run']).rsplit('/', 1)[-1])}")
    if unknown:
        restart = [r for r in unknown if r.get("rerun")]
        waiting = [r["workflow"] for r in unknown
                   if not r.get("missing") and not r.get("rerun")]
        gone = [r["workflow"] for r in unknown if r.get("missing")]
        lines.append("NOT READY YET: " + ", ".join(r["workflow"] for r in unknown) + ".")
        if restart:
            lines.append("  No runner ever took a job of these, so they never judged "
                         "the commit. Start those jobs again, then run the tag job again:")
            for report in restart:
                lines.append(f"    {report['workflow']}: "
                             f"{rerun_command(report['rerun'])}")
            lines.append(f"    {rerun_command()}")
        if waiting:
            lines.append("  Still running, or unreadable (each suite's state is above): "
                         + ", ".join(waiting) + " — wait, then run the tag job again:")
            lines.append(f"    {rerun_command()}")
        if gone:
            lines.append("  No verdict on this commit and none on its way (no run, or one that "
                         "was replaced), so waiting will not help: " + ", ".join(gone) + ".")
            lines += [f"    {line}" for line in dispatch_commands(gone, commit)]
    if not red:
        lines.append(f"Refusing to treat {commit[:12]} as a release source until then.")
    return "\n".join(lines)


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--commit", help="may this exact commit be released?")
    parser.add_argument("--release-plz", action="store_true",
                        help="exit 0 when the workspace version is already tagged")
    parser.add_argument("--json", action="store_true", help="print the reports as JSON")
    parser.add_argument("--workflow", action="append", metavar="FILE",
                        help="only this suite (repeatable); defaults to every suite")
    args = parser.parse_args(argv)
    suites = args.workflow or list(SUITES)
    missing = [w for w in suites if not (WORKFLOWS / w).is_file()]
    if missing:
        parser.error(f"no such workflow: {', '.join(missing)}")
    if args.commit and not SHA_RE.fullmatch(args.commit):
        parser.error("--commit takes a full commit SHA")
    if args.release_plz:
        # The tag job runs on EVERY push to main with the last version commit as target.
        # Between releases there is nothing to tag, and the cadence guard above it passes
        # quietly in that case; this has to as well, or release-plz is red on ordinary
        # merges and its first real refusal looks like all the others. Inside the script,
        # not as a step `if:`, so the gate itself cannot be switched off from the workflow.
        try:
            version = workspace_version(ROOT)
            if release_tag_exists(named_repository(), version):
                print(f"v{version} is already tagged, so there is nothing to release from "
                      f"this push and no suite to require. Exiting 0.")
                return 0
            print(f"v{version} is not tagged yet: a release of {version} is pending, so "
                  f"every suite must have a passing run on the commit to be tagged.")
        except TagUnreadable as error:
            print(f"Cannot tell whether this version is tagged ({error}); "
                  f"judging the commit rather than assuming there is nothing to do.")
    # Every read is a separate request and the suites are independent. `map` keeps the order.
    with ThreadPoolExecutor(max_workers=8) as pool:
        reports = list(pool.map(
            lambda w: release_state(w, args.commit) if args.commit else health(w), suites))
    print(json.dumps(reports, indent=2) if args.json else render(reports, args.commit))
    return EXIT[worst(r["state"] for r in reports)]


if __name__ == "__main__":
    sys.exit(main())
