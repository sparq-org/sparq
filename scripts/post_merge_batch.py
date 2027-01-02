#!/usr/bin/env python3
"""Start the suites of ci/post-merge.toml that are due on main's newest commit.

Run by .github/workflows/post-merge.yml after each merge and once an hour. For each suite the
script takes the newest run on main that gave a verdict, or that is still queued or running and
will give one. That run's commit is the base. The suite is due when a file that changed between
the base and main's newest commit matches the table's paths and the table's hours have passed
since that run started. No such change, no run: not when the hours are long past, and not when
the suite is red. Only a suite that tries new inputs in every run also starts without a change,
after the table's `idle_hours`. A run that hit its time limit counts as failed
(main_health.run_state).

A first failure does not wait for the hours when a listed path changed, so that a fix is
confirmed soon. A suite that failed twice in a row waits, and so does one that every change
starts: any merge would look like its fix.

A base that is not in main's history, or a failed git call, counts as a change, and a suite
without any verdict is due: too many runs are better than silently none. A suite whose runs
cannot be listed is left alone, because it may be running; the job then fails, and the next
hourly run tries again.

While a daily release is due (a day since the last tag), a red suite of the release gate waits for
only an hour after its last start, however often it failed. A fix would otherwise hold the release
for up to a day.

Two things look past the hours and the paths:
  * a release: while the workspace version has no tag and main's newest commit is the version
    commit, every suite of the release gate (main_health.SUITES) needs a run on that commit;
  * `--all`, for a person. It leaves out the daily checks that no release needs: they take many
    runner hours. docs/branch-protection.md says how to start one of those by hand.

A suite is not started again on a commit where it gave a verdict, unless `idle_hours` says so. A
run that was cancelled there, or that no runner took, is repeated once; after that a person has to
start it (or use --all). A person's run of a suite with `own_runs_only` does not count, so for that
one the person re-runs the cancelled run.

GitHub starts a suite on a branch, not on a commit, so a merge that lands between this script's
checkout and its call is part of the run.

    GITHUB_REPOSITORY=owner/repo scripts/post_merge_batch.py [--all] [--dry-run]
"""
from __future__ import annotations

import argparse
from concurrent.futures import ThreadPoolExecutor
from datetime import datetime, timedelta, timezone
import functools
from pathlib import Path
import subprocess
import sys

sys.path.insert(0, str(Path(__file__).resolve().parent))
import main_health  # noqa: E402
from lib import post_merge, release_tags  # noqa: E402
from lib.bot_issues import gh  # noqa: E402

ROOT = Path(__file__).resolve().parents[1]
# The hourly run does not start on the minute. Without this, a suite that is a few seconds short
# of its hours would wait another hour and lose the others it shares a commit with.
SLACK = timedelta(minutes=10)
DAY = 24
RED_HOURS = 1  # for a red suite of the release gate while a release is due


def git(*argv: str) -> str:
    return subprocess.run(["git", "-C", str(ROOT), *argv], check=True,
                          stdout=subprocess.PIPE, text=True).stdout


def unfinished(run: dict) -> bool:
    return run.get("status") != "completed"


def failed(run: dict) -> bool:
    return main_health.run_state(run) == main_health.RED


def answers(run: dict) -> bool:
    """Has this run given a verdict, or will it? One that was replaced, skipped or never got a
    runner has not."""
    return unfinished(run) or main_health.run_state(run) != main_health.UNKNOWN


@functools.lru_cache(maxsize=None)
def changed_files(base: str, head: str) -> tuple[str, ...] | None:
    """The files that differ between the two commits, or None when that cannot be known."""
    try:
        git("merge-base", "--is-ancestor", base, head)
        out = git("diff", "--name-only", "--no-renames", "-z", base, head, "--")
    except (OSError, subprocess.SubprocessError):
        return None
    return tuple(name for name in out.split("\0") if name)


