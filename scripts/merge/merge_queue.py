#!/usr/bin/env python3
"""Land reviewed sparq pull requests, oldest first.

  merge-clean.sh <PR> <reviewed head sha> <commit title> [commit message file]
  merge_queue.py list | drain | leave <PR> | hold <why> | resume

Call when the review of that exact head is clean, even while checks run, and
again when they finish. Each drain attempts everybody's ready work.
An older entry blocks conflicts from the start. It reserves its crates after
ci-fast passes on that head, or at once if the run cannot be read or refreshed.
The hold lasts through reruns until its deadline. A repaired head keeps its
place. Only merge-now.sh can authorize a merge, from fresh reads.

A green ci-fast is stale once main changes a crate of the pull request, or a
file under scripts/, .github/, ci/ or .config/ that the pull request changes
too. For a file, docs-quality is repeated as well.

Entries, the lease and the hold live on GitHub (merge_state.py), so every
project that merges into sparq sees the same queue. While main is broken, hold
stops every merge but the fix (FIXES_MAIN=1), until resume. Until then a drain
checks only the fix and the caller's own entry, and no entry's time runs out.
An entry that is gone is no proof of a merge.
"""
from __future__ import annotations

import datetime as dt
import json
import os
import re
import subprocess
import sys
from pathlib import Path

from merge_state import HOLD as MAIN_HOLD
from merge_state import Busy, Lease, State, now

HERE = Path(__file__).resolve().parent
STATE = State()
REPO = "repos/sparq-org/sparq"
HOLD = dt.timedelta(minutes=100)
FORGET = dt.timedelta(hours=12)
MAX_RERUNS = 3
STALE, RUNNING, WAITS = 3, 4, 5
# Main changed a file of the pull request: repeat both checks, or only docs-quality.
STALE_FILES, STALE_DOCS = 6, 7
REFRESH = "A re-run tests main as it is now"
# The two checks, and the name of the one job of each.
FAST, DOCS = "ci-fast", "docs-quality"
JOBS = {FAST: "ci-fast", DOCS: "docs-quality quick-gates"}
# What the script tests read. In docs/ or CHANGELOG.md nearly every pull request would repeat.
TOOLING = ("scripts/", ".github/", "ci/", ".config/")
AFTER_MAIN = (" If main caused it and main is fixed, re-run the failed job, "
              "which tests current main.")
SHA = re.compile(r"[0-9a-f]{40}")
SOURCE = re.compile(r"\.(rs|toml|ts|tsx|js|nr)\Z")
CRATE = re.compile(r"^(?:crates|vendor|gui|bindings|js|zk|proof-methods)/[^/]+/")
THREAD = re.compile(r"thread=(cmsg_[\w-]+)")
ERRORS = (subprocess.SubprocessError, RuntimeError, OSError, ValueError, KeyError,
          TypeError, AttributeError, IndexError, SyntaxError)


def crates(files: list[str]) -> set[str]:
    return {m[0] for f in files if SOURCE.search(f) and (m := CRATE.match(f))}


def tooling(files: list[str]) -> set[str]:
    return {f for f in files if f.startswith(TOOLING)}


def invalid(pull: dict, sha: str) -> str:
    """These conditions apply both when joining and at the last read."""
    if pull["state"] != "open" or pull["merged"] is not False:
        return "not open"
    if pull["draft"] is not False:
        return "draft, mark it ready and check the review"
    if pull["head"]["sha"] != sha:
        return "head moved, get the new head reviewed and add it again"
    if not pull["head"]["ref"] or pull["head"]["ref"].startswith("release-plz"):
        return "a release needs a person to merge it"
    if pull["base"]["ref"] != "main":
        return "target main and run ci-fast there before joining"
    return ""


def side_check_reason() -> str:
    reason = os.environ.get("SIDE_CHECK_OK")
    if reason is not None and not reason.strip():
        raise ValueError("SIDE_CHECK_OK needs a non-empty reason")
    return (reason or "").strip()


