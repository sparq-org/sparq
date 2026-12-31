#!/usr/bin/env python3
"""The one job a pull request starts beside `ci-fast`: what a change can affect, side by side.

.github/workflows/docs-quality.yml calls this file in two places.

`plan` reads which paths the pull request changes. Outside a pull request, and whenever the
change cannot be read or holds a path no list here knows, everything runs.

`run FILE` is the `shell:` of the step that lists the checks. Each line of that step is one
command, run by bash; several run at once, each prints as one group, and every failure is
reported before the step fails. A comment covers the commands under it up to the next blank
line:

  # needs: ...                    they run only when the change has a path that one of these
                                  patterns matches (`*` stops at a slash, `**` does not) or
                                  that is in one of the named SETS. `deletions` stands for any
                                  path that is gone: for a check that compares a table with the
                                  files there are.
  # on a pull request: ci-fast    ci-fast.yml runs them on every pull request.

A command under neither always runs, so a forgotten or misspelt comment costs time and skips
nothing. A check fails when its Python opens a file that its `# needs:` does not cover. That is
all that is noticed: not the files a shell or Node check reads, and not a look at which files
exist.

`markdownlint` and `external-links` check the markdown a change touches, or all of it.
`title` reads the pull request's title.
"""
from __future__ import annotations

import argparse
from concurrent.futures import ThreadPoolExecutor, as_completed
from dataclasses import dataclass, field
import json
import os
from pathlib import Path
import re
import subprocess
import sys
import tempfile
import time

sys.path.insert(0, str(Path(__file__).resolve().parent))
from lib.post_merge import glob, pattern_ok  # noqa: E402

ROOT = Path(__file__).resolve().parents[1]
#: The branches of scripts/merge/batch.py.
BATCHES = "refs/heads/claude/merge-batch-"

#: What decides what runs. A change to any of these runs everything.
DECIDING = ("scripts/side_checks.py", "scripts/lib/__init__.py", "scripts/lib/post_merge.py",
            ".github/workflows/docs-quality.yml")
#: The named sets.
SETS = {
    # What the CI scripts and their suites are made of.
    "tools": ("scripts/**", ".github/**", ".config/**", ".claude/**", "ci/**"),
    # What the markdown tools read, their settings, and the scripts tested with those tools.
    "docs": ("**/*.md", "_typos.toml", ".markdownlint-cli2.jsonc",
             "advisory.markdownlint-cli2.jsonc", ".jscpd.json", ".vale.ini", ".vale/**",
             "scripts/tests/test_typos_allowlist.sh", "scripts/check-site-links.sh",
             "scripts/tests/test_check_site_links.sh"),
    "site": ("site/**",),
    "deletions": (),
    "workflows": (".github/workflows/**", ".github/actions/**", ".github/actionlint.yaml"),
    # What the audit, licence and source checks of the Rust dependencies read.
    "dependencies": ("**/Cargo.lock", "**/Cargo.toml", "supply-chain/**", "deny.toml",
                     "scripts/rust-dependency-graphs.py", "scripts/ci-new-failure.sh"),
}
#: Where a change runs only the checks that name it. Any other path runs everything.
CONTENT = tuple(f"{top}/**" for top in (
    ".beads", ".well-known", "assets", "bench", "book", "compliance", "crates", "deploy",
    "docs", "examples", "formal", "fuzz", "gui", "hwrun", "js", "metrics", "packages",
    "packaging", "proof-methods", "research", "site", "skills", "supply-chain", "vendor", "zk",
)) + ("*.md", "Cargo.lock")
#: `dependencies` only adds steps. Other checks read the root Cargo.toml too, so a change to it
#: still runs everything.
KNOWN = CONTENT + tuple(p for name, patterns in SETS.items() if name != "dependencies"
                        for p in patterns)
#: The markdown whose web links are checked (reported only).
LINKED = ("README.md", "AGENTS.md", "CONTRIBUTING.md", "SECURITY.md", "CHANGELOG.md",
          "skills/**/*.md", "docs/**/*.md", "crates/**/*.md")
NOT_OURS = ("crates/sparq-py/vendor/**",)
HARD_MARKDOWN = ".markdownlint-cli2.jsonc"
ADVISORY_MARKDOWN = "advisory.markdownlint-cli2.jsonc"
MARKDOWNLINT = "markdownlint-cli2@0.18.1"
TITLE = re.compile(r"(feat|fix|docs|chore|ci|test|refactor|perf|build|style|revert)"
                   r"(\([^()]+\))?!?: \S")


