#!/usr/bin/env python3
"""Keep one open issue per workflow that has failed on main.

nightly-alerts.yml handles outright failures. After each merge and on the hourly schedule,
post-merge.yml runs `--catch-up` for every watched workflow. It checks for recoveries,
advisory failures, timeouts and failures that sent no completion event to nightly-alerts.yml.

Scheduled runs, pushes and dispatches of suites in ci/post-merge.toml share one issue per
workflow file. A person's dispatch counts only when it does the same work as the suite.

The description is status only and is rewritten each time: the jobs that failed and have not
passed since, with the latest error text. A job leaves that list only by passing; one that
was skipped stays, marked as not run since. Comments are for news:

  * every finding of a fuzz lane (scripts/ci_report_finding.py), once per finding. Nothing
    overwrites it: those lanes try new inputs each night, so a later pass proves nothing
    about it, and their issue never claims a recovery;
  * a job that had not failed before in this episode, or a failure after a recorded pass.
    The issue closes when every listed job has passed, except on fuzz lanes. Numbered
    shards count as one job because the failing test can move between shards. A job
    that passes and fails again while others stay red is silent by design.

Runs can finish out of order (a long run outlasts the next one). A job that a newer completed run
of any of these events also ran is judged by that run, not by this one.

GitHub reports a job timeout as `cancelled`, so the job's annotations tell a timeout from a
run that was superseded or stopped by a person, which is not a failure.

Comments carry a hidden marker and are posted before the description that records them, so a
retry posts what is missing and nothing twice. Any API error is fatal.

    GITHUB_REPOSITORY=owner/repo scripts/nightly_alert.py <run id> | --catch-up [--dry-run]
"""
from __future__ import annotations

import argparse
from datetime import datetime, timedelta, timezone
import json
import os
import re
import subprocess

import main_health
from lib import post_merge
from lib.bot_issues import BOT, api, api_pages, fence, open_bot_issues
from lib.run_outcomes import job_timed_out, no_runner_took_it, stopped_from_outside

# Lanes that try new inputs every night.
MOVING = {"differential.yml", "differential-update.yml", "fuzz.yml", "metamorph.yml"}
WATCHED_EVENTS = ("schedule", "push", "workflow_dispatch")
# These workflows also run on a schedule or push. A dispatch listing would miss them.
# The wiring tests check both sets against the workflows.
SCHEDULED = {
    "codeql.yml", "container-scan.yml", "miri.yml", "notation3tests.yml", "post-merge.yml",
    "release-train.yml", "scorecard.yml", "slsa-builder-pin-review.yml", "supply-chain.yml",
}
# Only a job with continue-on-error can fail inside a passing run.
ADVISORY = {
    "ci.yml", "docs-quality.yml", "gui.yml", "mutants.yml", "nightly-full-sweep.yml",
    "site-e2e-hero.yml", "site-visual.yml",
}
# Give the immediate failure alert a head start. Other results have no competing writer.
CATCH_UP_AFTER, CATCH_UP_UNTIL = timedelta(minutes=30), timedelta(days=1)
# A run is listed by when it was created. It may wait and work for a day before it finishes, and
# these for longer.
CATCH_UP_RUNNING, CATCH_UP_SLOW = timedelta(days=1), {"mutants.yml": timedelta(days=14)}
# What one suite's unexpected answer can raise: it must not stop the others.
UNEXPECTED = (OSError, subprocess.SubprocessError, AttributeError, KeyError, TypeError, ValueError)
STATE_RE = re.compile(r"<!-- nightly-alert (\{.*\}) -->")
MARK_RE = re.compile(r"<!-- nightly-alert ((?:finding|run) \S+) -->")
FINDING_RE = re.compile(r"Finding ([0-9a-f]{12})\n")
# TIMED_OUT and the stopped-from-outside wording live in lib/run_outcomes.py: the health
# report must read a timeout exactly as this script does.
NOISE = re.compile(r"Process completed with exit code \d+\.?|The operation was canceled\.?")
VERDICTS = ("success", "failure", "timed_out", "startup_failure")
SHARD = re.compile(r"\d+/\d+|\bg\d+\b")  # "shard 7/24", and feature-matrix's "g12"
WHOLE_RUN = "(the run itself)"
# GitHub rejects bodies over 65536 characters.
BODY_CHARS, DETAIL_CHARS, MAX_JOBS = 60000, 3600, 50