def validate_runs(runs: list[dict], sha: str) -> None:
    for run in runs:
        if (run["head_sha"] != sha or run["event"] != "pull_request"
                or any(type(run[k]) is not int or run[k] < 1 for k in ("id", "run_attempt", "run_number"))):
            raise ValueError("invalid workflow attempt")


def reviewed_link(run: dict, pull: dict, workflow: str) -> dict:
    links = [p for p in run["pull_requests"] if p["number"] == pull["number"]
             and p["base"]["ref"] == "main" and p["head"]["sha"] == pull["head"]["sha"]]
    if run["head_branch"] != pull["head"]["ref"] or len(links) != 1:
        raise ValueError(f"{workflow} is not for this PR and reviewed head on main")
    return links[0]


def newest_docs(runs: list[dict], pull: dict) -> dict | None:
    if not runs:
        return None
    validate_runs(runs, pull["head"]["sha"])
    attempts = {(r["run_number"], r["run_attempt"]): r for r in runs}
    if len(attempts) != len(runs):
        raise ValueError("docs-quality listing changed, try again")
    run = attempts[max(attempts)]
    link = reviewed_link(run, pull, DOCS)
    last = {r["id"]: max(o["run_attempt"] for o in runs if o["id"] == r["id"]) for r in runs}
    return {**run, "base_sha": link["base"].get("sha"), "repeats": sum(n - 1 for n in last.values())}


def docs_check(runs: list[dict], pull: dict, fixes: bool, reason: str) -> tuple[int, str] | None:
    run = newest_docs(runs, pull)
    if run is None:
        return None
    status, result = run["status"], run["conclusion"]
    if status in ("queued", "in_progress", "waiting", "requested", "pending") and result is None:
        return None if fixes else (RUNNING, "waiting for docs-quality to finish")
    if status == "completed":
        if result in ("success", "skipped"):
            return None
        if result in ("failure", "timed_out", "cancelled", "startup_failure"):
            return None if reason else (1, f"docs-quality ended as {result}, inspect the run and fix it")
    raise ValueError("cannot verify docs-quality result")


