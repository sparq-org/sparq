#!/usr/bin/env python3
"""Land reviewed sparq pull requests, oldest first.

  merge-clean.sh <PR> <reviewed head sha> <commit title> [commit message file]
  merge_queue.py list | drain | leave <PR> | hold <why> | resume
  merge_queue.py dependabot [hold list]      what a drain would say now, changing nothing

Call when the review of that exact head is clean, even while checks run, and
again when they finish. Each drain attempts everybody's ready work.
An older entry blocks conflicts from the start. It reserves its crates after
ci-fast passes on that head, or at once if the run cannot be read or refreshed.
The hold lasts through reruns until its deadline. A repaired head keeps its
place. Only merge-now.sh can authorize a merge, from fresh reads.

A green ci-fast is stale once main changes a crate of the pull request, or a
file under scripts/, .github/, ci/ or .config/ that the pull request changes
too. For a file, docs-quality is repeated as well. Several pull requests whose
green is stale, or that wait for each other, are tested together (batch.py).

Each drain also adds the Dependabot pull requests that may merge without a person
(dependabot.py). They come after everything that a thread queued. `list` says why
the others stay out. A thread can queue any of them itself.

A drain reads ahead for the next entries and stops by itself before a session's time limit
would kill it. Run the same command again then.

Entries, the lease and the hold live on GitHub (merge_state.py), so every
project that merges into sparq sees the same queue. While main is broken, hold
stops every merge but the fix (FIXES_MAIN=1), until resume. Until then a drain
checks only the fix and the caller's own entry, and no entry's time runs out.
An entry that is gone is no proof of a merge.
"""
from __future__ import annotations

