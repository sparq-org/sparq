#!/usr/bin/env python3
"""Authorize one squash. Any unreadable condition stops the admin merge."""
from __future__ import annotations

import ast
import datetime as dt
import json
import os
import re
import subprocess
import sys
from pathlib import Path
from urllib.parse import parse_qs, quote, urlsplit

import tomllib
from merge_queue import (
    DOCS,
    ERRORS,
    FAST,
    HERE,
    MAIN_HOLD,
    REPO,
    RUNNING,
    SHA,
    STALE,
    STALE_DOCS,
    STALE_FILES,
    STATE,
    WAITS,
    Busy,
    GitHub,
    Lease,
    crates,
    docs_check,
    entry_path,
    invalid,
    newest_docs,
    now,
    reviewed_link,
    side_check_reason,
    tooling,
)

RELEASE_LIMIT = dt.timedelta(minutes=90)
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


def green(runs: list[dict], pull: dict) -> dict:
    if not runs:
        raise Refused("no ci-fast run on this head")
    if any(r["status"] != "completed" for r in runs):
        raise Refused("a ci-fast run is still going", RUNNING)
    run = max(runs, key=lambda r: r["run_number"])
    if run["conclusion"] != "success":
        raise Refused("newest ci-fast run did not succeed")
    link = reviewed_link(run, pull, "ci-fast")
    return {**run, "base_sha": link["base"].get("sha")}


def final_checks(gh: GitHub, pull: dict, fixes: bool, reason: str) -> dict:
    # Recheck both workflows in the same listing just before the squash.
    sha = pull["head"]["sha"]
    fast, docs = [], []
    for run in gh.pages(f"actions/runs?head_sha={sha}&event=pull_request", "workflow_runs"):
        path = run["path"].split("@")[0]
        if path == ".github/workflows/ci-fast.yml":
            fast.append(run)
        elif path == ".github/workflows/docs-quality.yml":
            docs.append(run)
        elif not path:
            raise ValueError("missing workflow path")
    latest = green(gh.checked_fast_runs(fast, sha), pull)
    if blocked := docs_check(docs, pull, fixes, reason):
        code, note = blocked
        raise Refused(note, code)
    return latest


THREAD_QUERY = """
query($owner: String!, $name: String!, $pr: Int!, $after: String) {
  repository(owner: $owner, name: $name) {
    nameWithOwner
    pullRequest(number: $pr) {
      number headRefOid
      reviewThreads(first: 100, after: $after) {
        totalCount nodes { id isResolved } pageInfo { hasNextPage endCursor }
      }
    }
  }
}
"""


def graphql_reviews(gh: GitHub, pr: int, sha: str) -> None:
    _, owner, name = REPO.split("/")
    args = ["gh", "api", "graphql", "-f", f"query={THREAD_QUERY}", "-f", f"owner={owner}",
            "-f", f"name={name}", "-F", f"pr={pr}"]
    after = []
    cursors = set()
    seen = set()
    total = None
    while True:
        result = subprocess.run(args + after, check=True, capture_output=True,
                                text=True, timeout=gh.timeout)
        response = json.loads(result.stdout, object_pairs_hook=unique_review_fields)
        if "errors" in response:
            raise Refused("GraphQL errors reading review threads")
        repo = response["data"]["repository"]
        pull = repo["pullRequest"]
        if (repo["nameWithOwner"] != f"{owner}/{name}" or type(pull["number"]) is not int
                or pull["number"] != pr or pull["headRefOid"] != sha):
            raise Refused("review threads do not match the reviewed pull request")
        page = pull["reviewThreads"]
        count, nodes = page["totalCount"], page["nodes"]
        info = page["pageInfo"]
        more, cursor = info["hasNextPage"], info["endCursor"]
        if (type(count) is not int or count < 0 or (total is not None and count != total)
                or not isinstance(nodes, list) or len(nodes) > 100 or type(more) is not bool):
            raise Refused("invalid review threads page")
        total = count
        if nodes:
            if not isinstance(cursor, str) or not cursor.strip() or cursor in cursors:
                raise Refused("invalid review threads cursor")
            cursors.add(cursor)
        elif total or cursor is not None:
            raise Refused("unexpected empty review threads page")
        for thread in nodes:
            identity = thread["id"]
            if not isinstance(identity, str) or not identity.strip() or identity in seen:
                raise Refused("invalid or duplicate review threads")
            seen.add(identity)
            if thread["isResolved"] is not True:
                raise Refused("unresolved or unreadable review threads, resolve them first")
        if len(seen) > total or more != (len(seen) < total):
            raise Refused("incomplete or inconsistent review threads")
        if not more:
            return
        after = ["-f", f"after={cursor}"]