def release_commit() -> str | None:
    """The commit a pending release needs every suite to pass on, as release-plz.yml finds it."""
    try:
        version = release_tags.workspace_version(ROOT)
        if release_tags.release_tag_exists(main_health.repository(), version):
            return None
    except (release_tags.Unreadable, main_health.Unreadable) as error:
        print(f"::warning::Cannot tell whether the version is tagged ({error}); "
              "treating the release as pending.")
    try:
        return git("log", "-1", "--format=%H", '-G^version = "', "--", "Cargo.toml").strip() or None
    except (OSError, subprocess.SubprocessError) as error:
        print(f"::warning::Cannot find the version commit ({error}).")
        return None


def decide(entries: list[post_merge.Entry], runs: list[dict], head: str, now: datetime,
           release: str | None = None, everything: bool = False,
           longest: float | None = None) -> tuple[bool, str]:
    """(is this suite due on `head`?, why). `runs` are its runs on main, newest first. `longest`
    limits the hours of a red suite."""
    here = [run for run in runs if run["head_sha"] == head]
    verdict = next((age for age, run in enumerate(here) if answers(run)), None)
    by_hand = "its runs on this commit were cancelled: " + (
        f"`gh run rerun {here[0]['id']}`" if here and any(e.own_runs_only for e in entries)
        else "start it by hand")
    if verdict is not None:
        idle = [entry.idle_hours for entry in entries if entry.idle_hours is not None]
        if not idle or any(map(unfinished, here)):
            return False, "it ran on this commit"
        if verdict > 1:
            return False, by_hand
        when = datetime.fromisoformat(here[verdict]["created_at"]) + timedelta(hours=min(idle))
        return when - SLACK <= now, ("it ran on this commit, but every run tries new inputs; "
                                     f"due from {when:%Y-%m-%d %H:%M} UTC")
    if len(here) > 1 and not everything:
        return False, by_hand
    if everything:
        return True, "every suite was asked for"
    if release:
        if release == head:
            return True, "a release needs it on this commit"
        if any(unfinished(run) and run["head_sha"] == release for run in runs):
            return False, "its run on the version commit is not finished, and a release needs it"
    # Telling a time limit from a replaced run takes requests, so only the newest runs are read.
    verdicts = (run for age, run in enumerate(runs)
                if (age < main_health.LOOK_BACK or run.get("conclusion") != "cancelled")
                and answers(run))
    last = next(verdicts, None)
    if last is None:
        return True, "no run on main has a verdict"
    before = next(verdicts, None) if failed(last) else None
    first_failure = before is not None and not failed(before)
    files, since = changed_files(last["head_sha"], head), last["head_sha"][:12]
    started = datetime.fromisoformat(last["created_at"])
    due_at = []
    for entry in entries:
        if files is None:
            why = f"cannot tell what changed since {since}"
        else:
            name = post_merge.matches(entry.paths, files)
            if name is None:
                if entry.idle_hours is not None:
                    due_at.append((started + timedelta(hours=entry.idle_hours),
                                   "every run tries new inputs"))
                continue
            why = f"{name!r} changed since {since}"
            if first_failure and not entry.any_change:
                return True, f"{why}, where it failed"
        hours = entry.hours if longest is None or not failed(last) else min(entry.hours, longest)
        due_at.append((started + timedelta(hours=hours), why))
    if not due_at:
        return False, f"nothing it reads changed since {since}"
    when, why = min(due_at)
    return when - SLACK <= now, f"{why}; due from {when:%Y-%m-%d %H:%M} UTC"


def runs_of(workflow: str) -> list[dict] | None:
    """The suite's runs on main, newest first, or None when they cannot be read."""
    for last_try in (False, True):
        try:
            return [run for run in main_health.suite_runs(workflow)
                    if post_merge.speaks_for_main(run, workflow)]
        except (main_health.Unreadable, KeyError, TypeError) as error:
            if last_try:
                print(f"::error::{workflow}: {error}")
    return None