import datetime as dt
import hashlib
import json
import os
import re
import signal
import subprocess
import sys
import time
from collections import deque
from concurrent.futures import Future, ThreadPoolExecutor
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
# What the queue knows of the Dependabot pull requests, in the shared state.
UPDATES = "dependabot.json"
DAY = dt.timedelta(days=1)
# A failed check of a Dependabot pull request is read again after this, for a repeat by hand.
LOOK_AGAIN = dt.timedelta(hours=1)
# Seconds that a drain spends on finding Dependabot pull requests, and on one request for it.
FINDING, ONE_REQUEST = 120, 20
# Seconds until a drain stops by itself. Many sessions may run a command for ten minutes, and a
# killed drain keeps its lease.
LIMIT = 480
# How many entries a drain reads ahead, and with how many requests at a time. GitHub refuses
# more than about 900 requests a minute.
AHEAD, READERS = 12, 6
# Seconds that a drain trusts what it read of the shared state, and keeps notes to itself. Before
# a merge or a rerun it always reads the state again.
AGE = 10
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
        self.timeout = 60
        self.bases: dict[str, str] = {}

    def api(self, path: str, *args: str):
        out = subprocess.run(["gh", "api", f"{REPO}/{path}", *args], check=True,
                             capture_output=True, text=True, timeout=self.timeout).stdout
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

    def steps(self, run: dict, check: str) -> list[dict]:
        jobs = list(self.pages(f"actions/runs/{run['id']}/attempts/{run['run_attempt']}/jobs", "jobs"))
        passed = run["conclusion"] == "success"
        if not jobs and not passed:
            return []  # A run that never started has no job.
        if (len(jobs) != 1 or jobs[0]["name"] != JOBS[check]
                or (jobs[0]["conclusion"] == "success") != passed):
            raise ValueError(f"cannot verify the {check} job")
        if jobs[0]["run_attempt"] != run["run_attempt"]:
            raise ValueError(f"wrong {check} attempt")
        return jobs[0]["steps"]

    def refresh_step(self, run: dict, check: str = FAST) -> str | None:
        # The attempt's own steps reveal whether its workflow knows how to refresh.
        steps = [s for s in self.steps(run, check) if s["name"] == REFRESH]
        return steps[0]["conclusion"] if len(steps) == 1 else None

    def can_retest(self, run: dict, check: str = FAST) -> bool:
        if run["status"] != "completed":
            # A pending job has no result yet. Read the workflow on the fetched head.
            workflow = self.git("show", f"{run['head_sha']}:.github/workflows/{check}.yml")
            return workflow.returncode == 0 and sum(
                line.strip() == f"- name: {REFRESH}" for line in workflow.stdout.splitlines()) == 1
        return self.refresh_step(run, check) == ("skipped" if run["run_attempt"] == 1 else "success")

    def git(self, *args: str) -> subprocess.CompletedProcess:
        # A file or a name need not be UTF-8, and what is printed or stored must be.
        return subprocess.run(["git", "-C", self.dir, *args], capture_output=True, text=True,
                              errors="backslashreplace", timeout=120, check=False)

    def output(self, *args: str) -> str:
        result = self.git(*args)
        if result.returncode:
            raise RuntimeError(f"git {args[0]}: {result.stderr.strip()}")
        return result.stdout

    def fetch(self, prs: list[int], branches: list[str] | None = None) -> None:
        STATE.check_origin()
        fetch = ("fetch", "-q", "--no-tags", "--no-write-fetch-head", "origin")
        main = "+refs/heads/main:refs/merge-queue/main"
        refs = [f"refs/pull/{n}/head" for n in prs] + [f"refs/heads/{b}" for b in branches or []]
        if self.git(*fetch, main, *refs).returncode:
            # A deleted pull ref must not strand every other entry.
            self.output(*fetch, main)
            for ref in refs:
                self.git(*fetch, ref)
        self.main = self.output("rev-parse", "--verify", "refs/merge-queue/main^{commit}").strip()

    def push(self, commit: str, branch: str) -> None:
        """For the branches of the batches only: whatever was there is replaced."""
        STATE.check_origin()
        self.output("push", "-q", "--no-verify", "--force", "origin", f"{commit}:refs/heads/{branch}")

    def merge(self, ours: str, theirs: str, message: str = "queue") -> str | None:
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
        return self.commit(tree, message, ours)

    def commit(self, tree: str, message: str, *parents: str) -> str:
        return self.output("-c", "user.name=queue", "-c", "user.email=queue@invalid", "commit-tree",
                           tree, *(a for parent in parents for a in ("-p", parent)), "-m", message).strip()

    def tree(self, commit: str) -> str:
        return self.output("rev-parse", "--verify", f"{commit}^{{tree}}").strip()

    def parents(self, commit: str) -> list[str]:
        return self.output("rev-list", "--parents", "-n", "1", commit).split()[1:]

    def base(self, sha: str) -> str:
        if sha not in self.bases:
            self.bases[sha] = self.output("merge-base", self.main, sha).strip()
        return self.bases[sha]

    def touched(self, sha: str) -> list[str]:
        """The files that a pull request changes, with both names of a rename."""
        names = self.output("diff", "--name-only", "--no-renames", "-z", self.base(sha), sha, "--")
        return [name for name in names.split("\0") if name]

    def clash(self, ours: str, theirs: str, shared: set[str]) -> bool:
        """Does `theirs` conflict with `ours`, where only the `shared` files differ in both? A
        whole merge takes much longer than one of these files, which mostly is CHANGELOG.md."""
        for path in sorted(shared):
            blobs = [self.git("rev-parse", "-q", "--verify", f"{commit}:{path}")
                     for commit in (ours, self.base(theirs), theirs)]
            if any(blob.returncode for blob in blobs):
                return self.merge(ours, theirs) is None  # Added, removed or renamed.
            result = self.git("merge-file", "-q", "-p", "--object-id", *(b.stdout.strip() for b in blobs))
            if result.returncode:
                # Also for a Git without --object-id, or a file that is not text.
                return self.merge(ours, theirs) is None
        return False

    def unresolved(self, pr: int) -> bool:
        """Is there a review thread that is open, or that cannot be read?"""
        for thread in self.pages(f"pulls/{pr}/ccr/review_threads"):
            states = [thread[k] for k in ("resolved", "isResolved", "is_resolved") if k in thread]
            if not states or not all(s is True for s in states):
                return True
        return False

    def land(self, e: dict, batch: str = "") -> tuple[int, str]:
        # No shared message file for another drain to overwrite or remove.
        env = {**os.environ, "BUILT_WITH": e["built_with"], "FIXES_MAIN": e["fixes_main"],
               "QUEUE_MAIN": self.main, "QUEUE_LEASE": self.lease, "BATCH": batch}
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


def order(e: dict) -> tuple[dt.datetime, int]:
    return dt.datetime.fromisoformat(e["joined"]), e["pr"]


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
    return sorted(entries, key=order)


def replace(*changes: tuple[dict, dict | None]) -> None:
    """Change or remove entries in one commit, but none that its thread changed meanwhile."""

    def edit(files: dict) -> dict:
        return {name: after and json.dumps(after, indent=1) + "\n" for before, after in changes
                if json.loads(files.get(name := entry_path(before["pr"]), "null")) == before}

    STATE.change(edit)


