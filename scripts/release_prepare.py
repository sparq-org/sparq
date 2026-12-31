#!/usr/bin/env python3
"""Prepare one version from the checked-out commit. No commits, registry or forge calls.

Run from the repository root. Exit 3 means there are no releasable changes.
The guest compiler is a separate step. Install its exported pin with --pin.
"""

from __future__ import annotations

import argparse
import difflib
import re
import subprocess
import sys
from dataclasses import dataclass
from datetime import date
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import release_content
from lib import release_files as files
from lib.release_files import git, snapshot

VERSION = re.compile(r"(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)")
HEADER = re.compile(r"([A-Za-z][\w-]*)(?:\(([^)]+)\))?(!)?:\s+(.+)")
NOTHING = 3
FOLDER = "changelog/"


class NoChanges(ValueError):
    """A valid range with nothing to release."""


def semver(version: str) -> tuple[int, int, int]:
    match = VERSION.fullmatch(version)
    if not match:
        raise ValueError(f"expected a final X.Y.Z version, got {version!r}")
    return tuple(map(int, match.groups()))


def last_tag(repo: Path, commit: str) -> str:
    tags = git(repo, "for-each-ref", "--format=%(refname:strip=2)", "refs/tags/v*").splitlines()
    matches = ["--match=" + tag for tag in tags if VERSION.fullmatch(tag[1:])]
    if not matches:
        raise ValueError("no ancestor vX.Y.Z tag found, check the full history and tags")
    # describe walks ancestors of this commit only. Avoid asking Git to
    # traverse history behind unrelated tags in a partially fetched clone.
    return git(repo, "describe", "--tags", "--abbrev=0", *matches, commit)


@dataclass(frozen=True)
class Change:
    kind: str
    scope: str
    subject: str
    pr: str
    breaking: bool
    public: bool


def classify(message: str, paths: list[str], inputs: files.Inputs) -> Change:
    header, _, body = message.partition("\n")
    match = HEADER.fullmatch(header)
    kind, scope, bang, subject = match.groups() if match else ("change", "", "", header)
    breaking = bool(bang or re.search(r"^BREAKING[ -]CHANGE:\s*\S", body, re.MULTILINE))
    public = any(
        path.startswith(tuple(d + "/" for d in inputs.published)) and not path.startswith(inputs.nested)
        for path in paths
    )
    pr = re.search(r"\s+\(#([0-9]+)\)\s*$", subject)
    return Change(
        kind, scope or "", subject[: pr.start()] if pr else subject, pr[1] if pr else "", breaking, public
    )


def changes_since(repo, tag, commit, inputs, changed_paths):
    # Separate messages with NUL. Paths are read separately with -z, so a
    # filename cannot become part of a subject or manufacture another commit.
    log = git(repo, "log", "--first-parent", "--format=%H%x00%B", "-z", f"{tag}..{commit}")
    parts = log.split("\0")
    for sha, message in zip(parts[::2], parts[1::2]):
        paths = git(repo, "diff", "--no-renames", "--name-only", "-z", sha + "^1", sha, "--")
        touched = changed_paths.intersection(paths.split("\0"))
        if touched:
            yield classify(message, sorted(touched), inputs)


def next_version(current: str, changes: list[Change], override: str | None = None) -> str:
    major, minor, patch = semver(current)
    if override is not None and semver(override) <= (major, minor, patch):
        raise ValueError(f"--version must be higher than {current}")
    if not changes:
        raise NoChanges("Nothing releasable since the last tag.")
    if override:
        return override
    if major and any(c.breaking for c in changes):
        return f"{major + 1}.0.0"
    if any(c.kind == "feat" if major else c.breaking and c.public for c in changes):
        return f"{major}.{minor + 1}.0"
    return f"{major}.{minor}.{patch + 1}"


