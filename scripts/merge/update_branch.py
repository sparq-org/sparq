#!/usr/bin/env python3
"""Merge main into the branch of a pull request, without the conflicts that need no decision.

    python3 <checkout of main>/scripts/merge/update_branch.py [<checkout of the branch>]

Run it when the queue says that a pull request conflicts with main. Two kinds of conflict come
from the way things merge here, not from the changes, and this command takes them away:

- The branch starts from another pull request, which has since merged. Its squash is one new
  commit, so Git takes the same change for two different ones. During this merge, the squash
  counts as a merge of what the branch has of that pull request.
- The branch adds an entry to CHANGELOG.md. The entry moves to a file of its own in changelog/,
  where it can't conflict again.

If nothing else is left, the merge is committed. Otherwise the usual conflict markers are in the
files: resolve them, `git add` the files and `git commit`. The command never pushes.
"""
from __future__ import annotations

import argparse
import difflib
import os
import re
import subprocess
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent.parent))
from release_prepare import FOLDER, entries

LOG = "CHANGELOG.md"
#: Where Git finds the replaced squashes. Only this process looks there.
GRAFTS = "refs/update-branch/"


class Checkout:
    def __init__(self, path: Path) -> None:
        self.dir = Path(self.git("rev-parse", "--show-toplevel", at=path).strip())
        self.env = {**os.environ, "GIT_REPLACE_REF_BASE": GRAFTS}

    def run(self, *args: str, at: Path | None = None, **more) -> subprocess.CompletedProcess:
        return subprocess.run(["git", "-C", str(at or self.dir), *args], capture_output=True, text=True,
                              check=False, **more)

    def git(self, *args: str, **more) -> str:
        done = self.run(*args, **more)
        if done.returncode:
            raise RuntimeError(f"git {args[0]}: {done.stderr.strip()}")
        return done.stdout

    def show(self, rev: str, path: str) -> str:
        """The text of a file, empty if that commit does not have it."""
        return self.run("show", f"{rev}:{path}").stdout

    def ancestor(self, old: str, new: str) -> bool:
        return self.run("merge-base", "--is-ancestor", old, new).returncode == 0


def entry_texts(text: str) -> list[tuple[str, str]]:
    return [(heading, entry) for heading, entry, _, _ in entries(text.splitlines()) if entry]


def grafts(repo: Checkout, main: str, base: str) -> list[tuple[str, str]]:
    """(squash, what the branch has of its pull request), for the ones that it was built on."""
    squashes = {}
    for row in repo.git("log", "--first-parent", "--format=%H %s", f"{base}..{main}").splitlines():
        commit, _, title = row.partition(" ")
        if number := re.search(r"\(#(\d+)\)$", title):
            squashes[number[1]] = commit
    # The number at the end of a title can also be an issue, which has no head.
    heads = {number: head for head, number in re.findall(
        r"^(\w+)\trefs/pull/(\d+)/head$", repo.git("ls-remote", "origin", "refs/pull/*/head"), re.MULTILINE)
        if number in squashes}
    known = repo.git("cat-file", "--batch-check", input="\n".join(heads.values())).splitlines()
    if missing := [line.split()[0] for line in known if line.endswith(" missing")]:
        repo.git("fetch", "-q", "--no-tags", "origin", *missing)
    parents = {}
    for row in repo.git("log", "--format=%H %P", "HEAD", *heads.values(), f"^{main}").splitlines():
        commit, *parents[commit] = row.split()

    def reach(start: str) -> set[str]:
        """The commits below this one that main does not have."""
        seen, todo = set(), [start]
        while todo:
            if (commit := todo.pop()) in parents and commit not in seen:
                seen.add(commit)
                todo += parents[commit]
        return seen

    mine = reach(repo.git("rev-parse", "HEAD").strip())
    return [(squashes[number], repo.git("merge-base", "HEAD", head).strip())
            for number, head in heads.items() if mine & reach(head)]


def merge(repo: Checkout, main: str, stacked: list[tuple[str, str]]) -> None:
    """Start the merge and leave it open. A conflict stays in the files."""
    try:
        for squash, shared in stacked:
            parents = repo.git("rev-parse", f"{squash}^@").split()
            repo.git("replace", "--graft", squash, *parents, shared, env=repo.env)
        done = repo.run("-c", "merge.conflictStyle=merge", "merge", "--no-commit", "--no-ff", main,
                        env=repo.env)
        if done.returncode and not unmerged(repo):
            raise RuntimeError(f"git merge: {done.stderr.strip() or done.stdout.strip()}")
    finally:
        for squash, _ in stacked:
            repo.run("replace", "-d", squash, env=repo.env)