def recall(files: dict) -> tuple[dict[str, str], dict[str, dict]]:
    """By pull request: the head that somebody took out, and what is known of the newest head.
    What cannot be read is found again."""
    try:
        data = json.loads(files.get(UPDATES, "{}"))
        return ({n: sha for n, sha in data.get("left", {}).items() if SHA.fullmatch(sha)},
                {n: known for n, known in data.get("heads", {}).items() if SHA.fullmatch(known["sha"])})
    except ERRORS:
        return {}, {}


def recorded(left: dict, heads: dict) -> dict:
    """The change of the shared state that stores this."""
    text = json.dumps({"left": left, "heads": heads}, indent=1, sort_keys=True) + "\n"
    return {UPDATES: text if left or heads else None}


def add(gh, pr: int, sha: str, title: str, message: str, at: dt.datetime, pull=None,
        update: dict | None = None) -> dict | None:
    """`update` marks what the queue adds by itself, for Dependabot. That returns None when
    somebody queued the pull request or took this head out in the meantime."""
    if pr < 1 or not SHA.fullmatch(sha) or not title.strip():
        sys.exit("NOT QUEUED: give a PR number, full reviewed head sha and title")
    if pull is None:
        pull = gh.pull(pr)
    if reason := invalid(pull, sha):
        sys.exit(f"NOT QUEUED #{pr}: {reason}")
    thread = THREAD.search(pull["body"] or "") if update is None else None
    e = {"pr": pr, "sha": sha, "title": title, "message": message,
         "thread": thread[1] if thread else "", "joined": at.isoformat(),
         "hold_from": at.isoformat(), "reruns": 0, "built_with": "", "fixes_main": "",
         "note": "", "side_check_ok": ""}
    if update is None:
        e.update(built_with=os.environ.get("BUILT_WITH", ""),
                 fixes_main=os.environ.get("FIXES_MAIN", ""), side_check_ok=side_check_reason())
    else:
        # What the caller says in the environment is about its own pull request.
        e["dependabot"] = update
    done = {}

    def edit(files: dict) -> dict:
        nonlocal done
        done, old = dict(e), json.loads(files.get(entry_path(pr), "null"))
        if update is not None and ((old and "dependabot" not in old)
                                   or recall(files)[0].get(str(pr)) == sha):
            done = None
            return {}
        if old and at - dt.datetime.fromisoformat(old["hold_from"]) <= FORGET:
            done["joined"] = old["joined"]
            if old["sha"] == sha:
                done["side_check_ok"] = e["side_check_ok"] or old.get("side_check_ok", "")
                for key in ("hold_from", "reruns", "requested", "requested_docs", "together"):
                    if key in old:
                        done[key] = old[key]
        return {entry_path(pr): json.dumps(done, indent=1) + "\n"}

    STATE.change(edit)
    return done


def describe(e: dict) -> str:
    who = " (Dependabot)" if "dependabot" in e else f" (thread {e.get('thread') or 'not listed'})"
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


def dependabot():
    """The rules. Loaded late, so that a copied queue without them still merges the rest."""
    import dependabot as rules
    return rules


def batches(queue):
    """The pull requests that are tested together. Loaded late, because batch.py needs this file."""
    import batch
    return batch.Batches(queue)


