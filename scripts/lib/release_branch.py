"""Prove the contents and origin of a release proposal without executing its code.

A refresh replaces the single commit on release-plz-main. The previous head is
recorded in the replacement, so a review of a superseded commit can be checked
all the way back to that exact SHA. A name on an immutable Actions artifact binds
the tree (including the exported guest pin) and predecessor to a main-only build.
"""

from __future__ import annotations

import os
import re
import subprocess
import tempfile
from dataclasses import dataclass
from datetime import datetime, timezone
from pathlib import Path, PurePosixPath

from ci_exact_evaluator_paths import relevant_path
from release_prepare import NoChanges, Plan, git, prepare, semver

from lib.release_files import DELTA, PIN, checked_pin

BRANCH = "release-plz-main"
APP = "sparq-orchestrator[bot]"
EMAIL = f"305236749+{APP}@users.noreply.github.com"
SHA = re.compile(r"[0-9a-f]{40}")
ALLOWED_NAMES = {
    "Cargo.toml",
    "Cargo.lock",
    "package.json",
    "package-lock.json",
    "pyproject.toml",
    "tauri.conf.json",
}
ALLOWED_FILES = {"CHANGELOG.md", "README.md", "docs/release.md", DELTA, PIN}


class Foreign(ValueError):
    """A known difference from a train commit, distinct from a failed read."""


def allowed(path: str) -> bool:
    p = PurePosixPath(path)
    return (
        p.as_posix() == path
        and not p.is_absolute()
        and ".." not in p.parts
        and ".github" not in p.parts
        and ".git" not in p.parts
        and "\\" not in path
        and (p.name in ALLOWED_NAMES or path in ALLOWED_FILES)
    )


def refresh_input(path: str) -> bool:
    """Changes on main that invalidate a prepared version even without a release commit."""
    p = PurePosixPath(path)
    return (
        (relevant_path(path) and p.suffix.lower() != ".md")
        or path in {"CHANGELOG.md", DELTA, PIN}
        or p.name in ALLOWED_NAMES
        or p.name.endswith(".lock")
        or p.name in {"npm-shrinkwrap.json", "pnpm-lock.yaml", "release-plz.toml", "Nargo.toml"}
        or path
        in {
            "scripts/release_prepare.py",
            "scripts/release_content.py",
            "scripts/lib/release_files.py",
            "scripts/lib/release_cargo.py",
        }
    )


def ancestor(repo, older, newer):
    if not SHA.fullmatch(older) or not SHA.fullmatch(newer):
        return False
    status = subprocess.run(
        ["git", "-C", str(repo), "merge-base", "--is-ancestor", older, newer], check=False
    )
    if status.returncode not in (0, 1):
        status.check_returncode()
    return status.returncode == 0


def title(version):
    return f"chore(release): prepare v{version}"


@dataclass(frozen=True)
class Generation:
    base: str
    version: str
    stamp: int
    run: int
    attempt: int
    previous: str = ""

    @property
    def when(self):
        return datetime.fromtimestamp(self.stamp, timezone.utc)

    def message(self):
        return (
            f"{title(self.version)}\n\nRelease-Train: {self.run}/{self.attempt}\n"
            f"Previous-Head: {self.previous or 'none'}"
        )

    def artifact(self, tree):
        return f"release-patch-{self.attempt}-{self.stamp}-{self.base}-{self.previous or 'none'}-{tree}"


def generation(repo: Path, head: str) -> Generation:
    if not SHA.fullmatch(head):
        raise ValueError("invalid head SHA")
    metadata = git(repo, "show", "-s", "--format=%P%x00%an%x00%ae%x00%cn%x00%ce%x00%at%x00%ct%x00%B", head)
    base, author, email, committer, contact, created, stamp, message = metadata.split("\0")
    if (
        not SHA.fullmatch(base)
        or (author, email, committer, contact) != (APP, EMAIL, APP, EMAIL)
        or stamp != created
    ):
        raise Foreign(f"{head}: foreign commit author, committer or parents")
    match = re.fullmatch(
        r"chore\(release\): prepare v([0-9.]+)\n\nRelease-Train: ([1-9][0-9]*)/"
        r"([1-9][0-9]*)\nPrevious-Head: (none|[0-9a-f]{40})",
        message,
    )
    if not match:
        raise Foreign(f"{head}: missing train commit metadata")
    semver(match[1])
    info = Generation(
        base, match[1], int(stamp), int(match[2]), int(match[3]), "" if match[4] == "none" else match[4]
    )
    identity = f"{APP} <{EMAIL}> {stamp} +0000"
    tree = git(repo, "rev-parse", head + "^{tree}")
    expected = (
        f"tree {tree}\nparent {base}\nauthor {identity}\ncommitter {identity}\n\n{info.message()}\n"
    ).encode()
    if subprocess.check_output(["git", "-C", str(repo), "cat-file", "commit", head]) != expected:
        raise Foreign(f"{head}: unexpected commit metadata")
    return info


def tree_changes(repo, base, tree):
    raw = git(
        repo,
        "diff-tree",
        "-r",
        "--no-commit-id",
        "--no-renames",
        "--raw",
        "--no-abbrev",
        "-z",
        base,
        tree,
        "--",
    ).split("\0")
    result = {}
    for meta, path in zip(raw[::2], raw[1::2]):
        if not allowed(path) or not re.fullmatch(r":100644 100644 [0-9a-f]{40} [0-9a-f]{40} M", meta):
            raise Foreign(f"refusing path or mode outside the release allow list: {path!r}")
        result[path] = meta.split()[3]
    return result