def unmerged(repo: Checkout) -> list[str]:
    return [p for p in repo.git("diff", "--name-only", "--diff-filter=U", "-z").split("\0") if p]


def own_entries(repo: Checkout, base: str, head: str, main: str) -> list[tuple[str, str]] | None:
    """The changelog entries that only the branch has. None when it also changed other lines."""
    old = [entry for _, entry in entry_texts(repo.show(base, LOG))]
    ours = entry_texts(repo.show(head, LOG))
    theirs = [entry for _, entry in entry_texts(repo.show(main, LOG))]
    for name in repo.git("ls-tree", "-z", "--name-only", main, FOLDER).split("\0"):
        if name.endswith(".md"):
            theirs += [entry for _, entry in entry_texts(repo.show(main, name))]
    if [e for e in old if e not in {entry for _, entry in ours}]:
        return None
    new = [(heading, entry) for heading, entry in ours if entry not in old and entry not in theirs]
    landed = [entry for entry in theirs if entry not in old]
    # An entry of the pull request below, which this branch has changed since, is one for a person.
    if any(entry.startswith("## ") or difflib.get_close_matches(entry, landed, 1, 0.8) for _, entry in new):
        return None
    return new


def move_entries(repo: Checkout, main: str, new: list[tuple[str, str]], topic: str) -> str:
    """Main's changelog, and a file with the entries of this branch. Returns the file."""
    (repo.dir / LOG).write_text(repo.show(main, LOG))
    repo.git("add", "--", LOG)
    if not new:
        return ""
    name = f"{FOLDER}{re.sub(r'[^a-z0-9]+', '-', topic.lower().removeprefix('claude/')).strip('-')}.md"
    path = repo.dir / name
    path.parent.mkdir(exist_ok=True)
    # A link in the changelog starts from the root of the repository.
    new = [(heading or "### Changed", re.sub(r"\]\((?!\w+:|[#/.])", "](../", entry)) for heading, entry in new]
    sections = [f"{h}\n\n" + "\n".join(e for g, e in new if g == h) for h in dict.fromkeys(h for h, _ in new)]
    before = path.read_text() + "\n" if path.exists() else ""
    path.write_text(before + "\n\n".join(sections) + "\n")
    repo.git("add", "--", name)
    return name


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("checkout", nargs="?", type=Path, default=Path("."))
    args = parser.parse_args(argv)
    try:
        repo = Checkout(args.checkout)
        topic = repo.git("branch", "--show-current").strip()
        if topic in ("", "main"):
            raise RuntimeError("check out the branch of the pull request first")
        if repo.git("status", "--porcelain", "--untracked-files=no").strip():
            raise RuntimeError("the checkout has changes that are not committed")
        repo.git("fetch", "-q", "origin", "main")
        head, tip = repo.git("rev-parse", "HEAD", "FETCH_HEAD").split()
        base = repo.git("merge-base", head, tip).strip()
        stacked = grafts(repo, tip, base)
        for squash, _ in stacked:
            print("Built on a pull request that has merged: "
                  + repo.git("log", "-1", "--format=%s", squash).strip())
        merge(repo, tip, stacked)
        new = own_entries(repo, base, head, tip)
        if new is not None and repo.show(head, LOG) != repo.show(base, LOG):
            if name := move_entries(repo, tip, new, topic):
                print(f"The changelog entry is in {name} now.")
        if left := unmerged(repo):
            print("Resolve these, then `git add` them, `git commit` and push once:\n  " + "\n  ".join(left))
            return 1
        if repo.run("diff", "--cached", "--quiet").returncode or not repo.ancestor(tip, head):
            repo.git("commit", "-q", "-m", f"Merge main into {topic}")
            print("Merged. Look at `git show --stat -m HEAD`, run the tests of what it touches and push once.")
        else:
            print("Nothing to do.")
    except (OSError, RuntimeError) as error:
        print(f"update_branch: {error}", file=sys.stderr)
        return 2
    return 0


if __name__ == "__main__":
    sys.exit(main())