class Unreadable(Exception):
    """The change cannot be read, so nothing may be left out."""


def matches(path: str, patterns) -> bool:
    return any(glob(pattern).match(path) for pattern in patterns)


@dataclass(frozen=True)
class Plan:
    """What may be skipped. With `everything` set (the reason), nothing."""
    everything: str = ""
    paths: tuple[str, ...] = ()
    #: A path is gone.
    deletes: bool = False

    def reaches(self, needs) -> bool:
        """Can this change alter what a check with these needs reports?"""
        if self.everything:
            return True
        patterns = [p for need in needs for p in SETS.get(need, (need,))]
        # What is gone can also be what a link in unchanged markdown points at.
        return (self.deletes and not {"docs", "deletions"}.isdisjoint(needs)) or any(
            matches(p, patterns) for p in self.paths)


def read_change(raw: str) -> Plan:
    """The plan for the output of `git diff --raw -z --no-renames`."""
    fields = raw.split("\0")
    if len(fields) < 3 or len(fields) % 2 == 0 or fields[-1]:
        raise Unreadable("the diff is empty or cut short")
    paths, deletes = [], False
    for entry, path in zip(fields[:-1:2], fields[1::2]):
        found = re.fullmatch(r":(\d{6}) (\d{6}) [0-9a-f]+ [0-9a-f]+ ([AMDT])", entry)
        if not found or not path:
            raise Unreadable(f"unknown diff entry {entry!r}")
        old, new, status = found.groups()
        # A link that points elsewhere takes away what was behind it.
        deletes = deletes or status in "DT" or "120000" in (old, new)
        paths.append(path)
    for path in paths:
        if path in DECIDING:
            return Plan(everything=f"{path} decides what runs")
        if not matches(path, KNOWN):
            raise Unreadable(f"no list in scripts/side_checks.py knows {path!r}")
    return Plan(paths=tuple(paths), deletes=deletes)


def git(*args: str, root: Path = ROOT) -> str:
    try:
        return subprocess.run(["git", *args], cwd=root, check=True, capture_output=True,
                              text=True, errors="surrogateescape").stdout
    except (OSError, subprocess.CalledProcessError) as exc:
        raise Unreadable(f"git {args[0]} failed: {getattr(exc, 'stderr', exc)}") from exc


def tests_a_merge() -> bool:
    """Is this a pull request, or a batch of them from the merge queue (scripts/merge/batch.py)?
    ci-fast.yml runs on both, and both are checked out as a merge into their base."""
    event = os.environ.get("GITHUB_EVENT_NAME", "")
    return event == "pull_request" or (
        event == "push" and os.environ.get("GITHUB_REF", "").startswith(BATCHES))


def make_plan(root: Path = ROOT) -> Plan:
    if not tests_a_merge():
        event = os.environ.get("GITHUB_EVENT_NAME") or "not known"
        return Plan(everything=f"the event is {event}, not a pull request")
    # A repeated run made a new merge with main (scripts/ci-refresh-merge.sh).
    merge = os.environ.get("REFRESHED_MERGE") or os.environ.get("GITHUB_SHA")
    try:
        commits = git("rev-list", "--parents", "-n", "1", "HEAD", root=root).split()
        if len(commits) != 3 or commits[0] != merge:
            raise Unreadable("HEAD is not this run's merge of the pull request")
        return read_change(git("diff", "--raw", "-z", "--no-renames", "--no-abbrev",
                               commits[1], "HEAD", root=root))
    except Unreadable as exc:
        return Plan(everything=str(exc))


def plan_file() -> Path:
    return Path(os.environ["RUNNER_TEMP"]) / "side-checks.json"


def load_plan() -> Plan:
    """What `plan` wrote. With no plan to read, everything runs."""
    try:
        data = json.loads(plan_file().read_text(encoding="utf-8"))
        plan = Plan(data["everything"], tuple(data["paths"]), data["deletes"])
    except (KeyError, TypeError, OSError, ValueError) as exc:
        return Plan(everything=f"no plan can be read ({type(exc).__name__})")
    return plan if plan.everything or plan.paths else Plan(everything="the plan names no path")


def write_plan() -> int:
    plan = make_plan()
    plan_file().write_text(json.dumps(
        {"everything": plan.everything, "paths": plan.paths, "deletes": plan.deletes}),
        encoding="utf-8")
    reached = {name: plan.reaches([name]) for name in SETS}
    with open(os.environ["GITHUB_OUTPUT"], "a", encoding="utf-8") as out:
        out.writelines(f"{name}={str(yes).lower()}\n" for name, yes in reached.items())
    print(f"Everything runs: {plan.everything}" if plan.everything else
          f"{len(plan.paths)} changed path(s); sets: "
          + (", ".join(name for name, yes in reached.items() if yes) or "none"))
    return 0