def ccr_pagination(headers: str) -> tuple[dict[str, int], int | None]:
    """Read pagination evidence only. Never use Link targets for requests."""
    links = {}
    total = None
    for line in headers.split("\n")[1:]:
        key, sep, value = line.partition(":")
        if not sep or not key or key.strip() != key or key.lower() == "content-range":
            raise Refused("incomplete CCR response headers")
        if key.lower() == "x-total-count":
            if total is not None or not re.fullmatch("[0-9]+", value.strip()):
                raise Refused("invalid CCR total count")
            total = int(value)
        if key.lower() != "link":
            continue
        for item in value.split(","):
            match = re.fullmatch(r'<([^<>\s]+)>\s*;\s*rel\s*=\s*("[a-z]+"|[a-z]+)',
                                 item.strip(), re.IGNORECASE)
            if not match:
                raise Refused("incomplete CCR pagination metadata")
            rel = match[2].strip('"').lower()
            pages = parse_qs(urlsplit(match[1]).query, keep_blank_values=True).get("page", [])
            if (rel not in ("first", "prev", "next", "last") or rel in links
                    or len(pages) != 1 or not re.fullmatch("[1-9][0-9]*", pages[0])):
                raise Refused("incomplete CCR pagination metadata")
            links[rel] = int(pages[0])
    return links, total


def unique_review_fields(pairs: list) -> dict:
    fields = dict(pairs)
    if len(fields) != len(pairs):
        raise Refused("duplicate review response field")
    return fields


def reviews(gh: GitHub, pr: int, sha: str) -> None:
    # Include headers so only the HTTP status can select the fallback.
    required = 1
    total = None
    last = None
    seen = set()
    # Anonymous threads can look identical across valid pages. Bound requests
    # even when CCR repeats a full page forever without pagination metadata.
    for page in range(1, 101):
        path = f"{REPO}/pulls/{pr}/ccr/review_threads?per_page=100&page={page}"
        result = subprocess.run(["gh", "api", path, "--include"], capture_output=True,
                                text=True, timeout=gh.timeout)
        headers, separator, body = result.stdout.partition("\n\n")
        status = re.fullmatch(r"HTTP/\d+(?:\.\d+)? (\d{3})(?: .*)?", headers.partition("\n")[0])
        if page == 1 and separator and status and status[1] == "404" and result.returncode == 1:
            return graphql_reviews(gh, pr, sha)
        result.check_returncode()
        if not separator or not status or status[1] != "200":
            raise Refused("unreadable review threads response")
        threads = json.loads(body, object_pairs_hook=unique_review_fields)
        if not isinstance(threads, list) or len(threads) > 100:
            raise Refused("unreadable listing for review threads")
        links, count = ccr_pagination(headers)
        if count is not None:
            if total is not None and count != total:
                raise Refused("inconsistent CCR total count")
            total = count
        if total is not None:
            received = (page - 1) * 100 + len(threads)
            if received > total or (len(threads) < 100 and received != total):
                raise Refused("incomplete CCR thread count")
        if "last" in links:
            if last is not None and last != links["last"]:
                raise Refused("inconsistent CCR last page")
            last = links["last"]
        if (links.get("next", page + 1) != page + 1 or links.get("first", 1) != 1
                or links.get("prev", page - 1) != page - 1):
            raise Refused("incomplete CCR pagination")
        # A full page without links still needs a probe. An advertised page,
        # unlike that probe, must contain at least one thread.
        if "next" in links:
            required = page + 1
        if last is not None:
            if last < required or (page > last and threads):
                raise Refused("inconsistent CCR page count")
            required = last
        if (len(threads) < 100 and page < required
                or not threads and 1 < page <= required):
            raise Refused("incomplete CCR review threads")
        for thread in threads:
            if not isinstance(thread, dict):
                raise Refused("unreadable CCR review thread")
            if "id" in thread:
                identity = thread["id"]
                if (type(identity) not in (str, int) or not str(identity).strip()
                        or str(identity) in seen):
                    raise Refused("invalid or duplicate CCR review thread")
                seen.add(str(identity))
            states = [thread[k] for k in ("resolved", "isResolved", "is_resolved") if k in thread]
            if not states or not all(s is True for s in states):
                raise Refused("unresolved or unreadable review threads, resolve them first")
        if len(threads) < 100:
            return
    raise Refused("CCR pagination limit reached before confirming completion")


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


