"""What all projects that merge into sparq share: the entries, one lease and a hold.

It is a small branch without workflows, so a push starts no checks. Each change is one
commit on top of the state it was made from. GitHub refuses a push that is not, and the
change is then made again from the new state, so no update is lost.
"""
from __future__ import annotations

import datetime as dt
import json
import os
import random
import re
import secrets
import subprocess
import sys
import time

BRANCH = "refs/heads/claude/merge-queue-state"
LEASE, HOLD = "lease.json", "hold.txt"
# A session that dies keeps the others out for no longer than this.
LENGTH = dt.timedelta(minutes=10)
# Enough for the last read of main and the squash.
SPARE = dt.timedelta(minutes=3)
TRIES = 8
ORIGIN = re.compile(r"(?:https://|ssh://git@|git@)github\.com[:/]sparq-org/sparq(?:\.git)?/?")
README = ("The shared state of the merge queue. scripts/merge/ on main reads and writes it.\n"
          "Do not delete, rebase or edit this branch.\n")


def now() -> dt.datetime:
    return dt.datetime.now(dt.timezone.utc)


class Busy(Exception):
    """Somebody else holds the lease."""


class State:
    #: Seconds for one Git command.
    timeout = 120

    def __init__(self) -> None:
        self.dir = os.environ.get("SPARQ_CLONE", ".")

    def run(self, *args: str, text: str | None = None) -> subprocess.CompletedProcess:
        return subprocess.run(["git", "-C", self.dir, *args], input=text, capture_output=True,
                              text=True, timeout=self.timeout, check=False)

    def git(self, *args: str, text: str | None = None) -> str:
        result = self.run(*args, text=text)
        if result.returncode:
            raise RuntimeError(f"git {args[0]}: {result.stderr.strip()}")
        return result.stdout

    def check_origin(self) -> None:
        if not ORIGIN.fullmatch(self.git("config", "--get", "remote.origin.url").strip()):
            raise RuntimeError("run inside a clone of sparq-org/sparq or set SPARQ_CLONE to one")

    def look(self) -> tuple[str, dict[str, str]]:
        """The newest state on GitHub and its {name: blob}. Nothing before the first change."""
        self.check_origin()
        found = self.git("ls-remote", "origin", BRANCH).split()
        if not found:
            return "", {}
        rows = self.run("ls-tree", found[0])
        if rows.returncode:
            fetch = self.run("fetch", "-q", "--no-tags", "--no-write-fetch-head", "origin",
                             f"+{BRANCH}:refs/merge-queue/state")
            rows = self.run("ls-tree", found[0])
            if rows.returncode:
                raise RuntimeError(f"cannot read the shared queue state: {fetch.stderr.strip()}")
        return found[0], {name: about.split()[2] for about, name in
                          (row.split("\t", 1) for row in rows.stdout.splitlines())}

    def files(self, blobs: dict[str, str]) -> dict[str, str]:
        text = self.git("cat-file", "--batch", text="".join(f"{b}\n" for b in blobs.values())).encode()
        files = {}
        for name in blobs:
            about, _, text = text.partition(b"\n")
            size = int(about.split()[2])
            files[name], text = text[:size].decode(), text[size + 1:]
        return files

    def read(self) -> dict[str, str]:
        return self.files(self.look()[1])

    def change(self, edit) -> None:
        """edit gets all files and returns {name: new text, or None to delete}."""
        for attempt in range(TRIES):
            tip, blobs = self.look()
            files = self.files(blobs)
            new = {k: v for k, v in edit(files).items() if files.get(k) != v}
            if not new:
                return
            for name, text in ({} if tip else {"README.md": README}).items() | new.items():
                blobs.pop(name, None)
                if text is not None:
                    blobs[name] = self.git("hash-object", "-w", "--stdin", text=text).strip()
            tree = self.git("mktree", text="".join(
                f"100644 blob {blob}\t{name}\n" for name, blob in blobs.items())).strip()
            commit = self.git("-c", "user.name=queue", "-c", "user.email=queue@invalid", "commit-tree",
                              tree, *(["-p", tip] if tip else []), "-m", " ".join(sorted(new))).strip()
            # The lease on the ref only matters for the first commit, which has no parent.
            push = self.run("push", "-q", "--no-verify", f"--force-with-lease={BRANCH}:{tip}",
                            "origin", f"{commit}:{BRANCH}")
            if not push.returncode:
                return
            # A lost answer can hide a push that worked. An unchanged state means a refusal.
            after = self.look()[0]
            if after == commit:
                return
            if after == tip and attempt:
                raise RuntimeError(f"cannot change the shared queue state: {push.stderr.strip()}")
            time.sleep(random.uniform(0, 1 + attempt))
        raise RuntimeError("the shared queue state changes too often, try again")


class Lease:
    """Only its holder may merge. It ends by itself when the holder dies."""

    def __init__(self, state, token: str = "") -> None:
        self.state, self.token, self.until = state, token or secrets.token_hex(16), None

    def take(self) -> None:
        """Take or extend it, or raise Busy."""
        until = now() + LENGTH

        def edit(files: dict) -> dict:
            held = json.loads(files.get(LEASE, "null"))
            if held and held["token"] != self.token:
                end = dt.datetime.fromisoformat(held["until"])
                if end > now():
                    raise Busy(f"until {end:%H:%M:%S} UTC at the latest")
            return {LEASE: json.dumps({"token": self.token, "until": until.isoformat()}) + "\n"}

        self.state.change(edit)
        self.until = until

    def keep(self) -> None:
        """Leave enough for all checks of one pull request."""
        if self.until is None or self.until - now() < 2 * SPARE:
            self.take()

    def confirm(self, files: dict) -> None:
        """The last look before the squash. A clock that is wrong can have taken it from us."""
        held = json.loads(files.get(LEASE, "null"))
        if (not held or held["token"] != self.token
                or dt.datetime.fromisoformat(held["until"]) - now() < SPARE):
            raise Busy("the lease ended during the final checks")

    def release(self) -> None:
        """Never fails, because that would hide what the holder did."""
        def edit(files: dict) -> dict:
            held = json.loads(files.get(LEASE, "null"))
            return {LEASE: None} if held and held["token"] == self.token else {}

        try:
            self.state.change(edit)
        except (OSError, ValueError, KeyError, TypeError, RuntimeError, subprocess.SubprocessError) as error:
            print(f"The lease of the merge queue ends by itself in a few minutes: {error}", file=sys.stderr)
