#!/usr/bin/env python3
"""Land reviewed sparq pull requests, oldest first.

  merge-clean.sh <PR> <reviewed head sha> <commit title> [commit message file]
  merge_queue.py list | drain | leave <PR>

Call when the review of that exact head is clean, even while checks run, and
again when they finish. Each drain attempts everybody's ready work.
An older entry blocks conflicts from the start. It reserves its crates after
ci-fast passes on that head, or at once if the run cannot be read or refreshed.
The hold lasts through reruns until its deadline. A repaired head keeps its
place. Only merge-now.sh can authorize a merge, from fresh reads.

Each PR lives in one replaceable file. A delayed directory listing can affect
order, so neither the listing nor disappearance of a file is proof of a merge.
"""
from __future__ import annotations

import datetime as dt
import fcntl
import json
import os
import re
import subprocess
import sys
import tempfile
from pathlib import Path

HERE = Path(__file__).resolve().parent
QUEUE = HERE / "queue"
REPO = "repos/sparq-org/sparq"
HOLD = dt.timedelta(minutes=100)
FORGET = dt.timedelta(hours=12)
MAX_RERUNS = 3
STALE, RUNNING, WAITS = 3, 4, 5
REFRESH = "A re-run tests main as it is now"
SHA = re.compile(r"[0-9a-f]{40}")
SOURCE = re.compile(r"\.(rs|toml|ts|tsx|js|nr)\Z")
CRATE = re.compile(r"^(?:crates|vendor|gui|bindings|js|zk|proof-methods)/[^/]+/")
THREAD = re.compile(r"thread=(cmsg_[\w-]+)")
ERRORS = (subprocess.SubprocessError, RuntimeError, OSError, ValueError, KeyError,
          TypeError, AttributeError, IndexError, SyntaxError)


def now() -> dt.datetime:
    return dt.datetime.now(dt.timezone.utc)


def crates(files: list[str]) -> set[str]:
    return {m[0] for f in files if SOURCE.search(f) and (m := CRATE.match(f))}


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


def docs_check(runs: list[dict], pull: dict, fixes: bool, reason: str) -> tuple[int, str] | None:
    if not runs:
        return None
    validate_runs(runs, pull["head"]["sha"])
    attempts = {(r["run_number"], r["run_attempt"]): r for r in runs}
    if len(attempts) != len(runs):
        raise ValueError("docs-quality listing changed, try again")
    run = attempts[max(attempts)]
    reviewed_link(run, pull, "docs-quality")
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

    def refresh_step(self, run: dict) -> str | None:
        # The attempt's own steps reveal whether its workflow knows how to refresh.
        jobs = list(self.pages(f"actions/runs/{run['id']}/attempts/{run['run_attempt']}/jobs", "jobs"))
        if len(jobs) != 1 or jobs[0]["name"] != "ci-fast" or jobs[0]["conclusion"] != "success":
            raise ValueError("cannot verify the ci-fast job")
        if jobs[0]["run_attempt"] != run["run_attempt"]:
            raise ValueError("wrong ci-fast attempt")
        steps = [s for s in jobs[0]["steps"] if s["name"] == REFRESH]
        return steps[0]["conclusion"] if len(steps) == 1 else None

    def can_retest(self, run: dict) -> bool:
        if run["status"] != "completed":
            # A pending job has no result yet. Read the workflow on the fetched head.
            workflow = self.git("show", f"{run['head_sha']}:.github/workflows/ci-fast.yml")
            return workflow.returncode == 0 and sum(
                line.strip() == f"- name: {REFRESH}" for line in workflow.stdout.splitlines()) == 1
        return self.refresh_step(run) == ("skipped" if run["run_attempt"] == 1 else "success")

    def git(self, *args: str) -> subprocess.CompletedProcess:
        return subprocess.run(["git", "-C", self.dir, *args], capture_output=True,
                              text=True, timeout=120, check=False)

    def output(self, *args: str) -> str:
        result = self.git(*args)
        if result.returncode:
            raise RuntimeError(f"git {args[0]}: {result.stderr.strip()}")
        return result.stdout

    def fetch(self, prs: list[int]) -> None:
        origin = self.output("config", "--get", "remote.origin.url").strip()
        if not re.fullmatch(r"(?:https://|ssh://git@|git@)github\.com[:/]sparq-org/sparq(?:\.git)?/?",
                            origin):
            raise RuntimeError("run inside a clone of sparq-org/sparq or set SPARQ_CLONE to one")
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
               "QUEUE_MAIN": self.main}
        # The caller may be draining another PR.
        env.pop("SIDE_CHECK_OK", None)
        if e.get("side_check_ok"):
            env["SIDE_CHECK_OK"] = e["side_check_ok"]
        done = subprocess.run(["bash", str(HERE / "merge-now.sh"), str(e["pr"]), e["sha"],
                               e["title"], "-"], input=e["message"], env=env,
                              capture_output=True, text=True, check=False)
        return done.returncode, (done.stdout + done.stderr).strip()