def main_hold(files: dict) -> None:
    if hold := files.get(MAIN_HOLD, "").strip():
        raise Refused(f"main is broken, waiting for {hold[:200]}", WAITS)


def release_wait(reason: str, held: dt.timedelta) -> None:
    if held <= RELEASE_LIMIT:
        raise Refused(reason, WAITS)
    print(f"WARNING: RELEASE HOLD EXCEEDED 90 MINUTES. Proceeding despite {reason}.", file=sys.stderr)


def held_today(changes: list[tuple[dt.datetime, bool]]) -> dt.timedelta:
    """How long the label was on in the last day. Taking it off and on again restarts nothing."""
    end = now()
    day, total, since = end - dt.timedelta(days=1), dt.timedelta(), None
    for when, on in [*sorted(changes), (end, False)]:
        if on:
            since = since or when
        elif since:
            total += max(when - max(since, day), dt.timedelta())
            since = None
    return total


def release_labels(gh: GitHub) -> None:
    # A PR may have been open for weeks before it got the label.
    for issue in gh.pages(f"issues?state=open&labels={quote(LABEL)}"):
        if "pull_request" not in issue:
            continue
        if issue["state"] != "open" or not isinstance(issue["pull_request"], dict):
            raise Refused("cannot verify the release label listing")
        number = issue["number"]
        changes = [(timestamp(ev["created_at"]), ev["event"] == "labeled")
                   for ev in gh.pages(f"issues/{number}/events")
                   if ev["event"] in ("labeled", "unlabeled") and ev["label"]["name"] == LABEL]
        if not any(on for _, on in changes):
            raise Refused(f"cannot verify when #{number} got {LABEL}")
        release_wait(f"#{number} has the {LABEL} label", held_today(changes))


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
        release_wait(f"{tag} still needs suites on {commit[:12]}: {', '.join(sorted(required))}", now() - when)


def changed_since(gh: GitHub, main: str, mine: set[str], run: dict, check: str = FAST) -> set[str]:
    """Which of these crates and files main changed since this run tested it."""
    if not mine:
        return set()

    def changed(*history: str) -> set[str]:
        # Count reverted changes too, and both names of a rename.
        names = gh.output("log", "--first-parent", "--diff-merges=first-parent", "--no-renames",
                          "--format=", "--name-only", "-z", *history, "--")
        names = names.split("\0")
        return mine & (crates(names) | tooling(names))

    built = os.environ.get("BUILT_WITH")
    since_build = None
    if built:
        if not SHA.fullmatch(built) or gh.git("merge-base", "--is-ancestor", built, main).returncode:
            raise Refused("BUILT_WITH must be a full commit on main")
        since_build = changed(f"{built}..{main}")
        if not since_build:
            return set()
    # Only a verified refresh can supersede a stale local build.
    if run["run_attempt"] > 1 and gh.refresh_step(run, check) == "success":
        since = timestamp(run["run_started_at"])
    elif since_build is not None:
        return since_build
    else:
        since = timestamp(run["created_at"])
        # Main can move between creating the original merge and registering the run.
        base = run["base_sha"]
        if base is not None and base != main:
            if not SHA.fullmatch(base) or gh.git("merge-base", "--is-ancestor", base, main).returncode:
                raise Refused(f"cannot verify the base of the original {check} run")
            if earlier := changed(f"{base}..{main}"):
                return earlier
    if gh.output("rev-parse", "--is-shallow-repository").strip() == "true":
        before = since - dt.timedelta(seconds=1)
        if not gh.output("log", "-1", "--first-parent", "--format=%H", f"--until={before.isoformat()}", main):
            raise Refused("main history is too shallow to verify this check")
    return changed(f"--since={since.isoformat()}", main)


