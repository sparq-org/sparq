#!/usr/bin/env python3
"""Retry failed jobs only when every bad job went without a runner.

post-merge.yml runs this after merges and hourly. PAUSE spaces the attempts.
Scan all conclusions together so a newer success or pending run displaces an old
failure without a request per run.
Use --dry-run to make exactly the same decisions without starting anything.
"""
from __future__ import annotations

import argparse
import os
import subprocess
import sys
from datetime import datetime, timedelta, timezone
from urllib.parse import quote, urlencode

from lib.bot_issues import api, api_pages, gh
from lib.run_outcomes import job_timed_out, no_runner_took_it, stopped_from_outside

ERRORS = (OSError, subprocess.SubprocessError, ValueError, TypeError, KeyError, AttributeError)
BAD = ("failure", "cancelled")
PAUSE = timedelta(minutes=30)  # GitHub may need a while to have a machine again


def pages(path: str, key: str, first: dict) -> list[dict]:
    """Read a counted listing completely. A missing page can hide a real failure."""
    items = list(first[key])
    count = first["total_count"]
    for page in range(2, (count + 99) // 100 + 1):
        items.extend(api(f"{path}&page={page}")[key])
    if len(items) != count or (key == "jobs" and len({row["id"] for row in items}) != count):
        raise ValueError(f"incomplete or changing {key} listing")
    return items


def runs_between(start: datetime, end: datetime) -> list[dict]:
    # A filtered Actions listing stops at 1,000 even on a busier day.
    path = f"actions/runs?created={start:%Y-%m-%dT%H:%M:%SZ}..{end:%Y-%m-%dT%H:%M:%SZ}&per_page=100"
    first = api(path)
    if first["total_count"] <= 1000:
        return pages(path, "workflow_runs", first)
    if start == end:
        raise ValueError("too many runs in one second to verify the listing")
    mid = start + timedelta(seconds=int((end - start).total_seconds()) // 2)
    return runs_between(start, mid) + runs_between(mid + timedelta(seconds=1), end)


def key(run: dict) -> tuple:
    return run["workflow_id"], run["event"], run["head_branch"]


def ours(run: dict) -> bool:
    repo = os.environ["GITHUB_REPOSITORY"]
    return (run["repository"]["full_name"] == repo
            and (run["head_repository"] or {}).get("full_name") == repo)


def reason_to_leave_jobs(run: dict) -> str:
    path = f"actions/runs/{run['id']}/attempts/{run['run_attempt']}/jobs?per_page=100"
    jobs = pages(path, "jobs", api(path))
    missing = False
    for job in jobs:
        if (job.get("run_id", run["id"]) != run["id"]
                or job.get("run_attempt", run["run_attempt"]) != run["run_attempt"]
                or job.get("status", "completed") != "completed"):
            raise ValueError("jobs do not match the completed attempt")
        outcome = job["conclusion"]
        if outcome in ("success", "skipped", "neutral"):
            continue
        name = job["name"]
        if outcome not in BAD:
            return f"{name} ended as {outcome}"
        if not isinstance(job["steps"], list):
            raise TypeError(f"cannot read steps for {name}")
        if job["steps"]:
            return f"{name} ran steps before {outcome}"
        if job.get("runner_id") or job.get("runner_name"):
            return f"{name} had a runner"
        notes = [a["message"] for a in api_pages(f"check-runs/{job['id']}/annotations")]
        if job_timed_out(outcome, notes):
            return f"{name} timed out"
        if stopped_from_outside(notes):
            return f"{name} was stopped by a person or superseded"
        if not no_runner_took_it(notes):
            return f"{name} has no confirmation that it went without a runner"
        missing = True
    return "" if missing else "no failed or cancelled jobs"


def tag_matches(tag: str, sha: str) -> bool:
    refs = api(f"git/matching-refs/tags/{quote(tag, safe='')}")
    for ref in refs:
        if ref["ref"] == f"refs/tags/{tag}":
            obj = ref["object"]
            seen = set()
            while obj["type"] == "tag":  # annotated tag
                if obj["sha"] in seen:
                    raise ValueError("circular tag")
                seen.add(obj["sha"])
                obj = api(f"git/tags/{obj['sha']}")["object"]
            return obj["type"] == "commit" and obj["sha"] == sha
    return False


def current_pull(run: dict, pulls: list[dict]) -> int | None:
    linked = {p["number"] for p in run["pull_requests"]}
    matches = [p["number"] for p in pulls if p["state"] == "open"
               and p["number"] in linked
               and p["head"]["sha"] == run["head_sha"]
               and p["head"]["ref"] == run["head_branch"]
               and (p["head"]["repo"] or {}).get("full_name") == os.environ["GITHUB_REPOSITORY"]]
    return matches[0] if len(matches) == 1 else None


def decide(run: dict, newest: dict, pulls: list[dict], dry_run: bool) -> str:
    if not ours(run):
        return "different repository or fork"
    workflow, event, branch = key(run)
    if not branch:
        return "no branch or tag to verify"
    if newest[key(run)] != run["id"]:
        return "superseded by a newer run"
    attempt = run["run_attempt"]
    if type(attempt) is not int or attempt < 1:
        raise ValueError("invalid attempt number")
    if attempt >= 4:
        return f"attempt {attempt} already reached the retry limit"
    if datetime.now(timezone.utc) - datetime.fromisoformat(run["updated_at"]) < PAUSE:
        return "ended a moment ago, a later scan looks at it again"
    pr = None
    if event.startswith("pull_request"):
        pr = current_pull(run, pulls)
        if not pr:
            return "no open pull request still at this head"
    if reason := reason_to_leave_jobs(run):
        return reason

    # Recheck live evidence just before the write. The listing can take several pages.
    if pr and current_pull(run, [api(f"pulls/{pr}")]) != pr:
        return f"pull request #{pr} has closed or moved"
    lane = run["path"].split("@")[0].rsplit("/", 1)[-1]
    tagged = (event == "release" or lane == "release.yml"
              or (event == "push" and lane == "lws-container.yml"))
    if tagged and not tag_matches(branch, run["head_sha"]):
        return "release tag is absent or moved"
    query = urlencode({"branch": branch, "event": event, "per_page": 100})
    latest = api(f"actions/workflows/{workflow}/runs?{query}")["workflow_runs"]
    current = max((r for r in latest if ours(r) and key(r) == key(run)),
                  key=lambda r: r["id"], default=None)
    if not current or any(current[k] != run[k] for k in
                          ("id", "head_sha", "run_attempt", "status", "conclusion")):
        return "run superseded or attempt changed during the scan"
    if pr and not any(p["number"] == pr for p in current["pull_requests"]):
        return "pull request association changed during the scan"
    if dry_run:
        return "would retry failed jobs, no runner took them"
    gh("api", "-X", "POST",
       f"repos/{os.environ['GITHUB_REPOSITORY']}/actions/runs/{run['id']}/rerun-failed-jobs")
    return "retried failed jobs, no runner took them"


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--dry-run", action="store_true", help="print decisions without retrying")
    args = parser.parse_args(argv)
    end = datetime.now(timezone.utc).replace(microsecond=0)
    try:
        runs = runs_between(end - timedelta(days=1), end)
    except ERRORS as error:
        print(f"::error::cannot list recent runs: {error}")
        return 1

    newest, candidates, seen = {}, [], set()
    failed = False
    for run in runs:
        try:
            if type(run["id"]) is not int or run["id"] in seen or not isinstance(run["event"], str):
                raise ValueError("invalid or duplicate run")
            seen.add(run["id"])
            if ours(run):
                group = key(run)
                newest[group] = max(run["id"], newest.get(group, 0))
            if run["status"] == "completed" and run["conclusion"] in BAD:
                candidates.append(run)
        except ERRORS as error:
            print(f"::error::cannot read a listed run: {error}")
            failed = True
    pulls = []
    if any(r["event"].startswith("pull_request") for r in candidates):
        try:
            pulls = api_pages("pulls?state=open")
        except ERRORS as error:
            print(f"::error::cannot list open pull requests: {error}")
            failed = True
    print(f"Checking {len(candidates)} failed or cancelled runs from the last 24 hours.")
    for run in candidates:
        try:
            lane = run["path"]
            result = decide(run, newest, pulls, args.dry_run)
            print(f"Run {run['id']} ({lane}): {result}")
        except ERRORS as error:
            print(f"::error::run {run['id']}: {error}")
            failed = True
    return int(failed)


if __name__ == "__main__":
    sys.exit(main())