def lane_of(run: dict) -> str:
    """The workflow's file name: it survives a change of the display name."""
    return run["path"].split("@")[0].rsplit("/", 1)[-1]


def watched(run: dict) -> bool:
    """Does this run speak for main? The caller has checked that it ran there."""
    lane = lane_of(run)
    return run["event"] in WATCHED_EVENTS and (run["event"] != "workflow_dispatch" or (
        lane in post_merge.suites() and post_merge.speaks_for_main(run, lane)))


def code(text: str) -> str:
    return "`" + text.replace("`", "'") + "`"


def attempt_url(run: dict) -> str:
    # A retry keeps the run id and URL. Its result still needs to reach the issue.
    url = run["html_url"]
    return url if run["run_attempt"] == 1 else f"{url}/attempts/{run['run_attempt']}"


def link(run: dict) -> str:
    return f"[{run['created_at'][:10]}]({attempt_url(run)})"


def read_run(run: dict) -> tuple[dict, dict]:
    """What the run says about each job it ran, and the error text of the failed ones."""
    verdicts, errors, unacquired = {}, {}, []
    for job in api_pages(f"actions/runs/{run['id']}/jobs", "jobs"):
        name, outcome = job["name"], job["conclusion"]
        entry = {"state": "failed", "run": run["id"], "day": run["created_at"][:10],
                 "url": job["html_url"]}
        if outcome == "success":
            verdicts.setdefault(name, {"state": "passed", "run": run["id"]})
        if outcome not in ("failure", "timed_out", "cancelled"):
            continue
        # A job that never got a runner cannot have hit its execution limit.
        if (run["conclusion"] == outcome == "cancelled" and job.get("runner_id") == 0
                and not job.get("runner_name") and job.get("steps") == []):
            continue
        notes = [a["message"] or "" for a in api_pages(f"check-runs/{job['id']}/annotations")
                 if a["annotation_level"] == "failure"]
        timed_out = job_timed_out(outcome, notes)
        if not timed_out and no_runner_took_it(notes):
            unacquired.append(name)
        if run["conclusion"] == "success":
            # `continue-on-error` let the run survive this job, so the run is green and
            # the health report calls the lane green. On a pull request the author at
            # least saw the failed job; these lanes no longer run on pull requests, so on
            # main nobody sees it at all. Record it, so the lane's issue names it. The run
            # stays green and nothing is blocked — that is what advisory means — but the
            # failure is no longer silent.
            if outcome == "cancelled" and not timed_out:
                continue  # replaced or never scheduled inside a surviving run: no news
            verdicts[name] = {**entry, "advisory": True}
        elif timed_out or (outcome == "failure" and not stopped_from_outside(notes)):
            verdicts[name] = entry
        else:
            continue
        steps = [s["name"] for s in job.get("steps") or [] if s["conclusion"] == "failure"]
        errors.setdefault(name, []).extend(
            [n for n in notes if not NOISE.fullmatch(n.strip())]
            or [f"Failed step: {step}" for step in steps])
    if run["conclusion"] != "cancelled":
        verdicts[WHOLE_RUN] = {"state": "passed", "run": run["id"]}
        if run["conclusion"] != "success" and not errors:
            verdicts[WHOLE_RUN].update(state="failed", day=run["created_at"][:10],
                                       url=run["html_url"])
            if unacquired:
                # The run is down but no job of it reached a verdict on the code: nobody
                # took one. Say so, or the issue is a bare link to a run with no failed
                # step in it and the reader has nothing to act on. `main_health.py` reads
                # the same annotation and asks for the same thing.
                errors[WHOLE_RUN] = [
                    "No runner accepted " + ", ".join(sorted(unacquired))
                    + ". Nothing here is a verdict on the code — start those jobs again: "
                    f"gh api -X POST repos/{os.environ['GITHUB_REPOSITORY']}/actions/runs/{run['id']}/rerun-failed-jobs"]
    return verdicts, errors


