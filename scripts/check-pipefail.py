#!/usr/bin/env python3
"""Catch checks that could miss a match in long output under pipefail.

Use a here-string for a variable or let grep read to the end with >/dev/null.
For a safe exception, end the command with # pipefail-allow: <reason>.
In YAML put the comment inside the run block.
The check prints each exception. It scans all shells in case defaults change.
"""
import os
from pathlib import Path
import re
import shlex
import subprocess

import yaml

ROOT = Path(__file__).resolve().parents[1]

# This workflow has a separate owner. Allow just this command, once.
RELEASE_DIGEST = """if ! printf '%s' "$digest" | grep -Eq '^[0-9a-f]{64}$' || [ -z "$name" ]; then"""


def fields(node):
    return {k.value: v for k, v in node.value} if isinstance(node, yaml.MappingNode) else {}


def scripts(path, source):
    """Yield the start line and text of each script. YAML nodes retain source marks."""
    if path.suffix == ".sh":
        yield 1, source
        return
    doc = fields(yaml.compose(source, Loader=yaml.BaseLoader))
    jobs = fields(doc.get("jobs")).values()
    action = doc.get("runs")
    if action and getattr(fields(action).get("using"), "value", None) == "composite":
        jobs = [action]
    for job in jobs:
        steps = fields(job).get("steps")
        if steps:
            for step in steps.value:
                run = fields(step).get("run")
                if isinstance(run, yaml.ScalarNode):
                    yield run.start_mark.line + (2 if run.style in ("|", ">") else 1), run.value


# Skip quoted text, escaped pipes and comments. Look inside "$( ... )".
TOKEN = re.compile(
    r'''\\.|'[^']*'|"(?:\\.|[^"\\$]|\$(?!\()|\$\([^()|]*\))*"'''
    r"""|(?P<comment>(?<![^\s|;&()])\#.*)"""
    r"""|(?P<pipe>(?<![|>])\|(?!\|)&?)"""
)


def quiet_grep(words):
    """Recognize grep and its options up to the next shell operator or --."""
    for word in words:
        if word in ("command", "-p", "--", "env") or re.match(r"\w+=", word):
            continue
        if not re.fullmatch(r"(?:.*/)?[efg]?grep", word):
            return False
        break
    for word in words:
        if word == "--" or re.fullmatch(r"[;&|()]+", word):
            break
        # -e and -f consume the rest of their cluster or the next word.
        if re.match(r"^-[^-ef]*q", word):
            return True
        if re.fullmatch(r"-[^-ef]*[ef]", word) or word in ("--regexp", "--file"):
            next(words, None)
        elif word.startswith("--") and ("--quiet".startswith(word) or "--silent".startswith(word)):
            return True
    return False


def piped_quiet_grep(command):
    words = shlex.shlex(command, posix=True, punctuation_chars=";&|()<>")
    words.commenters = ""  # TOKEN already removed shell comments. A word may contain #.
    words.whitespace_split = True
    try:
        return quiet_grep(words)
    except ValueError:
        # A quoted shell word may span physical lines.
        return False


SHELL_QUOTES = re.compile(r"""\\.|(?<![^\s|;&()])#|['"]""")


def _quoted_lines(lines):
    """Keep the first line number of a multiline shell word."""
    pending = []
    quote = None
    for index, line in enumerate(lines):
        if not pending:
            start = index
        pending.append(line)
        for match in SHELL_QUOTES.finditer(line):
            token = match[0]
            if quote:
                if token == quote:
                    quote = None
                elif quote == "'" and token == "\\'":
                    quote = None
            elif token.startswith("#"):
                break
            elif token in ("'", '"') and (not match.start() or line[match.start() - 1] in " \t=("):
                quote = token
        if not quote:
            yield start, "\n".join(pending)
            pending.clear()
    # A stray quote in non-shell text must not hide the rest of a script.
    if pending:
        yield from enumerate(pending, start)


def findings(first, script):
    """Join escaped newlines and pipelines continued after a bare pipe."""
    pending = ""
    lines = script.splitlines()
    for index, line in _quoted_lines(lines):
        number = first + index
        if not line.strip() or line.lstrip().startswith("#"):
            continue
        if not pending:
            start = number
        line, pending = pending + line, ""
        if "|" not in line and not line.endswith("\\"):
            continue
        pipes, comment = [], ""
        for match in TOKEN.finditer(line):
            if match["pipe"]:
                pipes.append(match.end())
            elif match["comment"]:
                line, comment = line[:match.start()], match["comment"]
        # A backslash at the end of a comment cannot continue the command.
        if not comment and line.endswith("\\") and number < first + len(lines) - 1:
            pending = line[:-1]
        elif pipes and not line[pipes[-1]:].strip():
            pending = line
        elif "grep" in line and any(piped_quiet_grep(line[i:]) for i in pipes):
            allow = re.fullmatch(r"#\s*pipefail-allow:\s*(\S.*)", comment)
            yield start, line.strip(), allow[1] if allow else None


def main():
    paths = subprocess.check_output([
        "git", "ls-files", "-z", "--", "*.sh", ".github/workflows/*.yml",
        ".github/workflows/*.yaml", ":(glob)**/action.yml", ":(glob)**/action.yaml",
    ], cwd=ROOT)
    failed = False
    release_seen = False
    for name in os.fsdecode(paths).split("\0")[:-1]:
        path = ROOT / name
        for first, body in scripts(path, path.read_text(encoding="utf-8")):
            for number, line, reason in findings(first, body):
                if (name == ".github/workflows/release.yml" and not release_seen
                        and line == RELEASE_DIGEST):
                    release_seen = True
                    reason = "release digest check reads a single field"
                if reason:
                    print(f"{name}:{number}: allowed: {reason}")
                else:
                    print(f"{name}:{number}: piped grep -q can miss a match in long output. "
                          "Use a here-string or grep without -q and redirect to /dev/null.")
                    failed = True
    return int(failed)


if __name__ == "__main__":
    raise SystemExit(main())