def check_stale(gh: GitHub, main: str, files: list[str], run: dict, pull: dict) -> None:
    mine = tooling(files)
    changed = changed_since(gh, main, crates(files) | mine, run)
    code = STALE_FILES if changed & mine else STALE
    if mine and code == STALE:
        # The two checks can have tested different states of main. A pending run is left to
        # docs_check, and a branch whose docs-quality cannot refresh needs only ci-fast.
        docs = newest_docs(gh.docs_runs(pull["head"]["sha"]), pull)
        if docs and docs["status"] == "completed":
            old = changed_since(gh, main, mine, docs, DOCS)
            if old and gh.can_retest(docs, DOCS):
                code = STALE_FILES if changed else STALE_DOCS
                changed |= old
    if changed:
        raise Refused(f"main changed {' '.join(sorted(changed))} since the green run. "
                      "Test with current main and pass BUILT_WITH=<that main sha>, "
                      "or update and review the head.", code)


def authorize(gh: GitHub, pr: int, sha: str, title: str, message: str) -> str:
    pull = reviewed(gh, pr, sha)
    reason = side_check_reason()
    run = green(gh.runs(sha), pull)
    main = tip(gh)
    if os.environ.get("QUEUE_MAIN", main) != main:
        raise Refused("main moved since the queue checked conflicts, drain again", WAITS)
    files = gh.files(pr, pull["changed_files"])
    fixes = os.environ.get("FIXES_MAIN") == "1"
    if not fixes:
        main_hold(STATE.read())
    main_status(gh, fixes)
    release_version(gh, main)
    release_labels(gh)
    reviews(gh, pr, sha)
    check_stale(gh, main, files, run, pull)

    # The REST merge pins the head only. The lease keeps every other project out from
    # the last reads until the squash is confirmed. A drain passes its own.
    token = os.environ.get("QUEUE_LEASE", "")
    lease = Lease(STATE, token)
    try:
        if not token:
            lease.take()
        final = reviewed(gh, pr, sha)
        latest = final_checks(gh, final, fixes, reason)
        if (run["id"], run["run_attempt"]) != (latest["id"], latest["run_attempt"]):
            raise Refused("ci-fast changed, drain again", RUNNING)
        state = final["mergeable_state"]
        if state == "unknown":
            raise Refused("GitHub is still checking whether this merges", RUNNING)
        if state not in ("clean", "unstable", "has_hooks") or final["mergeable"] is not True:
            raise Refused(f"mergeable_state is {state}, inspect the PR")
        shared = STATE.read()
        lease.confirm(shared)
        if not fixes:
            main_hold(shared)
        if "QUEUE_MAIN" in os.environ:
            queued = json.loads(shared.get(entry_path(pr), "null"))
            if (not queued or queued["sha"] != sha or queued["title"] != title
                    or queued["message"] != message or queued["fixes_main"] != os.environ["FIXES_MAIN"]
                    or queued.get("side_check_ok", "") != reason
                    or queued["built_with"] != os.environ["BUILT_WITH"]):
                raise Refused("queue entry was withdrawn or changed")
        if tip(gh) != main:
            raise Refused("main moved during the final checks, drain again", WAITS)
        result = gh.api(f"pulls/{pr}/merge", "-X", "PUT", "-f", "merge_method=squash",
                        "-f", f"sha={sha}", "-f", f"commit_title={title} (#{pr})",
                        "-f", f"commit_message={message}")
        if result["merged"] is not True or not SHA.fullmatch(result["sha"]):
            raise Refused("GitHub did not confirm a merge, check the PR")
        if reason:
            print(f"#{pr} docs-quality exception: {reason}")
        return result["sha"]
    except Busy as busy:
        raise Refused(f"another merge is finishing, drain again: {busy}", WAITS) from None
    finally:
        if lease.until:
            lease.release()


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