@dataclass
class Command:
    line: str
    #: None: it always runs.
    needs: list[str] | None = None
    #: On a pull request ci-fast.yml runs it.
    in_ci_fast: bool = False
    output: str = field(default="", repr=False)


def read_commands(text: str) -> list[Command]:
    """The commands of a step, each with what the comments of its paragraph say."""
    commands, needs, in_ci_fast, joined = [], None, False, ""
    for line in text.splitlines():
        line = line.strip()
        if joined:
            line, joined = f"{joined} {line}", ""
        if not line:
            needs, in_ci_fast = None, False
        elif line == "# on a pull request: ci-fast":
            in_ci_fast = True
        elif line.startswith("#"):
            if found := re.match(r"# needs:(.*)", line):
                needs = (needs or []) + found[1].split()
        elif line.endswith("\\"):
            joined = line[:-1].rstrip()
        else:
            commands.append(Command(line, needs, in_ci_fast))
    if joined:
        raise ValueError(f"nothing continues {joined!r}")
    for command in commands:
        for need in command.needs or []:
            if need not in SETS and not pattern_ok(need):
                raise ValueError(f"{command.line}: cannot read the pattern {need!r}")
    if not commands:
        raise ValueError("the step names no command")
    return commands


def undeclared_reads(command: Command, reads: Path) -> list[str]:
    """The files a check opened whose change would not have started it."""
    if command.needs is None or not reads.exists():
        return []
    patterns = [p for need in command.needs for p in SETS.get(need, (need,))]
    # Python opens the compiled copy of a module once there is one.
    opened = {re.sub(r"__pycache__/([^/]+)\.cpython-[^/]*$", r"\1.py", path)
              for path in os.fsdecode(reads.read_bytes()).split("\0")}
    # A change to any other path, or to one that decides, runs everything.
    return sorted(path for path in opened if matches(path, KNOWN) and path not in DECIDING
                  and not matches(path, patterns))


def execute(command: Command) -> tuple[Command, int, float]:
    start = time.monotonic()
    with tempfile.TemporaryDirectory() as folder:
        reads = Path(folder, "reads")
        search = [str(Path(__file__).resolve().parent / "lib/record_reads"),
                  *filter(None, [os.environ.get("PYTHONPATH")])]
        done = subprocess.run(
            ["bash", "-eo", "pipefail", "-c", command.line], cwd=ROOT,
            env={**os.environ, "PYTHONPATH": os.pathsep.join(search),
                 "SIDE_CHECKS_READS": str(reads), "SIDE_CHECKS_ROOT": str(ROOT)},
            stdin=subprocess.DEVNULL, stdout=subprocess.PIPE, stderr=subprocess.STDOUT,
            text=True, errors="replace")
        command.output, code = done.stdout, done.returncode
        if extra := undeclared_reads(command, reads):
            command.output += ("\nIt opened files that its `# needs:` does not cover, so a change "
                               f"to them would not start it: {', '.join(extra[:20])}\n")
            code = code or 1
    return command, code, time.monotonic() - start


def run_commands(path: Path) -> int:
    commands = read_commands(path.read_text(encoding="utf-8"))
    plan = load_plan()
    if plan.everything:
        print(f"Everything runs: {plan.everything}")
    elsewhere = [c for c in commands if c.in_ci_fast and tests_a_merge()]
    chosen = [c for c in commands
              if c not in elsewhere and (c.needs is None or plan.reaches(c.needs))]
    failed = []
    with ThreadPoolExecutor(max_workers=os.cpu_count() or 2) as pool:
        for done in as_completed([pool.submit(execute, c) for c in chosen]):
            command, code, seconds = done.result()
            print(f"::group::{'FAILED ' if code else ''}{command.line} ({seconds:.1f}s)")
            print(command.output.rstrip("\n"))
            print("::endgroup::", flush=True)
            if code:
                failed.append(f"{command.line} (exit {code})")
    skipped = [c for c in commands if c not in chosen and c not in elsewhere]
    for why, left_out in (("the change has nothing they read", skipped),
                          ("ci-fast runs them on a pull request", elsewhere)):
        if left_out:
            print(f"::group::Not run: {why}", *(c.line for c in left_out), "::endgroup::", sep="\n")
    for line in failed:
        print(f"::error::{line}")
    print(f"{len(chosen)} ran, {len(failed)} failed, {len(skipped) + len(elsewhere)} not run")
    return 1 if failed else 0