class GitHub:
    """REST and read-only merge simulations in the caller's clone."""

    def __init__(self) -> None:
        self.dir = os.environ.get("SPARQ_CLONE", ".")
        self.main = ""
        self.lease = ""

    def api(self, path: str, *args: str):
        out = subprocess.run(["gh", "api", f"{REPO}/{path}", *args], check=True,
                             capture_output=True, text=True, timeout=60).stdout
        return json.loads(out) if out.strip() else None

    def pages(self, path: str, key: str | None = None):
        sep = "&" if "?" in path else "?"
        page = 1
        while True:
            data = self.api(f"{path}{sep}per_page=100&page={page}")
            items = data[key] if key else data
            if not isinstance(items, list):
                raise TypeError(f"unreadable listing for {path}")
            if key and len(items) < 100 and (page - 1) * 100 + len(items) != data["total_count"]:
                raise ValueError(f"incomplete listing for {path}")
            yield from items
            if len(items) < 100 or (key and page * 100 == data["total_count"]):
                return
            page += 1

    def pull(self, pr: int) -> dict:
        pull = self.api(f"pulls/{pr}")
        if pull["number"] != pr:
            raise ValueError("wrong pull request")
        return pull

    def files(self, pr: int, count: int) -> list[str]:
        rows = list(self.pages(f"pulls/{pr}/files"))
        if not count or len({r["filename"] for r in rows}) != count:
            raise ValueError("incomplete pull request file list")
        return [r[k] for r in rows for k in ("filename", "previous_filename") if k in r]

    def runs(self, sha: str) -> list[dict]:
        runs = list(self.pages(f"actions/workflows/ci-fast.yml/runs?head_sha={sha}"
                               "&event=pull_request", "workflow_runs"))
        return self.checked_fast_runs(runs, sha)

    def docs_runs(self, sha: str) -> list[dict]:
        return list(self.pages(f"actions/workflows/docs-quality.yml/runs?head_sha={sha}"
                               "&event=pull_request", "workflow_runs"))

    @staticmethod
    def checked_fast_runs(runs: list[dict], sha: str) -> list[dict]:
        validate_runs(runs, sha)
        if len({run["id"] for run in runs}) != len(runs):
            raise ValueError("ci-fast listing changed, try again")
        return runs

    def newest_run(self, sha: str) -> dict | None:
        runs = self.runs(sha)
        if not runs:
            return None
        # The remote count survives leave/rejoin, a replaced file and a reopened PR.
        latest = max(runs, key=lambda r: r["run_number"])
        return {**latest, "repeats": sum(r["run_attempt"] - 1 for r in runs),
                "passed": any(r["conclusion"] == "success" for r in runs),
                "busy": any(r["status"] != "completed" for r in runs)}

    def rerun(self, run: int) -> None:
        self.api(f"actions/runs/{run}/rerun", "-X", "POST")

    def refresh_step(self, run: dict, check: str = FAST) -> str | None:
        # The attempt's own steps reveal whether its workflow knows how to refresh.
        jobs = list(self.pages(f"actions/runs/{run['id']}/attempts/{run['run_attempt']}/jobs", "jobs"))
        passed = run["conclusion"] == "success"
        if not jobs and not passed:
            return None  # A run that never started has no job.
        if (len(jobs) != 1 or jobs[0]["name"] != JOBS[check]
                or (jobs[0]["conclusion"] == "success") != passed):
            raise ValueError(f"cannot verify the {check} job")
        if jobs[0]["run_attempt"] != run["run_attempt"]:
            raise ValueError(f"wrong {check} attempt")
        steps = [s for s in jobs[0]["steps"] if s["name"] == REFRESH]
        return steps[0]["conclusion"] if len(steps) == 1 else None

    def can_retest(self, run: dict, check: str = FAST) -> bool:
        if run["status"] != "completed":
            # A pending job has no result yet. Read the workflow on the fetched head.
            workflow = self.git("show", f"{run['head_sha']}:.github/workflows/{check}.yml")
            return workflow.returncode == 0 and sum(
                line.strip() == f"- name: {REFRESH}" for line in workflow.stdout.splitlines()) == 1
        return self.refresh_step(run, check) == ("skipped" if run["run_attempt"] == 1 else "success")

    def git(self, *args: str) -> subprocess.CompletedProcess:
        return subprocess.run(["git", "-C", self.dir, *args], capture_output=True,
                              text=True, timeout=120, check=False)

    def output(self, *args: str) -> str:
        result = self.git(*args)
        if result.returncode:
            raise RuntimeError(f"git {args[0]}: {result.stderr.strip()}")
        return result.stdout

    def fetch(self, prs: list[int]) -> None:
        STATE.check_origin()
        fetch = ("fetch", "-q", "--no-tags", "--no-write-fetch-head", "origin")
        main = "+refs/heads/main:refs/merge-queue/main"
        refs = [f"refs/pull/{n}/head" for n in prs]
        if self.git(*fetch, main, *refs).returncode:
            # A deleted pull ref must not strand every other entry.
            self.output(*fetch, main)
            for ref in refs:
                self.git(*fetch, ref)
        self.main = self.output("rev-parse", "--verify", "refs/merge-queue/main^{commit}").strip()

    def merge(self, ours: str, theirs: str) -> str | None:
        """A temporary commit in the object database, or None for a conflict."""
        result = self.git("merge-tree", "--write-tree", ours, theirs)
        tree = result.stdout.partition("\n")[0]
        # Git 2.43 also exits 1 for an unknown ref, but only a conflict writes a tree.
        if result.returncode == 1 and SHA.fullmatch(tree):
            return None
        if result.returncode or not SHA.fullmatch(tree):
            raise RuntimeError(f"git merge-tree {ours} {theirs}: {result.stderr.strip()}")
        # A squash has only one parent. Giving it the topic as a parent too
        # can hide a conflict when two topics share commits.
        return self.output("-c", "user.name=queue", "-c", "user.email=queue@invalid",
                           "commit-tree", tree, "-p", ours, "-m", "queue").strip()

    def land(self, e: dict) -> tuple[int, str]:
        # No shared message file for another drain to overwrite or remove.
        env = {**os.environ, "BUILT_WITH": e["built_with"], "FIXES_MAIN": e["fixes_main"],
               "QUEUE_MAIN": self.main, "QUEUE_LEASE": self.lease}
        # The caller may be draining another PR.
        env.pop("SIDE_CHECK_OK", None)
        if e.get("side_check_ok"):
            env["SIDE_CHECK_OK"] = e["side_check_ok"]
        done = subprocess.run(["bash", str(HERE / "merge-now.sh"), str(e["pr"]), e["sha"],
                               e["title"], "-"], input=e["message"], env=env,
                              capture_output=True, text=True, check=False)
        return done.returncode, (done.stdout + done.stderr).strip()