def markdown(text):
    # Subjects and scopes come from contributors. Neutralize mentions,
    # HTML, links, GFM formatting and reference syntax, including raw URLs.
    text = re.sub(r"(?<![\w])@[a-zA-Z0-9][a-zA-Z0-9_-]*(?![\w/-])", "", text)
    return re.sub(r"([\\`*_{}\[\]()<>#+!|~&@:/.=-])", r"\\\1", " ".join(text.split()))


def bullet(change: Change):
    prefix = "**BREAKING** " if change.breaking else ""
    scope = f"({markdown(change.scope)})" if change.scope else ""
    pr = f" (#{change.pr})" if change.pr else ""
    return f"- {prefix}{markdown(change.kind)}{scope}: {markdown(change.subject)}{pr}"


def package_plan(text, previous, version, names, changed):
    """An offline plan. Publication records the actual outcome on the release."""
    earlier = {}
    for name, last in re.findall(r"^- `([@/\w.-]+)` — (?:ship|retain) v([0-9.]+)$", text, re.MULTILINE):
        earlier.setdefault(name, last)
    return {
        name: version if name in changed else earlier.get(name, previous[1:])
        for name in sorted(names)
        if name not in (release_content.CLI, release_content.DESKTOP) and not name.startswith("crate:")
    }


def section(text, version):
    """The span of one released version's body, or None."""
    head = re.search(rf"^## \[{re.escape(version)}\].*\n", text, re.MULTILINE)
    if not head:
        return None
    end = re.search(r"^(?:## \[|\[Unreleased\]:)", text[head.end() :], re.MULTILINE)
    return head.end(), head.end() + end.start() if end else len(text)


def entries(lines):
    """(subheading, text, first line, end) for each subheading, bullet and paragraph."""
    found, heading, after_blank = [], "", True
    for at, line in enumerate(lines):
        if not line.strip():
            after_blank = True
            continue
        if line.startswith("## "):
            heading = ""
        if line.startswith("### "):
            heading = line
            found.append((heading, "", at, at + 1))
        elif line.startswith("- ") or not found or not found[-1][1] or (after_blank and not line[0].isspace()):
            found.append((heading, line, at, at + 1))
        else:
            first = found[-1][2]
            found[-1] = (heading, "\n".join(lines[first : at + 1]), first, at + 1)
        after_blank = False
    return found


def reclaim_late_entries(text, tagged, released):
    """Move entries that landed under a version after its tag back to Unreleased.

    A pull request opened before a release adds its entry next to lines that the version
    commit has since put under the new version, and Git merges that without a conflict.
    Only new entries move. A corrected entry stays where it is.
    """
    now, then = section(text, released), section(tagged, released)
    if not now or not then:
        return text
    lines = text[slice(*now)].splitlines()
    old, new = entries(tagged[slice(*then)].splitlines()), entries(lines)
    late = []
    matcher = difflib.SequenceMatcher(None, [e[:2] for e in old], [e[:2] for e in new], autojunk=False)
    for op, a, b, c, d in matcher.get_opcodes():
        if op in ("insert", "replace") and d - c > b - a:
            before = [e[1] for e in old[a:b]]
            late += [e for e in new[c:d] if not (e[1] and difflib.get_close_matches(e[1], before, 1))]
    moved = [(heading, entry) for heading, entry, _, _ in late if entry]
    if not moved:
        return text
    dropped = {at for _, _, first, end in late for at in range(first, end)}
    body = "\n".join(line for at, line in enumerate(lines) if at not in dropped).strip("\n")
    body = re.sub(r"\n{3,}", "\n\n", body)
    return add_pending(f"{text[: now[0]]}\n{body}\n\n{text[now[1] :]}", moved)


