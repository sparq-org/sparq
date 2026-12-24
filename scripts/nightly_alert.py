#!/usr/bin/env python3
"""Keep one open issue per scheduled workflow whose latest run on main failed.

Run by .github/workflows/nightly-alerts.yml after each scheduled run completes. The issue
carries a hidden record naming the workflow file and the last run seen, by which it is
found again, so handling the same run twice changes nothing:

  * a failing run opens the issue or rewrites its description (failing jobs, failed steps,
    error annotations). It comments only when the set of failing jobs changed or the lane
    had recovered, so a lane that stays red does not add a comment a night;
  * a passing run records the recovery in one comment, once every job listed as failing has
    really passed (some lanes skip their heavy jobs when nothing changed). It never closes
    the issue;
  * a run that was superseded or stopped by a person is neither. GitHub also reports a job
    timeout as `cancelled`, so those are told apart by the job's own annotations, and a
    cancelled run with a genuinely failed job counts as failing.

Any API error is fatal: a red run of this workflow beats a lost or duplicated issue.

    GITHUB_REPOSITORY=owner/repo scripts/nightly_alert.py <run id> [--dry-run]
"""
from __future__ import annotations

import argparse
import json
import re

from lib.bot_issues import api, api_pages, fence, open_bot_issues

STATE_RE = re.compile(r"<!-- nightly-alert (\{.*\}) -->")
# Annotation wording, from runs of this repository.
TIMED_OUT = "exceeded the maximum execution time"
STOPPED = ("Canceling since a higher priority", "The run was canceled by")
NOISE = re.compile(r"Process completed with exit code \d+\.?|The operation was canceled\.?")
# GitHub rejects bodies over 65536 characters.
DETAIL_CHARS, DETAILS_TOTAL, MAX_JOBS = 3600, 30000, 50


def lane_of(run: dict) -> str:
    """The workflow's file name: it survives a change of the display name."""
    return run["path"].split("@")[0].rsplit("/", 1)[-1]


def failing_jobs(run: dict) -> list[dict]:
    """The run's failed and timed-out jobs, each with its error annotations."""
    failing = []
    for job in api_pages(f"actions/runs/{run['id']}/jobs", "jobs"):
        if job["conclusion"] not in ("failure", "timed_out", "cancelled"):
            continue
        errors = [a["message"] for a in api_pages(f"check-runs/{job['id']}/annotations")
                  if a["annotation_level"] == "failure"]
        timed_out = job["conclusion"] == "timed_out" or any(TIMED_OUT in e for e in errors)
        if not timed_out and (job["conclusion"] == "cancelled"
                              or any(e.startswith(STOPPED) for e in errors)):
            continue
        steps = [s["name"] for s in job.get("steps") or [] if s["conclusion"] == "failure"]
        failing.append({
            "name": job["name"], "url": job["html_url"], "timed_out": timed_out,
            "step": steps[0] if steps else None,
            "errors": [e for e in errors if not NOISE.fullmatch(e.strip())],
        })
    return failing


def code(text: str) -> str:
    return "`" + text.replace("`", "'") + "`"


def link(run: dict) -> str:
    return f"[{run['created_at'][:10]}]({run['html_url']})"


def names(jobs) -> str:
    shown = ", ".join(code(n) for n in sorted(jobs)[:20])
    return shown + (f" and {len(jobs) - 20} more" if len(jobs) > 20 else "")


def render(run: dict, state: dict, jobs: list[dict]) -> str:
    lane = lane_of(run)
    lines = [
        f"The scheduled run of `{lane}` on `main` is failing.",
        "",
        f"- **Latest failing run:** {link(run)}, conclusion `{run['conclusion']}`, "
        f"commit {run['head_sha']}",
        f"- **Failing since:** {state['since']} ({state['count']} failing run(s) recorded)",
        "",
        "### Failing jobs",
        "",
    ]
    if not jobs:
        lines.append("No job reported a failure: the run may not have started any. "
                     "See the run page.")
    budget = DETAILS_TOTAL
    for job in jobs[:MAX_JOBS]:
        what = "timed out" if job["timed_out"] else "failed"
        where = f" in step {code(job['step'])}" if job["step"] else ""
        lines.append(f"- [{code(job['name'])}]({job['url']}) {what}{where}")
        detail = "\n".join(job["errors"])[:min(DETAIL_CHARS, budget)]
        budget -= len(detail)
        if detail:
            lines += ["", fence(detail), ""]
    if len(jobs) > MAX_JOBS:
        lines.append(f"- and {len(jobs) - MAX_JOBS} more on the run page")
    return "\n".join(lines)