def entry_path(pr: int) -> str:
    return f"{pr}.json"


def load(name: str) -> dict | None:
    return json.loads(STATE.read().get(name, "null"))


def read_queue(files: dict | None = None) -> list[dict]:
    entries = []
    for name, text in (STATE.read() if files is None else files).items():
        if not re.fullmatch(r"\d+\.json", name):
            continue
        try:
            e = json.loads(text)
            if (type(e["pr"]) is not int or e["pr"] < 1 or name != entry_path(e["pr"])
                    or not SHA.fullmatch(e["sha"])):
                raise ValueError("invalid PR or reviewed head")
            for key in ("joined", "hold_from"):
                if dt.datetime.fromisoformat(e[key]).tzinfo is None:
                    raise ValueError("missing queue time zone")
            entries.append(e)
        except ERRORS as error:
            print(f"Cannot read {name}, repair or add that PR again: {error}", file=sys.stderr)
    return sorted(entries, key=lambda e: (dt.datetime.fromisoformat(e["joined"]), e["pr"]))


def replace(before: dict, after: dict | None) -> None:
    """Change or remove an entry, unless its thread changed it meanwhile."""
    name = entry_path(before["pr"])

    def edit(files: dict) -> dict:
        if json.loads(files.get(name, "null")) != before:
            return {}
        return {name: after and json.dumps(after, indent=1) + "\n"}

    STATE.change(edit)


def add(gh, pr: int, sha: str, title: str, message: str, at: dt.datetime, pull=None) -> dict:
    if pr < 1 or not SHA.fullmatch(sha) or not title.strip():
        sys.exit("NOT QUEUED: give a PR number, full reviewed head sha and title")
    if pull is None:
        pull = gh.pull(pr)
    if reason := invalid(pull, sha):
        sys.exit(f"NOT QUEUED #{pr}: {reason}")
    thread = THREAD.search(pull["body"] or "")
    e = {"pr": pr, "sha": sha, "title": title, "message": message,
         "thread": thread[1] if thread else "", "joined": at.isoformat(),
         "hold_from": at.isoformat(), "reruns": 0, "built_with": os.environ.get("BUILT_WITH", ""),
         "fixes_main": os.environ.get("FIXES_MAIN", ""), "note": "",
         "side_check_ok": side_check_reason()}
    done = {}

    def edit(files: dict) -> dict:
        nonlocal done
        done, old = dict(e), json.loads(files.get(entry_path(pr), "null"))
        if old and at - dt.datetime.fromisoformat(old["hold_from"]) <= FORGET:
            done["joined"] = old["joined"]
            if old["sha"] == sha:
                done["side_check_ok"] = e["side_check_ok"] or old.get("side_check_ok", "")
                for key in ("hold_from", "reruns", "requested", "requested_docs"):
                    if key in old:
                        done[key] = old[key]
        return {entry_path(pr): json.dumps(done, indent=1) + "\n"}

    STATE.change(edit)
    return done


def describe(e: dict) -> str:
    who = f" (thread {e.get('thread') or 'not listed'})"
    return f"#{e['pr']}{who} {e.get('state', 'queued')}: {e.get('note') or 'waiting for a drain'}"


def held() -> str:
    return STATE.read().get(MAIN_HOLD, "").strip()


