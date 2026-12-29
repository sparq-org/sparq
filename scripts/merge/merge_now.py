#!/usr/bin/env python3
"""Authorize one squash. Any unreadable condition stops the admin merge."""
from __future__ import annotations

import ast
import datetime as dt
import fcntl
import os
import subprocess
import sys
from pathlib import Path
from urllib.parse import quote

import tomllib
from merge_queue import (
    ERRORS,
    HERE,
    QUEUE,
    REPO,
    RUNNING,
    SHA,
    STALE,
    WAITS,
    GitHub,
    crates,
    entry_path,
    invalid,
    load,
    now,
)

RELEASE_LIMIT = dt.timedelta(hours=3)
LABEL = "release:landing"


class Refused(Exception):
    def __init__(self, reason: str, code: int = 1):
        super().__init__(reason)
        self.code = code


def timestamp(value: str) -> dt.datetime:
    when = dt.datetime.fromisoformat(value)
    if when.tzinfo is None or when > now():
        raise ValueError(f"invalid time: {value}")
    return when


def tip(gh: GitHub) -> str:
    ref = gh.api("git/ref/heads/main")
    obj = ref["object"]
    if ref["ref"] != "refs/heads/main" or obj["type"] != "commit" or not SHA.fullmatch(obj["sha"]):
        raise Refused("cannot verify main")
    return obj["sha"]


def reviewed(gh: GitHub, pr: int, sha: str) -> dict:
    pull = gh.pull(pr)
    if reason := invalid(pull, sha):
        raise Refused(reason)
    return pull


def green(gh: GitHub, pull: dict) -> dict:
    sha = pull["head"]["sha"]
    runs = gh.runs(sha)
    if not runs:
        raise Refused("no ci-fast run on this head")
    if any(r["status"] != "completed" for r in runs):
        raise Refused("a ci-fast run is still going", RUNNING)
    run = max(runs, key=lambda r: r["run_number"])
    if run["conclusion"] != "success":
        raise Refused("newest ci-fast run did not succeed")
    links = [p for p in run["pull_requests"] if p["number"] == pull["number"]
             and p["base"]["ref"] == "main" and p["head"]["sha"] == sha]
    if run["head_branch"] != pull["head"]["ref"] or len(links) != 1:
        raise Refused("ci-fast is not for this PR and reviewed head on main")
    return {**run, "base_sha": links[0]["base"].get("sha")}


def reviews(gh: GitHub, pr: int) -> None:
    for thread in gh.pages(f"pulls/{pr}/ccr/review_threads"):
        states = [thread[k] for k in ("resolved", "isResolved", "is_resolved") if k in thread]
        if not states or not all(s is True for s in states):
            raise Refused("unresolved or unreadable review threads, resolve them first")


def main_status(gh: GitHub, fixes: bool) -> None:
    path = "actions/workflows/ci-main.yml/runs?branch=main&status=completed"
    for run in gh.pages(path, "workflow_runs"):
        if (run["head_branch"] != "main" or run["event"] not in ("workflow_dispatch", "push", "schedule")
                or run["head_repository"]["full_name"] != REPO.removeprefix("repos/")
                or run["status"] != "completed"):
            raise Refused("cannot verify ci-main on main")
        if run["conclusion"] in ("cancelled", "skipped", "neutral"):
            continue
        if run["conclusion"] == "failure":
            if not fixes:
                raise Refused("ci-main is red on main, merge only the fix", WAITS)
            return
        if run["conclusion"] == "success":
            return
        raise Refused("cannot verify ci-main's conclusion")
    raise Refused("no completed ci-main verdict on main", WAITS)


def optional_text(name: str) -> str:
    try:
        return (HERE / name).read_text(encoding="utf-8")
    except FileNotFoundError:
        return ""


def local_holds(gh: GitHub, pr: int, files: list[str]) -> None:
    hold = optional_text("main-hold.txt").strip()
    if hold:
        raise Refused(f"main is broken, waiting for {hold[:200]}", WAITS)
    live = []
    for row in optional_text("landing-slots.tsv").splitlines():
        row = row.partition("#")[0]
        if not row.strip():
            continue
        holder, end, paths = row.split("\t")
        if int(holder) <= 0 or not paths.split():
            raise Refused("cannot read landing-slots.tsv")
        if dt.datetime.fromisoformat(end.strip()) > now():
            live.append((int(holder), end, paths.split()))
    if any(holder == pr for holder, _, _ in live):
        return
    for holder, end, paths in live:
        if any(f == p or f.startswith(p.rstrip("/") + "/") for p in paths for f in files):
            state = gh.pull(holder)["state"]
            if state == "open":
                raise Refused(f"#{holder} has a landing slot until {end}, merge after it", WAITS)
            if state != "closed":
                raise Refused("cannot verify the landing slot holder")