def add_pending(text, new):
    """Put (subheading, entry) pairs under Unreleased."""
    if not new:
        return text
    start, stop = section(text, "Unreleased")
    pending = text[start:stop].strip("\n")
    for heading, entry in new:
        if heading and heading not in pending.splitlines():
            pending = f"{pending}\n\n{heading}\n\n{entry}".lstrip("\n")
            continue
        at = re.search(rf"^{re.escape(heading)}\n", pending, re.MULTILINE).end() if heading else 0
        following = re.search(r"^### ", pending[at:], re.MULTILINE)
        cut = at + following.start() if following else len(pending)
        rest = f"\n\n{pending[cut:]}" if following else ""
        pending = f"{pending[:cut].rstrip()}\n\n{entry}".lstrip("\n") + rest
    return f"{text[:start]}\n{pending}\n\n{text[stop:]}"


def own_files(repo, tag, commit):
    """The entries of changelog/<topic>.md files that the last version does not have.

    A file stays after its release. That it is in the tag says that it was released, so the
    version commit changes the same files as ever.
    """
    then, now = (
        set(git(repo, "ls-tree", "-z", "--name-only", rev, FOLDER).split("\0")) for rev in (tag, commit)
    )
    new = []
    for name in sorted(now - then):
        if name.endswith(".md") and name != FOLDER + "README.md":
            text = git(repo, "show", f"{commit}:{name}").replace("](../", "](")
            new += [(heading, entry) for heading, entry, _, _ in entries(text.splitlines()) if entry]
    return new


def changelog(text, previous, version, day, changes, packages=None):
    heading = "## [Unreleased]\n"
    if text.count(heading) != 1 or f"## [{version}]" in text:
        raise ValueError("CHANGELOG.md: missing or duplicate release heading")
    before, rest = text.split(heading)
    end = re.search(r"^(?:## \[|\[Unreleased\]:)", rest, re.MULTILINE)
    if not end:
        raise ValueError("CHANGELOG.md: missing end of Unreleased")
    hand, past = rest[: end.start()], rest[end.start() :]
    merged = "\n".join(bullet(c) for c in sorted(changes, key=lambda c: not c.breaking))
    entry = f"## [{version}] - {day.isoformat()}\n" + hand
    entry += "\n" * max(0, 2 - (len(entry) - len(entry.rstrip("\n"))))
    entry += f"### Merged changes\n\n{merged}\n\n"
    if packages:
        entry += "### Package plan\n\n"
        for name, target in packages.items():
            if not re.fullmatch(r"[@/\w.-]+", name):
                raise ValueError(f"invalid package name {name!r}")
            entry += f"- `{name}` — {'ship' if target == version else 'retain'} v{target}\n"
        entry += (
            f"\nThe CLI and desktop archives follow the tag. See the "
            f"[release notes](https://github.com/sparq-org/sparq/releases/tag/v{version}) "
            "for verified registry versions.\n\n"
        )
    links = re.compile(r"^\[Unreleased\]: (https://\S+/compare/)v[0-9.]+\.\.\.HEAD$", re.MULTILINE)
    past, count = links.subn(
        lambda m: f"[Unreleased]: {m[1]}v{version}...HEAD\n[{version}]: {m[1]}{previous}...v{version}", past
    )
    if count != 1:
        raise ValueError("CHANGELOG.md: expected one Unreleased compare link")
    return before + heading + "\n" + entry + past


@dataclass(frozen=True)
class Plan:
    base: str
    tag: str
    current: str
    version: str
    day: date
    changes: list[Change]
    files: dict[str, bytes]
    fingerprints: dict[str, str | None]