def recorded(issue: dict) -> dict:
    """The state in an issue's header. Only the first match counts: job names and error
    text further down are not ours."""
    found = STATE_RE.search(issue["body"] or "")
    return json.loads(found[1]) if found else {}


def with_header(state: dict, text: str) -> str:
    # `>` is escaped so that no job name can end the HTML comment early.
    packed = json.dumps(state).replace(">", "\\u003e")
    return (f"> 🤖 Filed and kept current by `.github/workflows/nightly-alerts.yml`. "
            f"Edits to this description are overwritten; comment instead, and close the "
            f"issue when the lane is healthy.\n"
            f"<!-- nightly-alert {packed} -->\n\n{text}\n")


def handle(run: dict) -> str:
    """Bring the lane's issue up to date with one completed run; returns what was done."""
    lane, outcome = lane_of(run), run["conclusion"]
    if outcome not in ("success", "failure", "timed_out", "startup_failure", "cancelled"):
        return f"{lane}: conclusion {outcome}, nothing to record"
    jobs = [] if outcome == "success" else failing_jobs(run)
    if outcome == "cancelled" and not jobs:
        return f"{lane}: superseded or stopped, not a failure"

    issue = next((i for i in open_bot_issues() if recorded(i).get("lane") == lane), None)
    if issue is None and outcome == "success":
        return f"{lane}: passing, no open issue"
    old = recorded(issue) if issue else {}
    seen = [run["id"], run["run_attempt"]]
    if old and seen <= old["seen"]:
        return f"{lane}: run already recorded on #{issue['number']}"

    if outcome == "success":
        if old.get("recovered"):
            return f"{lane}: still passing, recovery already on #{issue['number']}"
        passed = {j["name"] for j in api_pages(f"actions/runs/{run['id']}/jobs", "jobs")
                  if j["conclusion"] == "success"}
        unproven = set(old["jobs"]) - passed
        if unproven:
            return f"{lane}: run passed without running {names(unproven)}, not a recovery"
        state = {**old, "seen": seen, "recovered": True}
        text = (f"The scheduled run of `{lane}` on `main` passes again as of {link(run)}. "
                f"It had been failing since {old['since']}. The last failing jobs were: "
                f"{names(old['jobs']) or 'none recorded'}.")
        comment = (f"Recovered: {link(run)} passed, including every job last recorded as "
                   f"failing. Left open for a person to close.")
    else:
        failing = sorted({j["name"] for j in jobs})
        fresh = not old or old.get("recovered")
        state = {
            "lane": lane, "seen": seen, "jobs": failing,
            "since": link(run) if fresh else old["since"],
            "count": 1 if fresh else old["count"] + (run["id"] != old["seen"][0]),
        }
        text = render(run, state, jobs)
        if fresh:
            comment = f"Failing again: {link(run)}. The description has the details."
        elif failing != old["jobs"]:
            changes = [f"{label}: {names(diff)}." for label, diff in (
                ("Newly failing", set(failing) - set(old["jobs"])),
                ("No longer failing", set(old["jobs"]) - set(failing)),
            ) if diff]
            comment = f"The failing jobs changed in {link(run)}. {' '.join(changes)}"
        else:
            comment = None

    body = with_header(state, text)
    if issue is None:
        issue = api("issues", "POST", title=f"[nightly] {lane} is failing on main", body=body)
        return f"{lane}: opened #{issue['number']}"
    # Description first: it carries the state, so a retry can never comment twice.
    api(f"issues/{issue['number']}", "PATCH", body=body)
    if comment:
        api(f"issues/{issue['number']}/comments", "POST", body=comment)
    return f"{lane}: updated #{issue['number']}{' and commented' if comment else ''}"


def main() -> None:
    ap = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    ap.add_argument("run_id", type=int)
    ap.add_argument("--dry-run", action="store_true",
                    help="print the issue text for a failing run; write nothing")
    args = ap.parse_args()
    run = api(f"actions/runs/{args.run_id}")
    if args.dry_run:
        state = {"since": link(run), "count": 1}
        print(render(run, state, failing_jobs(run)))
    else:
        print(handle(run))


if __name__ == "__main__":
    main()