def release_wait(reason: str, start: dt.datetime) -> None:
    if now() - start <= RELEASE_LIMIT:
        raise Refused(reason, WAITS)
    print(f"WARNING: RELEASE HOLD EXCEEDED 3 HOURS. Proceeding despite {reason}.", file=sys.stderr)


def release_labels(gh: GitHub) -> None:
    # A PR may have been open for weeks before it got the label.
    for issue in gh.pages(f"issues?state=open&labels={quote(LABEL)}"):
        if "pull_request" not in issue:
            continue
        if issue["state"] != "open" or not isinstance(issue["pull_request"], dict):
            raise Refused("cannot verify the release label listing")
        number = issue["number"]
        applied = [timestamp(ev["created_at"]) for ev in gh.pages(f"issues/{number}/events")
                   if ev["event"] == "labeled" and ev["label"]["name"] == LABEL]
        if not applied:
            raise Refused(f"cannot verify when #{number} got {LABEL}")
        release_wait(f"#{number} has the {LABEL} label", max(applied))


def suites(gh: GitHub, version_commit: str) -> set[str]:
    # Read the same release gate as post_merge_batch.py, even in a copied queue.
    # Use committed data, never imports from the caller's working tree.
    table = tomllib.loads(gh.output("show", f"{version_commit}:ci/post-merge.toml"))
    dispatch = {entry["workflow"] for entry in table["suite"]}
    health = ast.parse(gh.output("show", f"{version_commit}:scripts/main_health.py"))
    (required,) = [ast.literal_eval(node.value) for node in health.body if isinstance(node, ast.Assign)
                   and any(isinstance(t, ast.Name) and t.id == "SUITES" for t in node.targets)]
    if not required or not set(required) <= dispatch:
        raise Refused("cannot verify the release suite list")
    return set(required)


def release_version(gh: GitHub, main: str) -> None:
    version = tomllib.loads(gh.output("show", f"{main}:Cargo.toml"))["workspace"]["package"]["version"]
    if not isinstance(version, str) or not version:
        raise Refused("cannot read the workspace version")
    tag = f"v{version}"
    refs = gh.api(f"git/matching-refs/tags/{quote(tag, safe='')}")
    if not isinstance(refs, list):
        raise Refused("cannot read the release tags")
    if any(ref["ref"] == f"refs/tags/{tag}" for ref in refs):
        return
    commit = gh.output("log", "-1", "--format=%H", '-G^version = "', main, "--", "Cargo.toml").strip()
    if not SHA.fullmatch(commit):
        raise Refused("cannot find the version commit")
    required = suites(gh, commit)
    for run in gh.pages(f"actions/runs?head_sha={commit}&branch=main", "workflow_runs"):
        if (run["head_sha"] == commit and run["head_branch"] == "main"
                and run["event"] in ("workflow_dispatch", "push", "schedule")
                and run["head_repository"]["full_name"] == REPO.removeprefix("repos/")):
            required.discard(run["path"].split("@")[0].rsplit("/", 1)[-1])
    if required:
        when = timestamp(gh.output("show", "-s", "--format=%cI", commit).strip())
        release_wait(f"{tag} still needs suites on {commit[:12]}: {', '.join(sorted(required))}", when)


def stale_crates(gh: GitHub, main: str, files: list[str], run: dict) -> set[str]:
    mine = crates(files)
    if not mine:
        return set()

    def changed(*history: str) -> set[str]:
        # Count reverted changes too, and both names of a rename.
        names = gh.output("log", "--first-parent", "--diff-merges=first-parent", "--no-renames",
                          "--format=", "--name-only", "-z", *history, "--")
        return mine & crates(names.split("\0"))

    built = os.environ.get("BUILT_WITH")
    since_build = None
    if built:
        if not SHA.fullmatch(built) or gh.git("merge-base", "--is-ancestor", built, main).returncode:
            raise Refused("BUILT_WITH must be a full commit on main")
        since_build = changed(f"{built}..{main}")
        if not since_build:
            return set()
    # Only a verified refresh can supersede a stale local build.
    if run["run_attempt"] > 1 and gh.refresh_step(run) == "success":
        since = timestamp(run["run_started_at"])
    elif since_build is not None:
        return since_build
    else:
        since = timestamp(run["created_at"])
        # Main can move between creating the original merge and registering the run.
        base = run["base_sha"]
        if base is not None and base != main:
            if not SHA.fullmatch(base) or gh.git("merge-base", "--is-ancestor", base, main).returncode:
                raise Refused("cannot verify the base of the original ci-fast run")
            if earlier := changed(f"{base}..{main}"):
                return earlier
    if gh.output("rev-parse", "--is-shallow-repository").strip() == "true":
        before = since - dt.timedelta(seconds=1)
        if not gh.output("log", "-1", "--first-parent", "--format=%H", f"--until={before.isoformat()}", main):
            raise Refused("main history is too shallow to verify this check")
    return changed(f"--since={since.isoformat()}", main)


