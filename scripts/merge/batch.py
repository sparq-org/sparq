"""Pull requests that are tested together, so that a long chain of them needs few checks.

The queue takes pull requests that each passed ci-fast alone, puts them on top of main with one
commit for each, and pushes that to a branch of its own. The push starts ci-fast and
docs-quality once for all of them:

  main ─ #1 ─ #2 ─ #3
     └────────────── M     a merge commit, because both checks read what M brings to main

When both pass, each of them merges by itself with its usual squash and all the usual checks.
Only the question whether its green run is too old has another answer: main must have exactly
what was tested before it, in every crate and script that it changes.

When a check fails, the same pull requests are tested again in batches of half the size, down to
one, which repeats its own check. A second and a third batch start from the end of the one
before, as if that had merged already. If it does not, the comparison with main fails and they
are tested again.
"""
from __future__ import annotations

import datetime as dt
import json
import re
import time
from typing import NamedTuple

from merge_queue import (
    DOCS,
    ERRORS,
    FAST,
    MAIN_HOLD,
    REPO,
    RUNNING,
    SHA,
    WAITS,
    crates,
    now,
    order,
    read_queue,
    tooling,
)

BRANCH = "claude/merge-batch-"
STORE = "batches.json"
SIZE, SLOTS = 10, 3
# A push that started no check by then never will, and no check takes this long.
STARTS, ENDS = dt.timedelta(minutes=20), dt.timedelta(hours=3)
# What decides which checks run is tested alone.
ALONE = {".github/workflows/ci-fast.yml", "scripts/ci_fast_scope.py", "scripts/ci_select.py"}


def reads(files: list[str]) -> set[str]:
    """Where a change of main makes the green run of this pull request too old."""
    return crates(files) | tooling(files)


def checks(gh, head: str) -> dict[str, dict | None]:
    """The newest run of both checks on a batch."""
    found = {}
    for check in (FAST, DOCS):
        runs = list(gh.pages(f"actions/workflows/{check}.yml/runs?head_sha={head}&event=push",
                             "workflow_runs"))
        for run in runs:
            if (run["head_sha"] != head or run["event"] != "push"
                    or not run["head_branch"].startswith(BRANCH)
                    or run["head_repository"]["full_name"] != REPO.removeprefix("repos/")):
                raise ValueError(f"cannot verify {check} on a batch")
        found[check] = max(runs, key=lambda r: (r["run_number"], r["run_attempt"]), default=None)
    return found


def verdict(found: dict[str, dict | None]) -> tuple[str, str]:
    """(passed, running, missing or failed; which check)."""
    ends = {name: "missing" if run is None else
            run["conclusion"] if run["status"] == "completed" else "running"
            for name, run in found.items()}
    for name, end in ends.items():
        if end not in ("success", "running", "missing"):
            return "failed", f"{name} ended as {end}"
    for state in ("missing", "running"):
        if name := next((n for n, end in ends.items() if end == state), ""):
            return state, name
    return "passed", ""


def steps(gh, head: str) -> list[list[str]]:
    """[commit, the one before it, title] for each pull request of the batch `head`."""
    base, last = gh.parents(head)
    if gh.tree(head) != gh.tree(last):
        raise ValueError("the batch tested something else than its pull requests")
    return [row.split(" ", 2) for row in gh.output(
        "log", "--first-parent", "--format=%H %P %s", f"{base}..{last}").splitlines()]


def between(gh, old: str, new: str) -> list[str]:
    """The files that differ, with both names of a rename."""
    names = gh.output("diff", "--name-only", "--no-renames", "-z", old, new, "--")
    return [name for name in names.split("\0") if name]


def tested(gh, main: str, pr: int, sha: str, files: list[str], head: str) -> bool:
    """Did the batch `head` that the queue names test this pull request with what main has now?
    The answer rests on Git and on the runs, not on what the queue stored."""
    if not head:
        return False
    if not SHA.fullmatch(head):
        raise ValueError("BATCH must be a full commit")
    (commit, before), = [(c, parent) for c, parent, title in steps(gh, head)
                         if title == f"#{pr} {sha}"]
    again = gh.merge(before, sha)
    if again is None or gh.tree(again) != gh.tree(commit):
        raise ValueError(f"the batch did not test #{pr} at the reviewed head")
    if verdict(checks(gh, head))[0] != "passed":
        return False
    return not reads(files) & reads(between(gh, before, main))


class Member(NamedTuple):
    entry: dict
    commit: str