def prepare(repo: Path, commit="HEAD", version=None, day=None) -> Plan:
    base = git(repo, "rev-parse", "--verify", commit + "^{commit}")
    day = day or date.fromisoformat(git(repo, "show", "-s", "--format=%cs", base))
    tag = last_tag(repo, base)
    with snapshot(repo, base) as root:
        inputs = files.discover(root)
        if version is not None and semver(version) <= semver(inputs.version):
            raise ValueError(f"--version must be higher than {inputs.version}")
        products = release_content.fingerprints(repo, base)
        try:
            prior = release_content.fingerprints(repo, tag)
        except (KeyError, ValueError, OSError, subprocess.CalledProcessError, files.guard.GuardRefusal):
            prior = {}  # A missing historical input cannot prove equality.
        changed, paths = release_content.compare(products, prior)
        if not changed:
            raise NoChanges("Nothing releasable since the last tag.")
        candidates = list(changes_since(repo, tag, base, inputs, paths))
        changes = [c for c in candidates if c.breaking or c.kind in ("feat", "fix", "perf", "revert")]
        # A dependency or other shipping change can have a non-conventional
        # subject. Include its cause when there are no conventional entries.
        if not changes:
            changes = candidates or [Change("change", "", "Rebuild with unknown inputs", "", False, False)]
        target = next_version(inputs.version, changes, version)
        text = (root / "CHANGELOG.md").read_text()
        tagged = git(repo, "show", f"{tag}:CHANGELOG.md")
        # An entry stays with the lines it was written next to, so it can also land under a
        # version before the last one.
        for version_then in re.findall(r"^## \[(\d[^\]]*)\]", tagged, re.MULTILINE):
            text = reclaim_late_entries(text, tagged, version_then)
        known = {entry for _, entry, _, _ in entries(text.splitlines())}
        text = add_pending(text, [e for e in own_files(repo, tag, base) if e[1] not in known])
        packages = package_plan(text, tag, target, products, changed)
        edited = files.edits(root, inputs, target, packages)
        edited["CHANGELOG.md"] = changelog(text, tag, target, day, changes, packages).encode()
        runbook = root / "docs/release.md"
        if runbook.is_file():
            prose = runbook.read_text()
            anchor = re.search(r"^### v\d+\.\d+\.\d+\b", prose, re.MULTILINE)
            if anchor:
                note = (
                    f"### v{target}\n\nSee the [changelog](../CHANGELOG.md) and "
                    f"[changes since {tag}](https://github.com/sparq-org/sparq/compare/"
                    f"{tag}...v{target}).\n\n"
                )
                edited["docs/release.md"] = (
                    prose[: anchor.start()] + note + prose[anchor.start() :]
                ).encode()
        return Plan(
            base,
            tag,
            inputs.version,
            target,
            day,
            changes,
            edited,
            {name: product.value for name, product in products.items()},
        )


def install(repo, plan):
    # Never overwrite unrelated edits on a maintainer's local checkout. Running
    # the same command twice reproduces the same bytes from the committed base.
    with snapshot(repo, plan.base) as root:
        for name in plan.files:
            path = repo / name
            if path.resolve() != path or path.read_bytes() not in (
                (root / name).read_bytes(),
                plan.files[name],
            ):
                raise ValueError(f"{name}: unexpected local changes")
    for name, content in plan.files.items():
        (repo / name).write_bytes(content)
        print(name)


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--repo-root", type=Path, default=Path("."))
    parser.add_argument("--version", help="override the next version with a higher X.Y.Z")
    parser.add_argument("--date", type=date.fromisoformat, help="YYYY-MM-DD (default: commit date)")
    parser.add_argument("--pin", type=Path, help="only install the separately exported pin.json")
    args = parser.parse_args(argv)
    repo = args.repo_root.resolve()
    try:
        if args.pin:
            if args.version is not None or args.date:
                parser.error("--pin is a separate step after preparing the version")
            path = repo / files.PIN
            if not path.is_file() or path.resolve() != path:
                raise ValueError(f"{files.PIN}: missing or not a regular file")
            path.write_bytes(files.checked_pin(args.pin.read_bytes()))
            print(files.PIN)
        else:
            plan = prepare(repo, version=args.version, day=args.date)
            print(f"{plan.current} -> {plan.version}, {len(plan.changes)} changes since {plan.tag}")
            install(repo, plan)
    except NoChanges as error:
        print(error)
        return NOTHING
    except (
        OSError,
        subprocess.CalledProcessError,
        ValueError,
        KeyError,
        TypeError,
        files.guard.GuardRefusal,
    ) as error:
        print(f"release preparation refused: {error}", file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main())