class Updates:
    """The open Dependabot pull requests, and what each of them waits for."""

    def __init__(self, gh, at: dt.datetime, trial: Path | None = None, dry: bool = False) -> None:
        self.gh, self.at, self.trial, self.dry = gh, at, trial, dry
        self.still_open: set[str] = set()
        self.left: dict[str, str] = {}
        self.saved = "{}"
        #: What passed in this drain. An entry from an earlier one does not merge without it.
        self.eligible: set[tuple[int, str]] = set()

    def find(self) -> None:
        """Never stops the drain: whatever goes wrong here is printed."""
        usual = self.gh.timeout, STATE.timeout
        self.gh.timeout = STATE.timeout = ONE_REQUEST
        try:
            self.look()
        except Exception as error:  # noqa: BLE001
            print(f"Could not look for Dependabot pull requests: {type(error).__name__} {error} "
                  f"{getattr(error, 'stderr', '') or ''}"[:300], file=sys.stderr)
        finally:
            self.gh.timeout, STATE.timeout = usual

    def look(self) -> None:
        rules, end = dependabot(), time.monotonic() + FINDING
        rows = sorted((r for r in self.gh.pages("pulls?state=open") if rules.ours(r)),
                      key=lambda r: r["number"])
        self.still_open = {str(r["number"]) for r in rows}
        files = {} if self.dry else STATE.read()
        self.left, known = recall(files)
        self.saved = json.dumps(known, sort_keys=True)
        memory = {n: about for n, about in known.items() if n in self.still_open}
        try:
            if rows:
                self.each(rules, rows, files, memory, end)
        finally:
            self.remember(memory)

    def remember(self, memory: dict) -> None:
        """One commit for all of them, and none when nothing is new."""
        text = json.dumps(memory, sort_keys=True)
        if self.dry or text == self.saved:
            return

        def edit(files: dict) -> dict:
            # Somebody can take one out during this drain.
            left = {n: sha for n, sha in recall(files)[0].items() if n in self.still_open}
            return recorded(left, memory)

        STATE.change(edit)
        self.saved = text

    def each(self, rules, rows: list[dict], files: dict, memory: dict, end: float) -> None:
        # Another project can know a head that this clone does not have.
        self.gh.fetch([r["number"] for r in rows if self.gh.git(
            "rev-parse", "-q", "--verify", f"{r['head']['sha']}^{{commit}}").returncode])
        hold = (self.trial.read_text(encoding="utf-8") if self.trial
                else self.gh.output("show", f"{self.gh.main}:{rules.HOLD}"))
        version = hashlib.sha256((hold + Path(rules.__file__).read_text(encoding="utf-8"))
                                 .encode()).hexdigest()
        for row in rows:
            if time.monotonic() > end:
                print("Finding Dependabot pull requests takes too long, the next drain goes on.",
                      file=sys.stderr)
                break
            number, sha = row["number"], row["head"]["sha"]
            known = memory.get(str(number), {})
            if known.get("sha") != sha:
                known = memory[str(number)] = {"sha": sha}
            entry, eligible = None, False
            try:
                entry = json.loads(files.get(entry_path(number), "null"))
                if entry and "dependabot" not in entry:
                    continue  # A thread queued it.
                eligible = self.verdict(rules, row, known, hold, version)
                if eligible and not (entry and entry["sha"] == sha):
                    eligible = self.checks_allow(row, known, memory)
            except ERRORS as error:
                eligible = False
                known["note"] = (f"it could not be read: {error} "
                                 f"{getattr(error, 'stderr', '') or ''}").strip()[:300]
                print(f"Dependabot #{number}: {known['note']}", file=sys.stderr)
            if eligible:
                self.eligible.add((number, sha))
            elif entry:
                replace((entry, None))
            if self.dry:
                print(f"#{number} {row['title']}: {known['note'] or 'eligible'}")

    def verdict(self, rules, row: dict, known: dict, hold: str, version: str) -> bool:
        """What holds for this head whatever its checks say. Read once, until the rules change."""
        known["note"] = rules.outsider(row)
        if not known["note"] and self.left.get(str(row["number"])) == row["head"]["sha"]:
            known["note"] = "somebody took this head out of the queue"
        if known["note"]:
            return False
        if known.get("rules") != version:
            pull = self.gh.pull(row["number"])
            if pull["head"]["sha"] != row["head"]["sha"]:
                raise ValueError("the head moved")
            known.update(rules.judge(self.gh, pull, hold), rules=version)
        known["note"] = known["reason"]
        return not known["note"]

    def checks_allow(self, row: dict, known: dict, memory: dict) -> bool:
        """Adds it when the checks are green and new enough. Repeats them when they are old."""
        failed = known.get("failed")
        if failed and self.at - dt.datetime.fromisoformat(failed["at"]) < LOOK_AGAIN:
            known["note"] = failed["note"]
            return False
        known.pop("failed", None)
        number, sha = row["number"], row["head"]["sha"]
        if self.gh.merge(self.gh.main, sha) is None:
            known["note"] = "it conflicts with main, Dependabot has to rebase it"
            return False
        pull = self.gh.pull(number)
        if reason := invalid(pull, sha):
            known["note"] = reason
            return False
        state, known["note"], old = self.checks(pull, known["cargo"])
        if state == "old":
            state = self.repeat(known, old, memory)
        if state == "failed":
            known["failed"] = {"at": self.at.isoformat(), "note": known["note"]}
        if state != "green":
            return False
        if not self.dry:
            if not add(self.gh, number, sha, row["title"], known["message"], self.at, pull,
                       {"cargo": known["cargo"]}):
                return False
            print(f"#{number} (Dependabot) joined the queue: {row['title']}")
        return True

    def checks(self, pull: dict, cargo: bool) -> tuple[str, str, dict]:
        """(green, waiting, failed or old; why; the runs to repeat)."""
        sha = pull["head"]["sha"]
        runs = {FAST: self.gh.newest_run(sha), DOCS: newest_docs(self.gh.docs_runs(sha), pull)}
        # A failure needs somebody. A check that still runs only needs time.
        for name, run in runs.items():
            if run and run["status"] == "completed" and run["conclusion"] != "success":
                why = [f"{name} ended as {run['conclusion']}"]
                if name == DOCS:
                    failed = {s["name"] for s in self.gh.steps(run, DOCS)
                              if s["conclusion"] == "failure"}
                    why += [text for gate, text in dependabot().GATES.items() if gate in failed]
                return "failed", ", ".join(why), {}
        for name, run in runs.items():
            if not run:
                return "waiting", f"there is no {name} run on this head", {}
            if run["status"] != "completed" or run.get("busy"):
                return "waiting", f"waiting for {name} to finish", {}
        if cargo:
            passed = {s["name"] for s in self.gh.steps(runs[DOCS], DOCS)
                      if s["conclusion"] == "success"}
            if not passed >= dependabot().GATES.keys():
                # A repeat uses the workflow of the first run, so only a new head helps.
                return "failed", ("its docs-quality run did not check the audit records and "
                                  "licences, Dependabot has to rebase it"), {}
        old = {name: run for name, run in runs.items() if self.at - self.tested(run, name) > DAY}
        if old:
            return "old", f"{' and '.join(old)} tested a main that is more than a day old", old
        return "green", "", {}

    def tested(self, run: dict, check: str) -> dt.datetime:
        """When this run took the main that it tested. Only a verified refresh takes a new one."""
        refreshed = run["run_attempt"] > 1 and self.gh.refresh_step(run, check) == "success"
        when = dt.datetime.fromisoformat(run["run_started_at" if refreshed else "created_at"])
        if when.tzinfo is None:
            raise ValueError(f"{check} has no time zone")
        return when

    def repeat(self, known: dict, old: dict, memory: dict) -> str:
        last = known.get("repeated")
        if last and self.at - dt.datetime.fromisoformat(last) < DAY:
            known["note"] += ", and they were repeated less than a day ago"
            return "waiting"
        if not all(self.gh.can_retest(run, name) for name, run in old.items()):
            known["note"] += ", and this head cannot repeat it, Dependabot has to rebase it"
            return "failed"
        if self.dry:
            known["note"] += ", so a drain would repeat it"
            return "waiting"
        known["note"] += ", so it was started again"
        known["repeated"] = self.at.isoformat()
        self.remember(memory)  # First, so that an interrupted drain does not repeat it twice.
        for run in old.values():
            self.gh.rerun(run["id"])
        return "waiting"