def resume(at: dt.datetime) -> None:
    """Lift the hold. The time on hold does not count against an entry."""

    def edit(files: dict) -> dict:
        changes: dict = {MAIN_HOLD: None}
        if files.get(MAIN_HOLD, "").strip():
            for e in read_queue(files):
                changes[entry_path(e["pr"])] = json.dumps(
                    {**e, "hold_from": at.isoformat()}, indent=1) + "\n"
        return changes

    STATE.change(edit)


def needs_attention() -> None:
    for entry in read_queue():
        if entry.get("state") == "stuck":
            print(describe(entry))


class Queue:
    def __init__(self, gh, at: dt.datetime, asked: int | None = None) -> None:
        self.gh, self.at, self.asked, self.say = gh, at, asked, []
        self.reserved: dict[int, set[str]] = {}
        self.merged: set[tuple[int, str]] = set()
        self.lease = Lease(STATE)
        gh.lease = self.lease.token

    def in_the_way(self, e: dict, after: str, holder: dict) -> str:
        shared = self.reserved[e["pr"]] & self.reserved[holder["pr"]]
        if shared:
            return "both change " + " ".join(sorted(shared))
        # Use the reviewed objects, never a mutable pull ref.
        if self.gh.merge(after, holder["sha"]) is None:
            return "they conflict"
        return ""

    def after_main(self, run: dict, check: str) -> str:
        """What to do when a check failed because of main. A hint must not change the verdict."""
        try:
            return AFTER_MAIN if self.gh.can_retest(run, check) else ""
        except ERRORS:
            return ""

    def fast_failed(self, run: dict) -> str:
        return (f"ci-fast ended as {run['conclusion']}, inspect the run and fix it."
                + self.after_main(run, FAST))

    def docs_blocked(self, e: dict, pull: dict, runs: list[dict], fixes: bool) -> str:
        """The state while docs-quality stands in the way, or nothing."""
        blocked = docs_check(runs, pull, fixes, e.get("side_check_ok", ""))
        if not blocked:
            return ""
        code, e["note"] = blocked
        if code == RUNNING:
            return "waiting"
        e["note"] += "." + self.after_main(newest_docs(runs, pull), DOCS)
        return "stuck"

    def repeat(self, e: dict, run: dict, docs: dict | None, code: int) -> str:
        def attempt(r: dict) -> list[int]:
            return [r["id"], r["run_attempt"]]

        # What to start again, and where the entry keeps the attempt that it asked for.
        todo = {} if code == STALE_DOCS else {FAST: (run, "requested")}
        left_out = ""
        if code != STALE and docs and docs["status"] == "completed":
            if self.gh.can_retest(docs, DOCS):
                todo[DOCS] = (docs, "requested_docs")
            else:
                left_out = " docs-quality was not repeated, because this branch cannot refresh it."
        asked = " and ".join(todo) or DOCS
        todo = {name: (r, key) for name, (r, key) in todo.items() if e.get(key) != attempt(r)}
        if not todo:
            e["note"] = f"already requested {asked} again, call again when that finishes"
            return "waiting"
        if max(e["reruns"], *(r["repeats"] for r, _ in todo.values())) >= MAX_RERUNS:
            e["note"] += " The three retries are used up. Update and review the head."
            return "stuck"
        if FAST in todo and not self.gh.can_retest(run):
            e["note"] += " This run cannot refresh main. Update and review the head."
            return "stuck"
        pull = self.gh.pull(e["pr"])
        if reason := invalid(pull, e["sha"]):
            e["note"] = reason
            return "stuck"
        latest = self.gh.newest_run(e["sha"])
        if latest and latest["status"] == "completed" and latest["conclusion"] != "success":
            e["note"] = self.fast_failed(latest)
            return "stuck"
        changed = (not latest or attempt(latest) != attempt(run)
                   or latest["status"] != "completed" or latest.get("busy")
                   or (FAST in todo and latest["repeats"] >= MAX_RERUNS))
        if DOCS in todo and not changed:
            runs = self.gh.docs_runs(e["sha"])
            if state := self.docs_blocked(e, pull, runs, False):
                return state
            newest = newest_docs(runs, pull)
            changed = (not newest or attempt(newest) != attempt(docs)
                       or any(r["status"] != "completed" for r in runs))
        if changed:
            e["note"] = "the head or check changed, check the review and run the command again"
            return "waiting"
        entry = load(entry_path(e["pr"]))
        if (not entry or entry["sha"] != e["sha"]
                or any(entry.get(key) == attempt(r) for r, key in todo.values())):
            e["note"] = "the queue entry changed, check the current head"
            return "stuck"
        why = "main changed one of its crates"
        if code != STALE:
            found = re.search(r"main changed .+? since the green run", e["note"])
            why = found[0] if found else "main changed one of its files"
        for count, (r, key) in enumerate(todo.values()):
            self.gh.rerun(r["id"])
            # Batch keeps this even when the next request fails.
            e[key] = attempt(r)
            if not count:
                e["reruns"] += 1
                e["hold_from"] = self.at.isoformat()
        e["note"] = (f"{why}, so {' and '.join(todo)} {'were' if len(todo) > 1 else 'was'} "
                     f"started again.{left_out}")
        return "waiting"

    def replace(self, before: dict, after: dict | None) -> None:
        """A note that cannot be saved must not hide a merge or stop the drain."""
        try:
            replace(before, after)
        except ERRORS as error:
            self.say.append(f"#{before['pr']} could not be updated in the queue: {error}")

    def one(self, e: dict, holders: list[dict]) -> str:
        pr, sha = e["pr"], e["sha"]
        pull = self.gh.pull(pr)
        if pull["state"] == "closed":
            e["note"] = "already merged" if pull.get("merged") else "closed without merging"
            return "gone"
        if reason := invalid(pull, sha):
            e["note"] = reason
            return "stuck"
        if pull.get("mergeable_state") == "dirty":
            e["note"] = "conflicts with main, resolve it and get the new head reviewed"
            return "stuck"
        after = self.gh.merge(self.gh.main, sha)
        if after is None:
            e["note"] = "conflicts with main, resolve it and get the new head reviewed"
            return "stuck"
        self.reserved[pr] = crates(self.gh.files(pr, pull["changed_files"]))
        run = self.gh.newest_run(sha)
        if run and run["status"] == "completed" and run["conclusion"] != "success":
            e["note"] = self.fast_failed(run)
            return "stuck"
        if not run or run["status"] != "completed" or run.get("busy"):
            if (run and run["status"] in ("queued", "in_progress") and run["conclusion"] is None
                    and not (e["reruns"] or run["repeats"] or run.get("passed"))
                    and self.reserved[pr] and self.gh.can_retest(run)):
                # Keep the entry for conflict checks even when it reserves no crates.
                self.reserved[pr].clear()
            e["note"] = "waiting for ci-fast to finish"
            return "waiting"
        if e["fixes_main"] != "1":
            for holder in holders:
                if holder["pr"] == pr or holder["joined"] > e["joined"]:
                    continue
                if why := self.in_the_way(e, after, holder):
                    e["note"] = f"waits for #{holder['pr']}, which is before it: {why}"
                    return "waiting"
        runs = self.gh.docs_runs(sha)
        if state := self.docs_blocked(e, pull, runs, e["fixes_main"] == "1"):
            return state
        code, e["note"] = self.gh.land(e)
        if code == 0:
            return "merged"
        if code in (STALE, STALE_FILES, STALE_DOCS):
            return self.repeat(e, run, newest_docs(runs, pull), code)
        return "waiting" if code in (RUNNING, WAITS) else "stuck"

    def drain(self) -> None:
        """Raises Busy when another drain has the lease, or took it over."""
        self.lease.take()
        try:
            self.drain_all()
        finally:
            self.lease.release()

    def drain_all(self) -> None:
        seen, holders = set(), []
        while True:
            # Pick up arrivals during this drain, without polling an unfinished check.
            entries = [e for e in read_queue() if (e["pr"], e["sha"]) not in seen]
            if not entries:
                return
            seen.update((e["pr"], e["sha"]) for e in entries)
            if why := held():
                # Nothing else can merge now, and each check costs several requests.
                self.say.append(f"Every merge waits: {why}")
                entries = [e for e in entries if e["fixes_main"] == "1" or e["pr"] == self.asked]
            self.batch(entries, holders)

    def batch(self, entries: list[dict], holders: list[dict]) -> None:
        self.gh.fetch([e["pr"] for e in entries])
        refresh = False
        for e in entries:
            before = dict(e)
            self.lease.keep()
            if refresh:
                self.gh.fetch([])
                refresh = False
            try:
                if self.at - dt.datetime.fromisoformat(e["hold_from"]) > FORGET:
                    state, e["note"] = "gone", "expired, add it again after checking the review"
                elif load(entry_path(e["pr"])) != before:
                    continue
                else:
                    state = self.one(e, holders)
            except ERRORS as error:
                state = "waiting"
                e["note"] = f"could not check it, try again: {error} {getattr(error, 'stderr', '') or ''}"[:300]
            if state == "merged":
                self.merged.add((e["pr"], e["sha"]))
                print(e["note"])
                refresh = True
            if state in ("merged", "gone"):
                self.replace(before, None)
                if state == "gone":
                    self.say.append(f"#{e['pr']} left the queue: {e['note']}")
                continue
            if (state == "waiting" and e["pr"] in self.reserved
                    and self.at - dt.datetime.fromisoformat(e["hold_from"]) <= HOLD):
                holders.append(e)
            e["state"] = state
            if e != before:
                self.replace(before, e)
            self.say.append(describe(e))