class Batches:
    def __init__(self, queue) -> None:
        self.queue, self.gh = queue, queue.gh
        self.live: list[dict] = []
        #: Which batch tests a pull request now, for this head.
        self.testing: dict[tuple[int, str], dict] = {}
        #: Why one that passed cannot merge yet.
        self.why: dict[str, str] = {}
        self.trouble = False

    # ---- What the last drain started ----

    def settle(self) -> list[dict]:
        """Merge what passed and split what failed. Returns the entries that are being tested."""
        queue = self.queue
        state = queue.look()  # Without it the drain ends, and forgets nothing.
        try:
            stored = [b for b in json.loads(state.get(STORE, "[]"))
                      if queue.at - dt.datetime.fromisoformat(b["at"]) < ENDS]
        except ERRORS as error:
            print(f"The stored batches cannot be read and are forgotten: {error}")
            stored = []
        entries = {(e["pr"], e["sha"]): e for e in read_queue(queue.known)}
        try:
            if stored:
                self.live = self.each(stored, entries)
        except ERRORS as error:
            print(f"Cannot look at the batches, the next drain tries again: {error} "
                  f"{getattr(error, 'stderr', '') or ''}"[:300])
            self.live, self.trouble = stored, True
        queue.write()  # The pass over the queue reads the entries again.
        self.save()
        self.testing = {(m["pr"], m["sha"]): b for b in self.live for m in b["members"]}
        for b in self.live:
            try:
                files = self.files(b)
            except ERRORS as error:
                # Then others in these crates may merge first. The last step notices it.
                print(f"Cannot read what batch {b['slot']} changes: {error}")
                files = {}
            for m in b["members"]:
                queue.reserve(m["pr"], m["sha"], files.get(m["pr"], []))
        return [entries[key] for key in self.testing if key in entries]

    def files(self, b: dict) -> dict[int, list[str]]:
        """What each pull request of a batch changes. Its own head can be gone after a force-push,
        so this is read from the batch."""
        found = {}
        for commit, before, title in steps(self.gh, b["head"]):
            found[int(title.split()[0].removeprefix("#"))] = between(self.gh, before, commit)
        return found

    def each(self, stored: list[dict], entries: dict) -> list[dict]:
        """The ones that the next drain has to look at again."""
        self.gh.fetch([m["pr"] for b in stored for m in b["members"]],
                      [f"{BRANCH}{b['slot']}" for b in stored])
        live = []
        waiting: set[str] = set()  # What the batches before it still test,
        broken: set[str] = set()  # or did not bring to main after all.
        for b in stored:
            files = self.files(b)
            changes = [reads(files[m["pr"]]) for m in b["members"]]
            mine = set().union(*changes)
            state, why = self.state(b)
            if mine & broken:
                print(f"Batch {b['slot']} started from one that did not merge, so its pull requests "
                      "are tested again.")
                broken |= mine
            elif state in ("failed", "lost"):
                # Smaller batches would not start either.
                size = 1 if state == "lost" else max(1, len(b["members"]) // 2)
                self.split(b, why, size, entries)
                broken |= mine
            elif state == "running" or mine & waiting or not self.land(b, changes, entries, broken):
                live.append(b)
                waiting |= mine
        return live

    def state(self, b: dict) -> tuple[str, str]:
        state, why = verdict(checks(self.gh, b["head"]))
        age = self.queue.at - dt.datetime.fromisoformat(b["at"])
        if state == "missing":
            return ("lost", f"{why} did not start") if age > STARTS else ("running", "")
        return state, why

    def split(self, b: dict, why: str, size: int, entries: dict) -> None:
        numbers = " ".join(f"#{m['pr']}" for m in b["members"])
        print(f"The batch {numbers} failed: {why}. {self.link(b)}")
        for m in b["members"]:
            if e := entries.get((m["pr"], m["sha"])):
                before = dict(e)
                e["together"] = min(size, e.get("together", size))
                self.queue.note(before, e)

    def land(self, b: dict, changes: list[set[str]], entries: dict, broken: set[str]) -> bool:
        """Merge them one by one. False when the rest has to wait for the next drain."""
        queue = self.queue
        for m, mine in zip(b["members"], changes, strict=True):
            pr = m["pr"]
            e = entries.get((pr, m["sha"]))
            if e is None:
                pull = self.gh.pull(pr)
                if not (pull["merged"] is True and pull["head"]["sha"] == m["sha"]):
                    broken |= mine
                continue
            if mine & broken:
                broken |= mine
                continue
            if time.monotonic() > queue.end:
                return False
            queue.lease.keep()
            before = dict(e)
            for wait in (5, 10, 15, 0):
                code, note = self.gh.land(e, b["head"])
                if code != RUNNING or not wait:
                    break
                time.sleep(wait)  # GitHub needs a moment after each merge to look at the next.
            if code in (RUNNING, WAITS):
                self.why[b["head"]] = note
                return False
            if code:
                broken |= mine  # The usual way tells its thread what is wrong.
                continue
            e["note"] = note
            queue.record(before, e, "merged", [])
            self.gh.fetch([])
        return True

    # ---- What to test next ----

    def plan(self, holders: list[dict]) -> None:
        """Start the next batches from everything that waits for a new check of its own."""
        queue = self.queue
        if self.trouble:
            return
        todo = sorted(queue.old.values(), key=lambda pair: order(pair[0]))
        base = self.end() if todo else None
        free = [n for n in range(1, SLOTS + 1) if n not in {b["slot"] for b in self.live}]
        while todo:
            queue.lease.keep()
            if queue.look().get(MAIN_HOLD, "").strip():
                return  # It can begin at any time.
            if base and not free:
                for e, again in todo:
                    if again and self.limit(e) > 1:
                        before = dict(e)
                        e["note"] = re.sub(r"\. Test with .*", ", so the next batch tests it.", e["note"])
                        queue.tell(before, e, "waiting")
                todo = [pair for pair in todo if self.limit(pair[0]) == 1]
            group = self.group(base or self.gh.main, [e for e, _ in todo], holders)
            taken = {m.entry["pr"] for m in group}
            chosen, todo = ([p for p in todo if p[0]["pr"] in taken],
                            [p for p in todo if p[0]["pr"] not in taken])
            if len(group) > 1 and base and free:
                try:
                    base = self.start(free.pop(0), base, group)
                    continue
                except ERRORS as error:
                    # Everybody then repeats a check of their own, as if there were no batches.
                    print(f"Cannot start a batch: {error}")
                    base = None
            for e, again in chosen:
                if not again:
                    continue
                before, state = dict(e), "waiting"
                try:
                    state = queue.repeat(e, *again)
                except ERRORS as error:
                    e["note"] = f"could not check it, try again: {error}"[:300]
                queue.record(before, e, state, holders)
            if not group:
                break

    def end(self) -> str | None:
        """What the next batch starts from: main, with the batches that are being tested."""
        if not self.live:
            return self.gh.main
        return self.gh.merge(self.gh.parents(self.live[-1]["head"])[1], self.gh.main)

    def limit(self, e: dict) -> int:
        """With how many others may it be tested?"""
        return 1 if ALONE & set(self.queue.files[e["pr"], e["sha"]]) else e.get("together", SIZE)

    def group(self, base: str, entries: list[dict], holders: list[dict]) -> list[Member]:
        """The next ones in the order of the queue that fit together and wait for nobody else."""
        queue, size, after = self.queue, SIZE, base
        group: list[Member] = []
        past = {pr for pr, _ in self.testing}  # Merged by then, or in conflict with one that is.
        for e in entries:
            limit = min(size, self.limit(e))
            if len(group) >= limit or not reads(queue.files[e["pr"], e["sha"]]):
                continue  # Without a crate or a script, its green run stays good.
            before = [h for h in holders if h["pr"] not in past and order(h) < order(e)]
            if (any(queue.reserved[e["pr"]] & queue.reserved[h["pr"]] for h in before)
                    or any(queue.in_the_way(e, queue.after[e["pr"]], h) for h in before)):
                continue
            commit = self.gh.merge(after, e["sha"], f"#{e['pr']} {e['sha']}")
            if commit is None:
                past.add(e["pr"])
                continue
            if queue.unready(e):
                continue
            size = limit
            group.append(Member(e, commit))
            past.add(e["pr"])
            after = commit
        return group

    def start(self, slot: int, base: str, group: list[Member]) -> str:
        """Push one batch and note it. Returns its end, for the next one."""
        last = group[-1].commit
        numbers = " ".join(f"#{m.entry['pr']}" for m in group)
        head = self.gh.commit(self.gh.tree(last), f"Test {numbers} together", base, last)
        self.gh.push(head, f"{BRANCH}{slot}")
        b = {"slot": slot, "head": head, "at": now().isoformat(),
             "members": [{"pr": m.entry["pr"], "sha": m.entry["sha"]} for m in group]}
        self.live.append(b)
        self.save()
        print(f"Testing {numbers} together: {self.link(b)}", flush=True)
        for m in group:
            self.testing[m.entry["pr"], m.entry["sha"]] = b
            before = dict(m.entry)
            m.entry["note"], m.entry["hold_from"] = self.note(b, m.entry["pr"]), b["at"]
            self.queue.tell(before, m.entry, "waiting")
        return last

    def note(self, b: dict, pr: int) -> str:
        others = " ".join(f"#{m['pr']}" for m in b["members"] if m["pr"] != pr)
        if why := self.why.get(b["head"]):
            return f"passed together with {others}, but it has to wait: {why}"
        return f"is tested together with {others}: {self.link(b)}"

    @staticmethod
    def link(b: dict) -> str:
        return ("https://github.com/sparq-org/sparq/actions/workflows/ci-fast.yml"
                f"?query=branch%3A{BRANCH.replace('/', '%2F')}{b['slot']}")

    def save(self) -> None:
        text = json.dumps(self.live, indent=1) + "\n" if self.live else None
        self.queue.change(lambda files: {STORE: text})