def switched_off() -> set[str]:
    """The workflows somebody disabled: GitHub refuses to start one."""
    try:
        listed = main_health.rest_pages("actions/workflows", "workflows", 1000)
        return {w["path"].rsplit("/", 1)[-1] for w in listed if w["state"] != "active"}
    except (main_health.Unreadable, KeyError, TypeError) as error:
        print(f"::warning::Cannot tell which workflows are disabled: {error}")
        return set()


def start(workflow: str) -> None:
    gh("api", "-X", "POST",
       f"repos/{main_health.repository()}/actions/workflows/{workflow}/dispatches",
       "-f", "ref=main")


def release_due(now: datetime) -> bool:
    """Has it been a day since the last release? A failed read only keeps the usual hours."""
    try:
        newest = git("for-each-ref", "--sort=-creatordate", "--count=1",
                     "--format=%(creatordate:iso-strict)", "refs/tags/v*").strip()
        return bool(newest) and now - datetime.fromisoformat(newest) >= timedelta(hours=DAY)
    except (OSError, subprocess.SubprocessError, ValueError) as error:
        print(f"::warning::Cannot tell when the last release was ({error}).")
        return False


def disabled(workflow: str) -> bool:
    """Did somebody switch it off? `switched_off` may have failed, or have asked too early."""
    try:
        return main_health.rest(f"actions/workflows/{workflow}")["state"] != "active"
    except (main_health.Unreadable, KeyError, TypeError):
        return False


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--all", action="store_true",
                        help="start every suite without a verdict on main's newest commit, "
                             "but not the daily checks that no release needs")
    parser.add_argument("--dry-run", action="store_true", help="start nothing")
    args = parser.parse_args(argv)
    table, problems = post_merge.read_entries(post_merge.TABLE.read_text(encoding="utf-8"))
    for problem in problems:
        print(f"::warning file=ci/post-merge.toml::{problem}")
    head, now = git("rev-parse", "HEAD").strip(), datetime.now(timezone.utc)
    print(f"main is at {head[:12]}.")
    release = release_commit()
    if release and release != head:
        print(f"::notice::A release is pending, but its commit {release[:12]} is no longer main's "
              "newest, so no suite started here can count for it. See what is missing there: "
              f"scripts/main_health.py --commit {release}")
    off, missed, longest = switched_off(), [], RED_HOURS if release_due(now) else None
    # Every read is a separate request and the suites are independent. `map` keeps the order.
    with ThreadPoolExecutor(max_workers=8) as pool:
        listings = dict(zip(table, pool.map(runs_of, table)))
    for workflow, entries in table.items():
        if workflow in off:
            print(f"  -     {workflow}: disabled in the repository settings")
            continue
        if listings[workflow] is None:
            print(f"  -     {workflow}: its runs could not be read; the next hourly run tries again")
            missed.append(workflow)
            continue
        try:
            for_release = workflow in main_health.SUITES
            due, why = decide(entries, listings[workflow], head, now,
                              release if for_release else None,
                              args.all and (for_release or min(e.hours for e in entries) < DAY),
                              longest if for_release else None)
        except (main_health.Unreadable, OSError, subprocess.SubprocessError,
                AttributeError, KeyError, TypeError, ValueError) as error:
            print(f"::error::{workflow}: cannot tell whether it is due: {error!r}")
            missed.append(workflow)
            continue
        print(f"  {'START' if due else 'wait '} {workflow}: {why}")
        if due and not args.dry_run:
            try:
                start(workflow)
            except (OSError, subprocess.SubprocessError) as error:
                if disabled(workflow):
                    print(f"  -     {workflow}: disabled in the repository settings")
                    continue
                print(f"::error::{workflow} could not be started: {error}")
                missed.append(workflow)
    return 1 if missed else 0


if __name__ == "__main__":
    sys.exit(main())