def markdown_settings(config: str) -> tuple[list[str], list[str]]:
    """The `globs` and `ignores` of a markdownlint-cli2 settings file (JSON with comments)."""
    text = re.sub(r"(?m)(^|\s)//.*$", "", (ROOT / config).read_text(encoding="utf-8"))
    settings = json.loads(text)
    # An ignored name that is a folder stands for all that is in it.
    return settings["globs"], [p for i in settings["ignores"] for p in (i, f"{i}/**")]


def changed_markdown(plan: Plan) -> list[str]:
    return [path for path in plan.paths if path.endswith(".md") and (ROOT / path).is_file()]


def markdownlint_command(plan: Plan, advisory: bool) -> list[str] | None:
    """Each rule reads one file, so a change is judged by the files it touches. With new
    settings every file is read again. None: there is no file to read."""
    config = ADVISORY_MARKDOWN if advisory else HARD_MARKDOWN
    command = ["npx", "--yes", MARKDOWNLINT, "--config", config]
    hard = markdown_settings(HARD_MARKDOWN)[0]
    globs, ignores = markdown_settings(config)
    if plan.everything or config in plan.paths:
        # The settings name the files. What the hard run reads is not reported twice.
        return command + (["--no-globs", *globs, *(f"#{pattern}" for pattern in hard)]
                          if advisory else [])
    # A leading colon makes a path literal. The settings' `ignores` do not apply to those.
    files = [path for path in changed_markdown(plan)
             if matches(path, hard) != advisory and not matches(path, ignores)]
    return command + ["--no-globs", *(f":{path}" for path in files)] if files else None


def markdownlint(advisory: bool) -> int:
    command = markdownlint_command(load_plan(), advisory)
    if command is None:
        print("No changed markdown here.")
        return 0
    done = subprocess.run(command, cwd=ROOT, stdout=subprocess.PIPE, stderr=subprocess.STDOUT,
                          text=True, errors="replace")
    print(done.stdout)
    if advisory:
        findings = re.findall(r" (MD\d+/[a-z0-9-]+)", done.stdout)
        summarize(f"### markdownlint outside the hard directories (advisory): "
                  f"{len(findings)} finding(s)",
                  *(f"- {rule}: {findings.count(rule)}" for rule in sorted(set(findings))))
    return done.returncode


def external_links() -> int:
    plan = load_plan()
    files = (git("ls-files", "-z", "--", "*.md").split("\0") if plan.everything
             else changed_markdown(plan))
    files = [path for path in files if matches(path, LINKED) and not matches(path, NOT_OURS)]
    if not files:
        print("No changed markdown here.")
        return 0
    done = subprocess.run(
        ["lychee", "--no-progress", "--accept", "200..=206,429", "--", *files],
        cwd=ROOT, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True, errors="replace")
    print(done.stdout)
    summarize("### Dead web links (advisory)", "```", done.stdout.strip()[-20000:], "```")
    return done.returncode


def title() -> int:
    """The title becomes the subject of the squash commit, which release-plz reads."""
    text = os.environ.get("PR_TITLE", "")
    if TITLE.match(text):
        print("The title is a conventional commit.")
        return 0
    message = ("The pull request title is not a conventional commit (`type(scope): subject`), so "
               "release-plz would leave the change out of the version and the changelog")
    print(f"::warning::{message}")
    summarize("### Title (advisory)", message + ".")
    return 1


def summarize(*lines: str) -> None:
    if target := os.environ.get("GITHUB_STEP_SUMMARY"):
        with open(target, "a", encoding="utf-8", errors="replace") as out:
            out.write("\n".join(lines) + "\n\n")


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    sub = parser.add_subparsers(dest="action", required=True)
    sub.add_parser("plan")
    sub.add_parser("run").add_argument("file", type=Path)
    sub.add_parser("markdownlint").add_argument("--advisory", action="store_true")
    sub.add_parser("external-links")
    sub.add_parser("title")
    args = parser.parse_args(argv)
    if args.action == "run":
        return run_commands(args.file)
    if args.action == "markdownlint":
        return markdownlint(args.advisory)
    return {"plan": write_plan, "external-links": external_links, "title": title}[args.action]()


if __name__ == "__main__":
    raise SystemExit(main())