def main(argv: list[str]) -> int:
    gh = GitHub()
    if argv == ["list"]:
        if why := held():
            print(f"Every merge waits: {why}")
        for e in read_queue():
            print(describe(e))
        return 0
    if argv[:1] == ["leave"] and len(argv) == 2:
        name = entry_path(int(argv[1]))
        STATE.change(lambda files: {name: None})
        return 0
    if argv == ["resume"]:
        resume(now())
        return 0
    if argv[:1] == ["hold"] and len(argv) == 2 and argv[1].strip():
        text = " ".join(argv[1].split()) + "\n"
        STATE.change(lambda files: {MAIN_HOLD: text})
        return 0
    asked = None
    if argv[:1] == ["add"] and len(argv) in (4, 5):
        asked = int(argv[1])
        pull = gh.pull(asked)
        if pull["merged"] is True and pull["head"]["sha"] == argv[2]:
            print(f"#{asked} was already merged at the reviewed head.")
            needs_attention()
            return 0
        message = Path(argv[4]).read_text(encoding="utf-8") if len(argv) == 5 else ""
        try:
            add(gh, asked, argv[2], argv[3], message, now(), pull)
        except SystemExit as error:
            print(error)
            needs_attention()
            return 1
    elif argv != ["drain"]:
        print(__doc__)
        return 2

    queue = Queue(gh, now(), asked)
    try:
        queue.drain()
    except Busy as busy:
        print(f"Another thread is draining the queue, {busy}. Run the same command again shortly.")
        for e in read_queue():
            print(describe(e))
        return 1
    for line in queue.say:
        print(line)
    if asked is None:
        return 0
    if (asked, argv[2]) in queue.merged:
        return 0
    pull = gh.pull(asked)
    if pull["merged"] is True and pull["head"]["sha"] == argv[2]:
        print(f"#{asked} was merged by another thread.")
        return 0
    entry = load(entry_path(asked))
    if entry is None:
        print(f"#{asked} did not merge and left the queue. Check its status before adding it again.")
    elif entry.get("state") == "stuck":
        print(f"#{asked} needs your attention. {entry['note']}")
    else:
        print(f"#{asked} is queued. Run the same command again when the wait ends.")
    return 1


if __name__ == "__main__":
    try:
        sys.exit(main(sys.argv[1:]))
    except ERRORS as error:
        sys.exit(f"Queue stopped. Check the PR and try again: {error} {getattr(error, 'stderr', '') or ''}")