def entry_path(pr: int) -> Path:
    return QUEUE / f"{pr}.json"


def load(path: Path) -> dict | None:
    try:
        return json.loads(path.read_text(encoding="utf-8"))
    except FileNotFoundError:
        return None


def read_queue() -> list[dict]:
    entries = []
    for path in QUEUE.glob("*.json"):
        try:
            e = load(path)
            if e is None:
                continue
            if (type(e["pr"]) is not int or e["pr"] < 1 or path != entry_path(e["pr"])
                    or not SHA.fullmatch(e["sha"])):
                raise ValueError("invalid PR or reviewed head")
            for key in ("joined", "hold_from"):
                if dt.datetime.fromisoformat(e[key]).tzinfo is None:
                    raise ValueError("missing queue time zone")
            entries.append(e)
        except ERRORS as error:
            print(f"Cannot read {path.name}, repair or add that PR again: {error}", file=sys.stderr)
    return sorted(entries, key=lambda e: (dt.datetime.fromisoformat(e["joined"]), e["pr"]))


def save(e: dict) -> None:
    # Pids can coincide on different machines.
    with tempfile.NamedTemporaryFile(mode="w", encoding="utf-8", dir=QUEUE, delete=False) as part:
        json.dump(e, part, indent=1)
        part.write("\n")
    os.replace(part.name, entry_path(e["pr"]))


def drop(e: dict) -> None:
    entry_path(e["pr"]).unlink(missing_ok=True)


def add(gh, pr: int, sha: str, title: str, message: str, at: dt.datetime, pull=None) -> dict:
    if pr < 1 or not SHA.fullmatch(sha) or not title.strip():
        sys.exit("NOT QUEUED: give a PR number, full reviewed head sha and title")
    if pull is None:
        pull = gh.pull(pr)
    if reason := invalid(pull, sha):
        sys.exit(f"NOT QUEUED #{pr}: {reason}")
    old = load(entry_path(pr))
    thread = THREAD.search(pull["body"] or "")
    e = {"pr": pr, "sha": sha, "title": title, "message": message,
         "thread": thread[1] if thread else "", "joined": at.isoformat(),
         "hold_from": at.isoformat(), "reruns": 0, "built_with": os.environ.get("BUILT_WITH", ""),
         "fixes_main": os.environ.get("FIXES_MAIN", ""), "note": "",
         "side_check_ok": side_check_reason()}
    if old and at - dt.datetime.fromisoformat(old["hold_from"]) <= FORGET:
        e["joined"] = old["joined"]
        if old["sha"] == sha:
            if not e["side_check_ok"]:
                e["side_check_ok"] = old.get("side_check_ok", "")
            for key in ("hold_from", "reruns", "requested"):
                if key in old:
                    e[key] = old[key]
    save(e)
    return e


def describe(e: dict) -> str:
    who = f" (thread {e.get('thread') or 'not listed'})"
    return f"#{e['pr']}{who} {e.get('state', 'queued')}: {e.get('note') or 'waiting for a drain'}"


def needs_attention() -> None:
    for entry in read_queue():
        if entry.get("state") == "stuck":
            print(describe(entry))