def newer_runs(run: dict) -> list[dict]:
    """Completed runs of the same workflow on main that started after this one.

    Every watched event counts: a lane that runs nightly AND after merges keeps one issue, so
    a passing run of one event must be able to clear a job a run of another left red. The REST
    filter takes one event at a time, so the filtering is done here.
    """
    runs = api_pages(f"actions/workflows/{run['workflow_id']}/runs?branch=main"
                     f"&status=completed&created=%3E%3D{run['created_at']}", "workflow_runs")
    return sorted((r for r in runs if r["id"] > run["id"] and r["conclusion"] in VERDICTS
                   and watched(r)),
                  key=lambda r: r["id"])


def issue_state(issue: dict) -> dict:
    # Only the first match counts. Job names and error text further down are not ours.
    found = STATE_RE.search(issue["body"] or "")
    try:
        return json.loads(found[1]) if found else {}
    except ValueError:
        return {}


def find_issue(lane: str, issues: list[dict] | None = None) -> tuple[dict | None, dict]:
    """The lane's open issue and the state recorded in its description."""
    for issue in open_bot_issues() if issues is None else issues:
        state = issue_state(issue)
        if state.get("lane") == lane:
            return issue, state
        if not state and issue["title"].startswith(f"[nightly] {lane} "):
            print(f"::warning::#{issue['number']} has no readable record; starting a new one")
            return issue, {}
    return None, {}


def open_jobs(jobs: dict) -> dict:
    return {name: job for name, job in jobs.items() if job["state"] == "failed"}


def render(lane: str, latest: dict, state: dict, errors: dict, findings: int) -> str:
    failing = open_jobs(state["jobs"])
    if failing and all(job.get("advisory") for job in failing.values()):
        status = (f"`{lane}` is failing on `main` in ADVISORY jobs only. The run itself is "
                  f"green, so nothing is blocked and the health report reads this lane as "
                  f"passing — which is why this issue exists.")
    elif failing and latest["conclusion"] == "success":
        status = (f"The latest run of `{lane}` on `main` passed, but without every "
                  f"job that had failed.")
    elif failing:
        status = f"`{lane}` is failing on `main`."
    elif lane in MOVING:
        status = f"`{lane}`: a later window passed" + (
            "; the findings below still need a replay." if findings else ".")
    else:
        status = f"The run of `{lane}` on `main` passes again."
    # `>` is escaped so that no job name can end the HTML comment early.
    packed = json.dumps(state, ensure_ascii=False).replace(">", "\\u003e")
    lines = [
        "> 🤖 Updated by `scripts/nightly_alert.py`. "
        + ("Close this issue once the findings are settled." if lane in MOVING else
           "This issue closes when all failing jobs have passed."),
        f"<!-- nightly-alert {packed} -->", "", status, "",
        f"- **Latest run:** {link(latest)}, `{latest['conclusion']}`, on `{latest['event']}`, "
        f"commit {latest['head_sha']}",
        f"- **Failing since:** {state['since']}",
    ]
    if findings:
        lines.append(f"- **Findings:** {findings}, each in a comment below")
    if failing:
        lines += ["", "### Failing jobs", ""]
    for name, job in sorted(failing.items())[:MAX_JOBS]:
        since = "" if job["run"] == latest["id"] else f" on {job['day']}, not run since"
        mark = " (advisory: the run stayed green)" if job.get("advisory") else ""
        lines.append(f"- [{code(name)}]({job['url']}) failed{since}{mark}")
    if len(failing) > MAX_JOBS:
        lines.append(f"- and {len(failing) - MAX_JOBS} more, on {link(latest)}")

    details, left_out = [], 0
    room = BODY_CHARS - len("\n".join(lines))
    for name, job in sorted(failing.items()):
        text = "\n".join(e for e in errors.get(name, []) if not FINDING_RE.match(e))
        block = f"\n{code(name)}\n\n{fence(text[:DETAIL_CHARS])}"
        shown = bool(text) and len(block) < room
        if shown:
            details.append(block)
            room -= len(block)
        left_out += name not in errors or len(text) > (DETAIL_CHARS if shown else 0)
    if details:
        lines += ["", "### Errors", *details]
    if left_out:
        lines += ["", f"Error text missing or cut here for {left_out} job(s): follow the job "
                      f"links above, or {link(latest)}."]
    return "\n".join(lines) + "\n"