class Facts:
    """What GitHub and Git say of one entry, read ahead. An error comes out where it is used."""

    def __init__(self, pool: ThreadPoolExecutor, gh, sha: str) -> None:
        self.gh, self.sha = gh, sha
        self._run, self._files = pool.submit(gh.newest_run, sha), pool.submit(gh.touched, sha)
        self._after: Future = pool.submit(self.simulate)

    def simulate(self) -> tuple[str, str | None]:
        main = self.gh.main
        return main, self.gh.merge(main, self.sha)

    def after(self) -> str | None:
        """Main with this head merged, or None for a conflict."""
        main, after = self._after.result()
        # Something merged since.
        return after if main == self.gh.main else self.simulate()[1]

    def files(self) -> list[str]:
        return self._files.result()

    def run(self) -> dict | None:
        return self._run.result()


class Queue:
    def __init__(self, gh, at: dt.datetime, asked: int | None = None) -> None:
        self.gh, self.at, self.asked, self.say = gh, at, asked, []
        self.end = time.monotonic() + LIMIT
        self.pulls: dict[int, dict] = {}
        self.listed = 0.0
        self.known: dict[str, str] = {}
        self.known_at = -float("inf")
        self.notes: dict[int, tuple[dict, dict | None]] = {}
        self.noted = time.monotonic()
        self.updates = Updates(gh, at)
        self.batches = batches(self)
        #: The ones that need a new check, or wait for one that does. A run to repeat, or None.
        self.old: dict[int, tuple[dict, tuple | None]] = {}
        #: Which pairs conflict, once for each drain.
        self.compared: dict[tuple[int, int], bool] = {}
        #: Main with an entry merged, from its turn in this drain.
        self.after: dict[int, str] = {}
        self.cargo_landed = False
        self.files: dict[tuple[int, str], list[str]] = {}
        self.reserved: dict[int, set[str]] = {}
        self.merged: set[tuple[int, str]] = set()
        self.lease = Lease(STATE)
        gh.lease = self.lease.token

    def in_the_way(self, e: dict, after: str, holder: dict) -> str:
        shared = self.reserved[e["pr"]] & self.reserved[holder["pr"]]
        if shared:
            return "both change " + " ".join(sorted(shared))
        # Files that only one of them changes cannot conflict, except where one moves a directory.
        # Then the younger one can merge first and the older one gets the conflict with main.
        both = (set(self.files[e["pr"], e["sha"]]) & set(self.files[holder["pr"], holder["sha"]]))
        pair = e["pr"], holder["pr"]
        if both and pair not in self.compared:
            # Use the reviewed objects, never a mutable pull ref.
            self.compared[pair] = self.gh.clash(after, holder["sha"], both)
        return "they conflict" if both and self.compared[pair] else ""

    def behind(self, e: dict, after: str) -> str:
        """The entry of a thread that this Dependabot pull request has to wait for. Any entry
        counts, also a stuck one: the update must not make the thread do its work again."""
        def touched(pr: int, sha: str) -> set[str]:
            if (pr, sha) not in self.files:
                self.files[pr, sha] = self.gh.touched(sha)
            files = self.files[pr, sha]
            return crates(files) | {f for f in files if dependabot().record(f)}

        mine = touched(e["pr"], e["sha"])
        for other in read_queue():
            if "dependabot" in other or other["pr"] == e["pr"]:
                continue
            waits = f"waits for #{other['pr']}, which a thread queued: "
            try:
                if shared := mine & touched(other["pr"], other["sha"]):
                    return waits + "both change " + " ".join(sorted(shared))
                if self.gh.merge(after, other["sha"]) is None:
                    return waits + "they conflict"
            except ERRORS as error:
                return waits + f"cannot compare them: {error}"[:200]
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

    def note(self, before: dict, after: dict | None) -> None:
        """Keep a change until the next write, as one with an earlier change of the entry."""
        first, _ = self.notes.get(before["pr"], (before, None))
        self.notes[before["pr"]] = first, after

    def write(self) -> None:
        """A note that cannot be saved must not hide a merge or stop the drain."""
        notes, self.notes, self.noted = list(self.notes.values()), {}, time.monotonic()
        if not notes:
            return
        try:
            replace(*notes)
        except ERRORS as error:
            names = " ".join(f"#{before['pr']}" for before, _ in notes)
            self.say.append(f"{names} could not be updated in the queue: {error}")

    def change(self, edit) -> None:
        STATE.change(edit)

    def look(self) -> dict[str, str]:
        self.known_at, self.known = time.monotonic(), STATE.read()
        return self.known

    def shared(self) -> dict[str, str]:
        """The shared state as it was at most AGE seconds ago."""
        return self.known if time.monotonic() - self.known_at < AGE else self.look()

    def paused(self, e: dict) -> bool:
        """During a hold nothing but the fix can merge, and each check costs requests."""
        return bool(self.shared().get(MAIN_HOLD, "").strip()
                    and e["fixes_main"] != "1" and e["pr"] != self.asked)

    def pull(self, pr: int) -> dict:
        """From the listing of the open ones, or else by itself."""
        return self.pulls.get(pr) or self.gh.pull(pr)

    def list_pulls(self) -> None:
        if self.pulls and time.monotonic() - self.listed < 60:
            return
        self.listed = time.monotonic()
        try:
            self.pulls = {row["number"]: {**row, "merged": row["merged_at"] is not None}
                          for row in self.gh.pages("pulls?state=open")}
        except ERRORS as error:
            self.pulls = {}
            print(f"Cannot list the pull requests, so each is read by itself: {error}", file=sys.stderr)

    def reserve(self, pr: int, sha: str, files: list[str]) -> None:
        self.files[pr, sha] = files
        self.reserved[pr] = crates(files)

    def unready(self, e: dict) -> bool:
        """Would something else than an old check keep it from merging?"""
        if self.old[e["pr"]][1]:
            return False  # The last step before the merge looked at everything else.
        before = dict(e)
        state = self.docs_blocked(e, self.pull(e["pr"]), self.gh.docs_runs(e["sha"]), False)
        if not state and self.gh.unresolved(e["pr"]):
            state, e["note"] = "stuck", "unresolved or unreadable review threads, resolve them first"
        if state:
            self.tell(before, e, state)
        return bool(state)

    def one(self, e: dict, holders: list[dict], facts: Facts) -> str:
        pr, sha, update = e["pr"], e["sha"], e.get("dependabot")
        if update and (pr, sha) not in self.updates.eligible:
            e["note"] = "this drain could not check whether it may still merge by itself"
            return "waiting"
        if update and update["cargo"] and self.cargo_landed:
            e["note"] = "one cargo update lands in a drain, and it made this lock old"
            return "waiting"
        pull = self.pull(pr)
        if pull["state"] == "closed":
            e["note"] = "already merged" if pull.get("merged") else "closed without merging"
            return "gone"
        if reason := invalid(pull, sha):
            e["note"] = reason
            return "stuck"
        if pull.get("mergeable_state") == "dirty":
            e["note"] = "conflicts with main, resolve it and get the new head reviewed"
            return "stuck"
        after = facts.after()
        if after is None:
            e["note"] = "conflicts with main, resolve it and get the new head reviewed"
            return "stuck"
        self.reserve(pr, sha, facts.files())
        self.after[pr] = after
        if batch := self.batches.testing.get((pr, sha)):
            e["note"] = self.batches.note(batch, pr)
            return "waiting"
        if update:
            state, e["note"], _ = self.updates.checks(pull, update["cargo"])
            if state != "green":
                # The next drain looks at it again, and repeats an old check.
                return "waiting" if state == "waiting" else "gone"
            if why := self.behind(e, after):
                e["note"] = why
                return "waiting"
        run = facts.run()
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
            for holder in [] if update else holders:
                tested = (holder["pr"], holder["sha"]) in self.batches.testing
                if holder["pr"] == pr or (order(holder) > order(e) and not tested):
                    continue
                if why := self.in_the_way(e, after, holder):
                    e["note"] = (f"waits for #{holder['pr']}, which is "
                                 f"{'being tested' if tested else 'before it'}: {why}")
                    self.old[pr] = e, None
                    return "waiting"
        runs = self.gh.docs_runs(sha)
        if state := self.docs_blocked(e, pull, runs, e["fixes_main"] == "1"):
            return state
        code, e["note"] = self.gh.land(e)
        if code == 0:
            return "merged"
        if code in (STALE, STALE_FILES, STALE_DOCS):
            again = run, newest_docs(runs, pull), code
            if update or e["fixes_main"] == "1":
                return self.repeat(e, *again)
            self.old[pr] = e, again
            return "waiting"
        return "waiting" if code in (RUNNING, WAITS) else "stuck"

    def drain(self) -> None:
        """Raises Busy when another drain has the lease, or took it over."""
        self.lease.take()
        try:
            if why := held():
                # Nothing else can merge now, and each check costs several requests.
                self.say.append(f"Every merge waits: {why}")
                self.drain_all([])
                return
            self.updates.find()
            holders = self.batches.settle()
            for e in holders:
                self.reserve(e["pr"], e["sha"], self.gh.touched(e["sha"]))
            self.drain_all(holders)
            self.batches.plan(holders)
        finally:
            self.write()
            self.lease.release()

    def drain_all(self, holders: list[dict]) -> None:
        seen = set()
        while True:
            # Pick up arrivals during this drain, without polling an unfinished check.
            entries = [e for e in read_queue(self.look())
                       if (e["pr"], e["sha"]) not in seen and not self.paused(e)]
            # Dependabot comes last and one at a time: a thread can queue something meanwhile.
            entries = [e for e in entries if "dependabot" not in e] or entries[:1]
            if not entries:
                return
            seen.update((e["pr"], e["sha"]) for e in entries)
            try:
                if not self.each(entries, holders):
                    self.say.append(f"This drain stopped after {LIMIT // 60} minutes. "
                                    "Run the same command again for the rest.")
                    return
            finally:
                self.write()

    def each(self, entries: list[dict], holders: list[dict]) -> bool:
        """False when the time ran out."""
        self.gh.fetch([e["pr"] for e in entries])
        self.list_pulls()
        rest, ready = deque(entries), deque()
        with ThreadPoolExecutor(max_workers=READERS) as pool:
            while rest or ready:
                if time.monotonic() > self.end:
                    pool.shutdown(wait=False, cancel_futures=True)
                    return False
                while rest and len(ready) < AHEAD:
                    e = rest.popleft()
                    ready.append((e, Facts(pool, self.gh, e["sha"])))
                self.lease.keep()
                if self.turn(*ready.popleft(), holders):
                    self.gh.fetch([])
        return True

    def turn(self, e: dict, facts: Facts, holders: list[dict]) -> bool:
        """Has main changed?"""
        before = dict(e)
        try:
            if self.paused(e):
                return False
            if self.at - dt.datetime.fromisoformat(e["hold_from"]) > FORGET:
                state, e["note"] = "gone", "expired, add it again after checking the review"
            elif json.loads(self.shared().get(entry_path(e["pr"]), "null")) != before:
                return False
            else:
                state = self.one(e, holders, facts)
        except ERRORS as error:
            state = "waiting"
            e["note"] = f"could not check it, try again: {error} {getattr(error, 'stderr', '') or ''}"[:300]
        self.record(before, e, state, holders)
        return state == "merged"

    def tell(self, before: dict, e: dict, state: str) -> None:
        """What the entry waits for. In the same drain this takes the place of an earlier answer."""
        e["state"] = state
        if e != before:
            self.note(before, e)
        self.say = [line for line in self.say if not line.startswith(f"#{e['pr']} ")] + [describe(e)]
        if time.monotonic() - self.noted >= AGE:
            self.write()

    def record(self, before: dict, e: dict, state: str, holders: list[dict]) -> None:
        if state == "merged":
            self.merged.add((e["pr"], e["sha"]))
            self.cargo_landed |= e.get("dependabot", {}).get("cargo", False)
            print(e["note"], flush=True)
        if state in ("merged", "gone"):
            self.note(before, None)
            if state == "gone":
                self.say.append(f"#{e['pr']} left the queue: {e['note']}")
        else:
            if (state == "waiting" and e["pr"] in self.reserved and "dependabot" not in e
                    and all(e["pr"] != holder["pr"] for holder in holders)
                    and self.at - dt.datetime.fromisoformat(e["hold_from"]) <= HOLD):
                holders.append(e)
            self.tell(before, e, state)
        # Another drain must know at once what merged and what was started again.
        if (state == "merged" or e["reruns"] != before["reruns"]
                or time.monotonic() - self.noted >= AGE):
            self.write()