def verify_tree(repo: Path, plan: Plan, tree: str):
    """Constrain *all* differences, including file modes, then compare every byte."""
    actual = tree_changes(repo, plan.base, tree)
    expected = set(plan.files) | {PIN}
    if actual.keys() != expected:
        raise Foreign(f"wrong release file set: {sorted(actual.keys() ^ expected)}")
    pin = subprocess.check_output(["git", "-C", str(repo), "cat-file", "blob", actual[PIN]])
    try:
        canonical = checked_pin(pin)
    except ValueError as error:
        raise Foreign(f"invalid {PIN}") from error
    if canonical != pin:
        raise Foreign(f"noncanonical {PIN}")
    for name, data in plan.files.items():
        blob = subprocess.check_output(["git", "-C", str(repo), "cat-file", "blob", actual[name]])
        if blob != data:
            raise Foreign(f"{name}: branch differs from regenerated release")


def current(repo: Path, head: str, original: Plan, main: str, latest: Plan | None = None) -> bool:
    """Can this verified single commit land unchanged on main?

    Used identically for the commit about to be pushed and for an open PR.
    A clean merge alone would miss a changed dependency or changelog input.
    """
    if original.base == main:
        return True
    if not ancestor(repo, original.base, main):
        return False
    paths = git(repo, "diff", "--no-renames", "--name-only", "-z", original.base, main, "--")
    if any(refresh_input(path) for path in paths.split("\0") if path):
        return False
    try:
        if latest is None or latest.day != original.day or latest.version != original.version:
            latest = prepare(repo, main, original.version, original.day)
    except NoChanges:
        return False
    if (
        latest.current != original.current
        or latest.tag != original.tag
        or latest.changes != original.changes
        or not latest.fingerprints
        or not all(latest.fingerprints.values())
        or latest.fingerprints != original.fingerprints
    ):
        return False

    # Compare the entire predicted squash delta to regeneration on newer main,
    # including modes, and retain the exact artifact-bound guest pin.
    result = subprocess.run(
        ["git", "-C", str(repo), "merge-tree", "--write-tree", main, head],
        stdout=subprocess.PIPE,
        text=True,
        check=False,
    )
    if result.returncode == 1:  # merge conflict
        return False
    result.check_returncode()
    tree = result.stdout.strip()
    if not SHA.fullmatch(tree):
        raise ValueError("cannot identify prospective merge tree")
    try:
        verify_tree(repo, latest, tree)
    except Foreign:
        return False
    return git(repo, "rev-parse", f"{tree}:{PIN}") == git(repo, "rev-parse", f"{head}:{PIN}")


def apply_patch(repo: Path, plan: Plan, patch: Path) -> str:
    """Apply only to a private index. No artifact bytes reach the checkout or a shell."""
    with tempfile.TemporaryDirectory(prefix="train-index-") as tmp:
        env = os.environ | {"GIT_INDEX_FILE": str(Path(tmp) / "index")}

        def index(*args):
            return subprocess.check_output(["git", "-C", str(repo), *args], env=env)

        index("read-tree", plan.base)
        index("apply", "--cached", "--whitespace=nowarn", "--", str(patch.resolve()))
        tree = index("write-tree").decode().strip()
        verify_tree(repo, plan, tree)
        return tree


def patch_for_build(repo: Path, info: Generation, patch: Path) -> str:
    if git(repo, "rev-parse", "HEAD") != info.base:
        raise ValueError("build checkout differs from the decision")
    plan = prepare(repo, info.base, info.version, info.when.date())
    data = subprocess.check_output(
        [
            "git",
            "-C",
            str(repo),
            "diff",
            "--binary",
            "--full-index",
            "--no-renames",
            "--no-ext-diff",
            info.base,
            "--",
        ]
    )
    patch.write_bytes(data)
    return info.artifact(apply_patch(repo, plan, patch))


def create_commit(repo: Path, info: Generation, tree: str) -> str:
    identity = {
        f"GIT_{role}_{key}": value
        for role in ("AUTHOR", "COMMITTER")
        for key, value in (("NAME", APP), ("EMAIL", EMAIL), ("DATE", f"@{info.stamp} +0000"))
    }
    return subprocess.check_output(
        ["git", "-C", str(repo), "commit-tree", tree, "-p", info.base, "-m", info.message()],
        env=os.environ | identity,
        text=True,
    ).strip()


def push(repo: Path, commit: str, previous: str):
    ref = f"refs/heads/{BRANCH}"
    if not SHA.fullmatch(commit) or (previous and not SHA.fullmatch(previous)):
        raise ValueError("invalid branch lease")
    # gh uses the installation token in the environment. Never place it in a
    # command line, remote URL or a persistent git credential store.
    subprocess.run(
        [
            "git",
            "-C",
            str(repo),
            "-c",
            "credential.helper=!gh auth git-credential",
            "push",
            f"--force-with-lease={ref}:{previous}",
            "origin",
            f"{commit}:{ref}",
        ],
        check=True,
    )