def handle(run: dict, dry_run: bool = False, issues: list[dict] | None = None) -> str:
    """Update one issue. Catch-up supplies its open issues and only the newest verdict
    plus any later cancellations, so it has already ruled out a newer verdict."""
    lane = lane_of(run)
    if not watched(run):
        return f"{lane}: started by hand, nothing to record"
    if run["conclusion"] not in (*VERDICTS, "cancelled"):
        return f"{lane}: conclusion {run['conclusion']}, nothing to record"
    verdicts, errors = read_run(run)
    if run["conclusion"] == "cancelled" and not errors:
        return f"{lane}: superseded or stopped, not a failure"
    issue, old = find_issue(lane, issues)
    if issue is None and run["conclusion"] == "success" and not open_jobs(verdicts):
        return f"{lane}: passing, no open issue"
    newer = newer_runs(run) if issues is None else []
    for other in newer:
        verdicts.pop(WHOLE_RUN, None)
        for job in api_pages(f"actions/runs/{other['id']}/jobs", "jobs"):
            if job["conclusion"] in VERDICTS:
                verdicts.pop(job["name"], None)
    latest = newer[-1] if newer else run

    jobs, since, again = dict(old.get("jobs", {})), old.get("since", link(run)), False
    if old and open_jobs(verdicts) and not open_jobs(jobs):
        jobs, since, again = {}, link(run), True
    new, known = [], {SHARD.sub("", name) for name in jobs}
    for name, job in verdicts.items():
        before = jobs.get(name)
        if before is None:
            if job["state"] == "passed":
                continue
            if job["state"] == "failed" and SHARD.sub("", name) not in known:
                new.append(name)
        elif before["run"] > run["id"]:
            continue
        jobs[name] = job

    comments = {}
    for name, texts in errors.items():
        for text in texts:
            if key := FINDING_RE.match(text):
                comments[f"finding {key[1]}"] = f"{code(name)}, {link(run)}:\n\n{fence(text)}"
                new = [n for n in new if n != name]
    if issue is None and not open_jobs(jobs) and not comments:
        return f"{lane}: a newer run has judged every job that failed"
    if old and new:
        more = f" and {len(new) - 20} more" if len(new) > 20 else ""
        comments[f"run {run['id']}.{run['run_attempt']}"] = (
            f"{'Failing again' if again else 'Newly failing'} in {link(run)}: "
            f"{', '.join(code(n) for n in sorted(new)[:20])}{more}.")
    posted = {m[1] for c in (api_pages(f"issues/{issue['number']}/comments") if issue else [])
              if c["user"]["login"] == BOT and (m := MARK_RE.match(c["body"]))}
    findings = sum(mark.startswith("finding") for mark in posted | set(comments))
    # A late alert links to the newest run, but has only processed its own attempt.
    state = {"lane": lane, "since": since, "jobs": jobs, "handled": attempt_url(run)}
    body = render(lane, latest, state, errors, findings)
    todo = [f"<!-- nightly-alert {mark} -->\n{text}" for mark, text in comments.items()
            if mark not in posted]
    close = (run["conclusion"] == "success" and not open_jobs(jobs)
             and lane not in MOVING and not findings)
    if dry_run:
        return "\n\n=== comment ===\n".join([body, *todo])

    action = "updated"
    if issue is None:
        issue = api("issues", "POST", title=f"[nightly] {lane} failures on main", body=body)
        action = "opened"
        if issues is not None:
            issues.append(issue)
    for text in todo:
        api(f"issues/{issue['number']}/comments", "POST", body=text)
    if action == "updated":
        fields = {"state": "closed"} if close else {}
        api(f"issues/{issue['number']}", "PATCH", body=body, **fields)
        if close:
            action = "closed"
            if issues is not None:
                issues.remove(issue)
        else:
            issue["body"] = body
    return f"{lane}: {action} #{issue['number']}, {len(todo)} comment(s)"