def authorize(gh: GitHub, pr: int, sha: str, title: str, message: str) -> str:
    pull = reviewed(gh, pr, sha)
    run = green(gh, pull)
    main = tip(gh)
    if os.environ.get("QUEUE_MAIN", main) != main:
        raise Refused("main moved since the queue checked conflicts, drain again", WAITS)
    files = gh.files(pr, pull["changed_files"])
    fixes = os.environ.get("FIXES_MAIN") == "1"
    if not fixes:
        local_holds(gh, pr, files)
    main_status(gh, fixes)
    release_version(gh, main)
    release_labels(gh)
    reviews(gh, pr)
    shared = stale_crates(gh, main, files, run)
    if shared:
        raise Refused(f"main changed {' '.join(sorted(shared))} since the green run. "
                      "Test with current main and pass BUILT_WITH=<that main sha>, "
                      "or update and review the head.", STALE)

    # The REST merge pins the head only. Serialize the last reads and the PUT
    # independently of the drain lock, and refuse if either side has moved.
    QUEUE.mkdir(exist_ok=True)
    with (QUEUE / ".landing").open("a") as lock:
        try:
            fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
        except BlockingIOError:
            raise Refused("another merge is finishing, drain again", WAITS) from None
        final = reviewed(gh, pr, sha)
        latest = green(gh, final)
        if (run["id"], run["run_attempt"]) != (latest["id"], latest["run_attempt"]):
            raise Refused("ci-fast changed, drain again", RUNNING)
        state = final["mergeable_state"]
        if state == "unknown":
            raise Refused("GitHub is still checking whether this merges", RUNNING)
        if state not in ("clean", "unstable", "has_hooks") or final["mergeable"] is not True:
            raise Refused(f"mergeable_state is {state}, inspect the PR")
        if "QUEUE_MAIN" in os.environ:
            queued = load(entry_path(pr))
            if (not queued or queued["sha"] != sha or queued["title"] != title
                    or queued["message"] != message or queued["fixes_main"] != os.environ["FIXES_MAIN"]
                    or queued["built_with"] != os.environ["BUILT_WITH"]):
                raise Refused("queue entry was withdrawn or changed")
        if tip(gh) != main:
            raise Refused("main moved during the final checks, drain again", WAITS)
        result = gh.api(f"pulls/{pr}/merge", "-X", "PUT", "-f", "merge_method=squash",
                        "-f", f"sha={sha}", "-f", f"commit_title={title} (#{pr})",
                        "-f", f"commit_message={message}")
        if result["merged"] is not True or not SHA.fullmatch(result["sha"]):
            raise Refused("GitHub did not confirm a merge, check the PR")
        return result["sha"]


def main(args: list[str]) -> int:
    if len(args) not in (3, 4):
        print("Use merge-clean.sh <PR> <reviewed head sha> <title> [message file]")
        return 1
    number, sha, title = args[:3]
    try:
        pr = int(number)
        if pr < 1 or not SHA.fullmatch(sha) or not title.strip():
            raise Refused("give the PR number, full reviewed head sha and title")
        message = ""
        if len(args) == 4:
            message = sys.stdin.read() if args[3] == "-" else Path(args[3]).read_text(encoding="utf-8")
        merged = authorize(GitHub(), pr, sha, title, message)
    except Refused as error:
        print(f"NOT MERGED #{number}: {error}")
        return error.code
    except ERRORS as error:
        print(f"NOT MERGED #{number}: could not verify the PR: {error} {getattr(error, 'stderr', '') or ''}")
        return 1
    print(f"merged #{pr} as {merged}")
    cancel = HERE / "cancel-stale-runs.py"
    if cancel.is_file():
        try:
            subprocess.run([sys.executable, str(cancel), "--cancel"], check=True, timeout=60)
        except (OSError, subprocess.SubprocessError) as error:
            print(f"Could not cancel stale runs: {error}", file=sys.stderr)
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