def show() -> None:
    """Reads only the shared state. What it says of Dependabot is from the last drain."""
    files = STATE.read()
    if why := files.get(MAIN_HOLD, "").strip():
        print(f"Every merge waits: {why}")
    entries = read_queue(files)
    for e in entries:
        print(describe(e))
    queued = {str(e["pr"]) for e in entries}
    for number, known in recall(files)[1].items():
        if known.get("note") and number not in queued:
            print(f"#{number} (Dependabot) not queued: {known['note']}")


def leave(pr: int) -> None:
    """Takes an entry out. The next drain must not add the same Dependabot head again."""
    name = entry_path(pr)

    def edit(files: dict) -> dict:
        change = {name: None}
        try:
            entry = json.loads(files.get(name, "null"))
            if entry and "dependabot" in entry:
                left, heads = recall(files)
                change |= recorded({**left, str(pr): entry["sha"]}, heads)
        except ERRORS as error:
            print(f"Cannot read {name}: {error}", file=sys.stderr)
        return change

    STATE.change(edit)


def main(argv: list[str]) -> int:
    gh = GitHub()
    if argv[:1] == ["dependabot"] and len(argv) in (1, 2):
        Updates(gh, now(), Path(argv[1]) if len(argv) == 2 else None, dry=True).look()
        return 0
    if argv == ["list"]:
        show()
        return 0
    if argv[:1] == ["leave"] and len(argv) == 2:
        leave(int(argv[1]))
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
    # A session that stops this drain does not have to keep the lease.
    signal.signal(signal.SIGTERM, lambda *_: sys.exit("Stopped."))
    try:
        sys.exit(main(sys.argv[1:]))
    except ERRORS as error:
        sys.exit(f"Queue stopped. Check the PR and try again: {error} {getattr(error, 'stderr', '') or ''}")