def catch_up(dry_run: bool = False) -> bool:
    """Handle what no issue mentions yet; returns whether every suite could be handled."""
    now, ok = datetime.now(timezone.utc), True

    def created(running: timedelta) -> str:
        return f"{now - CATCH_UP_UNTIL - running:%Y-%m-%dT%H:%M:%SZ}"

    issues = open_bot_issues()
    # Closed ones too: closing one must not make the next call open another for the same run.
    closed = api_pages(
        f"issues?state=closed&creator=github-actions%5Bbot%5D&since={created(CATCH_UP_RUNNING)}")
    known = set()
    for issue in issues + closed:
        if issue["user"]["login"] != BOT or "pull_request" in issue:
            continue
        if handled := issue_state(issue).get("handled"):
            known.add(handled)
        else:
            # Older issues recorded attempts only as links.
            known.update(re.findall(r"\]\(([^)]+)\)", issue["body"] or ""))

    # Share one listing across dispatches. Only scheduled and long-running workflows
    # need their own listing. A repository-wide push listing includes unrelated runs.
    listed = {}
    sources = {"actions": CATCH_UP_RUNNING}
    for lane in sorted(SCHEDULED | CATCH_UP_SLOW.keys()):
        sources[f"actions/workflows/{lane}"] = CATCH_UP_SLOW.get(lane, CATCH_UP_RUNNING)
    for path, running in sources.items():
        event = "&event=workflow_dispatch" if path == "actions" else ""
        try:
            listed |= {run["id"]: run for run in api_pages(
                f"{path}/runs?branch=main{event}&status=completed"
                f"&created=%3E%3D{created(running)}", "workflow_runs")}
        except UNEXPECTED as error:
            print(f"::error::{path}: its runs could not be listed: {error}")
            ok = False
    lanes: dict[str, list[dict]] = {}
    for _, run in sorted(listed.items(), reverse=True):
        if watched(run):
            lanes.setdefault(lane_of(run), []).append(run)
    for lane, runs in lanes.items():
        pending = []
        for run in runs:
            result = run["conclusion"]
            if result not in (*VERDICTS, "cancelled"):
                continue
            if attempt_url(run) in known:
                break
            age = now - datetime.fromisoformat(run["updated_at"])
            if result == "success" and lane not in ADVISORY and find_issue(lane, issues)[0] is None:
                break
            immediate_alert = result not in ("success", "cancelled")
            if age <= CATCH_UP_UNTIL and (not immediate_alert or age >= CATCH_UP_AFTER):
                pending.append(run)
            if result in VERDICTS:
                break  # only cancellations need the previous verdict too
        # Keep a later timeout as the latest run, even if the previous verdict also failed.
        for run in reversed(pending):
            try:
                print(handle(run, dry_run, issues))
            except UNEXPECTED as error:
                print(f"::error::{lane}: {error}")
                ok = False
    return ok


def main() -> None:
    ap = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    ap.add_argument("run_id", type=int, nargs="?")
    ap.add_argument("--catch-up", action="store_true",
                    help="handle recent runs of all watched workflows on main")
    ap.add_argument("--dry-run", action="store_true",
                    help="print the description and comments; write nothing")
    args = ap.parse_args()
    if args.catch_up == (args.run_id is not None):
        ap.error("give a run id or --catch-up")
    if args.dry_run and not os.environ.get("GITHUB_REPOSITORY"):
        os.environ["GITHUB_REPOSITORY"] = main_health.remote_url()
    if args.catch_up:
        raise SystemExit(0 if catch_up(args.dry_run) else 1)
    print(handle(api(f"actions/runs/{args.run_id}"), args.dry_run))


if __name__ == "__main__":
    main()