class Queue:
    def __init__(self, gh, at: dt.datetime) -> None:
        self.gh, self.at, self.say = gh, at, []
        self.reserved: dict[int, set[str]] = {}
        self.merged: set[tuple[int, str]] = set()

    def in_the_way(self, e: dict, after: str, holder: dict) -> str:
        shared = self.reserved[e["pr"]] & self.reserved[holder["pr"]]
        if shared:
            return "both change " + " ".join(sorted(shared))
        # Use the reviewed objects, never a mutable pull ref.
        if self.gh.merge(after, holder["sha"]) is None:
            return "they conflict"
        return ""

    def repeat(self, e: dict, run: dict) -> str:
        attempt = [run["id"], run["run_attempt"]]
        if e.get("requested") == attempt:
            e["note"] = "ci-fast was already requested, check again when it finishes"
            return "waiting"
        if max(e["reruns"], run["repeats"]) >= MAX_RERUNS:
            e["note"] += " The three retries are used up. Update and review the head."
            return "stuck"
        if not self.gh.can_retest(run):
            e["note"] += " This run cannot refresh main. Update and review the head."
            return "stuck"
        if reason := invalid(self.gh.pull(e["pr"]), e["sha"]):
            e["note"] = reason
            return "stuck"
        latest = self.gh.newest_run(e["sha"])
        if latest and latest["status"] == "completed" and latest["conclusion"] != "success":
            e["note"] = f"ci-fast ended as {latest['conclusion']}, inspect the run and fix it"
            return "stuck"
        if (not latest or [latest["id"], latest["run_attempt"]] != attempt
                or latest["status"] != "completed" or latest.get("busy")
                or latest["repeats"] >= MAX_RERUNS):
            e["note"] = "the head or check changed, check the review and run the command again"
            return "waiting"
        entry = load(entry_path(e["pr"]))
        if not entry or entry["sha"] != e["sha"] or entry.get("requested") == attempt:
            e["note"] = "the queue entry changed, check the current head"
            return "stuck"
        self.gh.rerun(run["id"])
        e["requested"] = attempt
        e["reruns"] += 1
        e["hold_from"] = self.at.isoformat()
        e["note"] = "main changed one of its crates, so ci-fast was started again"
        return "waiting"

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
            e["note"] = f"ci-fast ended as {run['conclusion']}, inspect the run and fix it"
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
        blocked = docs_check(self.gh.docs_runs(sha), pull, e["fixes_main"] == "1", e.get("side_check_ok", ""))
        if blocked:
            code, e["note"] = blocked
            return "waiting" if code == RUNNING else "stuck"
        code, e["note"] = self.gh.land(e)
        if code == 0:
            return "merged"
        if code == STALE:
            return self.repeat(e, run)
        return "waiting" if code in (RUNNING, WAITS) else "stuck"

    def drain(self) -> None:
        seen, holders = set(), []
        while True:
            # Pick up arrivals during this drain, without polling an unfinished check.
            entries = [e for e in read_queue() if (e["pr"], e["sha"]) not in seen]
            if not entries:
                return
            seen.update((e["pr"], e["sha"]) for e in entries)
            self.batch(entries, holders)

    def batch(self, entries: list[dict], holders: list[dict]) -> None:
        self.gh.fetch([e["pr"] for e in entries])
        refresh = False
        for e in entries:
            before = dict(e)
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
                if load(entry_path(e["pr"])) == before:
                    drop(e)
                if state == "gone":
                    self.say.append(f"#{e['pr']} left the queue: {e['note']}")
                continue
            if (state == "waiting" and e["pr"] in self.reserved
                    and self.at - dt.datetime.fromisoformat(e["hold_from"]) <= HOLD):
                holders.append(e)
            e["state"] = state
            if e != before and load(entry_path(e["pr"])) == before:
                save(e)
            self.say.append(describe(e))


def main(argv: list[str]) -> int:
    QUEUE.mkdir(exist_ok=True)
    gh = GitHub()
    if argv == ["list"]:
        for e in read_queue():
            print(describe(e))
        return 0
    if argv[:1] == ["leave"] and len(argv) == 2:
        drop({"pr": int(argv[1])})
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

    queue = Queue(gh, now())
    with (QUEUE / ".drain").open("a") as lock:
        try:
            fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
        except BlockingIOError:
            print("Another thread is draining the queue. Run the same command again shortly.")
            for e in read_queue():
                print(describe(e))
            return 1
        queue.drain()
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
