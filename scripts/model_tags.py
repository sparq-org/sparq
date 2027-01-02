#!/usr/bin/env python3
"""Find model tags in tracked files, and take them out.

A model tag names the model that wrote a line, in square brackets: a family name in capitals, a
dash and a version. AGENTS.md rules them out: who wrote a change is in the commit.

    python3 scripts/model_tags.py --check           fail when a file outside PENDING has a tag
    python3 scripts/model_tags.py --fix PATH...     take the tags out of these files and folders

`--fix` removes the tag and the punctuation that belonged to it, and nothing else. An issue or
bead number inside the brackets stays. Where it can't tell how the line should read without the
tag, it leaves the line and prints it.
"""

from __future__ import annotations

import argparse
import re
import subprocess
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent

FAMILY = r"(?:OPUS|GPT|SONNET|FABLE|HAIKU|CODEX)"
# A version, and perhaps a word such as a variant. Followed by "(" it is a markdown link.
TAG = rf"\[{FAMILY}-[0-9][0-9.]*(?: [A-Z][a-z]+)?\](?!\()"
# The same with an issue, a bead or a remark behind the version: the rest stays.
LONG = re.compile(
    rf"\[{FAMILY}-[0-9][0-9.]*(?! [A-Z][a-z]+\])[ ;,]\s*([^\]\n]+)\](?!\()"
)
ANY = re.compile(rf"\[{FAMILY}-[0-9][^\]\n]*\](?!\()")

# Files that keep their tags, each with the reason.
KEEP = {
    ".beads/": "the issue database, which only its own tool writes",
    "metrics/baseline.jsonl": "recorded titles of old pull requests",
    "bench/compose/k4/": "the frozen questions and answers of a finished comparison",
    "supply-chain/audits.toml": "the audit records, which say who looked at a dependency",
    "crates/sparq-kb/ingest/pkg-instances.ttl": "generated from the issue database",
    "crates/sparq-kb/ingest/agents-findings.ttl": "has a finding about the tags",
    "crates/sparq-kb/ingest/agents-findings.yaml.ld": "has a finding about the tags",
    "crates/sparq-kb/tests/fixtures/agents-findings.handauthored.ttl": "as above",
    "research/vc-query-methods.json": "a record with a field for the author",
    "scripts/tests/test_model_tags.py": "the examples of this tool's own tests",
}

# Folders that still have tags. This list only gets shorter.
PENDING: tuple[str, ...] = (
    ".cargo/",
    ".config/",
    ".github/",
    ".gitignore",
    ".hadolint.yaml",
    ".markdownlint-cli2.jsonc",
    ".trivyignore",
    ".vale.ini",
    ".vale/",
    ".well-known/",
    "ASSURANCE.md",
    "CHANGELOG.md",
    "CODEOWNERS",
    "CONTRIBUTING.md",
    "Dockerfile",
    "README.md",
    "SECURITY.md",
    "_typos.toml",
    "advisory.markdownlint-cli2.jsonc",
    "bench/",
    "book/",
    "ci/",
    "compliance/",
    "crates/sparq-cli/",
    "crates/sparq-engine/",
    "crates/sparq-fedplan-mpc/",
    "crates/sparq-fedplan/",
    "crates/sparq-hdt/",
    "crates/sparq-kb/",
    "crates/sparq-lws-core/",
    "crates/sparq-lws-wasm/",
    "crates/sparq-mpc/",
    "crates/sparq-policy/",
    "crates/sparq-py/",
    "crates/sparq-reason-dl/",
    "crates/sparq-reason-el/",
    "crates/sparq-reason-wasm/",
    "crates/sparq-reason/",
    "crates/sparq-rsp-wasm/",
    "crates/sparq-secprop-vocab/",
    "crates/sparq-serve/",
    "crates/sparq-shacl/",
    "crates/sparq-solid/",
    "crates/sparq-text-wasm/",
    "crates/sparq-trust/",
    "crates/sparq-vectors/",
    "crates/sparq-wac-oracle/",
    "crates/sparq-wasm/",
    "crates/sparq-wrapper/",
    "crates/sparq-zk-compose/",
    "crates/sparq-zk/",
    "deny.toml",
    "deploy/",
    "docs/",
    "examples/",
    "fuzz/",
    "gui/",
    "hwrun/",
    "js/",
    "metrics/",
    "packages/",
    "release-plz.toml",
    "research/",
    "rust-toolchain.toml",
    "scripts/",
    "site/",
    "supply-chain/",
    "vendor/",
    "zk/",
)

# What may stand before the text of a line: a comment sign, a list or quote sign, an opening quote.
START = re.compile(
    r"\s*(?:(?:///|//!|//|/\*\*?|\*(?!\*)|#+!?|;+|%+|--|<!--|\{/\*|>|[-+](?= )|\"\"\"|''')\s*)*"
)
END = re.compile(r"\s*(?:-->|\*/\}?|\"\"\")?\s*")
DASH = re.compile(r"(?:—|–|--|-|·|:)\s+")


def strip_line(line: str, continues: bool = False) -> tuple[str | None, str]:
    """The line without its tags, and what belongs at the end of the line before.

    None stands for a line that had nothing but a tag. `continues` says that the line before is
    prose that this one goes on with.
    """
    line = LONG.sub(lambda m: f"({m[1]})", line)
    carry = ""
    # A tag in backticks goes with its backticks, and one alone in brackets with its brackets.
    for pattern in (rf" ?\(`?{TAG}`?\)", rf"`?{TAG}`?"):
        done = ""
        while m := re.search(pattern, line):
            before, after = line[: m.start()], line[m.end() :]
            if m[0].count("`") == 1 and (after if m[0][0] == "`" else before).strip():
                # `[TAG] more text`: the backticks belong to the longer text.
                if m[0].startswith("`"):
                    before += "`"
                    after = after.lstrip(" ")
                else:
                    after = "`" + after
                    before = before.rstrip(" ")
                line = before + after
                continue
            if m[0].count("`") == 1 or _unclear(before, after):
                done += before + m[0]
                line = after
                continue
            line, more = _join(done + before, after, continues, pattern.startswith(" "))
            carry += more
            done = ""
            if line is None:
                return None, carry
        line = done + line
    return line, carry


def _unclear(before: str, after: str) -> bool:
    """Whether the line needs a person."""
    return bool(
        # Part of a word.
        re.match(r"[\w-]", after)
        or re.search(r"[\w-]$", before)
        # A bracket or a code span that goes on in the next line, and a value that is only a tag.
        or (before.endswith("(") and re.fullmatch(r"[,;:]? *", after))
        or (before.count("`") % 2 == 1 and not after.strip())
        or (before.endswith('"') and after.startswith('"') and not before.endswith('""'))
        # A sentence about the tags.
        or re.match(r"\W{0,3}(?:(?:inline )?(?:marker|tag)s?\b|\+ )", after)
        or re.search(r"\b(?:tag|tagged|hardcode|marker)\W{1,3}$", before)
    )


def _join(before: str, after: str, continues: bool, bracketed: bool) -> tuple[str | None, str]:
    start = START.fullmatch(before)
    if start and (end := END.fullmatch(after)):
        closing = end[0].strip()
        if closing and not re.search(r"<!--|/\*|\"\"\"", before):
            # The end of a comment that began further up.
            return before + closing, ""
        return None, ""
    if start:
        text = after.lstrip(" ")
        if m := re.match(r"[.,;:)]+(?=\s|$)", text):
            if continues:
                # The mark ends the sentence of the line before.
                rest = text[m.end() :].lstrip(" ")
                return (before + rest if rest.strip() else None), m[0]
            text = text[m.end() :].lstrip(" ")
        if not continues:
            text = DASH.sub("", text, count=1) if DASH.match(text) else text
        return before + text, ""
    for opening, closing in ((r"<!-- *", r" *-->"), (r"/\*+ *", r" *\*/")):
        if (m := re.search(rf" ?{opening}$", before)) and (end := re.match(closing, after)):
            return before[: m.start()] + after[end.end() :], ""
    if not after.strip() and (m := re.search(r"\s+(?://+|#|--|—|–|-) *$", before)):
        return before[: m.start()] + after, ""
    if bracketed:
        return before + after, ""
    if before.endswith(("(", "— ")) and re.match(r"[,;:]", after):
        after = after[1:]
    if before.endswith("("):
        return before + after.lstrip(" "), ""
    if m := re.search(r"[,;] $", before):
        if not after.startswith(" ") or after.startswith((" —", " |", " -->")):
            return before[: m.start()] + after, ""
    if after.startswith(" ") and before.endswith(" "):
        return before + after.lstrip(" "), ""
    if re.search(r"[\"'*_>\[]$", before):
        return before + after.lstrip(" "), ""
    if after.startswith(" ") or not before.endswith(" "):
        return before + after, ""
    if re.match(r"[\w\[(]", after):
        return before + after, ""
    return before.rstrip(" ") + after, ""


def strip(text: str) -> str:
    """The text without model tags."""
    out: list[str] = []
    for raw in text.splitlines(keepends=True):
        line = raw.rstrip("\r\n")
        end = raw[len(line) :]
        if not ANY.search(line):
            out.append(raw)
            continue
        above = out[-1].rstrip("\r\n") if out else ""
        head = START.match(above)
        prose = above[head.end() :] if head else above
        mine = START.match(line)
        same = head and mine and above[: head.end()].strip() == line[: mine.end()].strip()
        # Not after the end of a sentence: then a dash or a mark starts something new.
        goes_on = bool(same and prose.strip() and not re.search(r"[.!?:|]\W*$", prose))
        new, carry = strip_line(line, goes_on)
        if carry and out:
            tail = out[-1][len(above) :]
            out[-1] = above.rstrip(" ") + carry + tail
        if new is None:
            continue
        trailing = line[len(line.rstrip(" ")) :]
        out.append(new.rstrip(" ") + trailing + end)
    return "".join(out)


def tracked(paths: list[str]) -> list[str]:
    listing = subprocess.run(
        ["git", "ls-files", "-z", "--", *paths], cwd=ROOT, capture_output=True, check=True
    )
    return [p for p in listing.stdout.decode().split("\0") if p]


def read(path: str) -> str | None:
    file = ROOT / path
    if file.is_symlink() or not file.is_file():
        return None
    data = file.read_bytes()
    if b"\0" in data:
        return None
    try:
        return data.decode()
    except UnicodeDecodeError:
        return None


def under(path: str, entries) -> bool:
    return any(path == e or (e.endswith("/") and path.startswith(e)) for e in entries)


def tags(path: str) -> list[str]:
    text = read(path)
    if text is None or not ANY.search(text):
        return []
    return [
        f"{path}:{number}: {line.strip()[:160]}"
        for number, line in enumerate(text.splitlines(), 1)
        if ANY.search(line)
    ]


def check() -> int:
    files = {p: found for p in tracked([]) if not under(p, KEEP) and (found := tags(p))}
    wrong = [line for path, found in files.items() if not under(path, PENDING) for line in found]
    stale = [entry for entry in PENDING if not any(under(path, [entry]) for path in files)]
    for line in wrong:
        print(line)
    if wrong:
        print(f"{len(wrong)} lines with a model tag. python3 scripts/model_tags.py --fix PATH")
    for entry in stale:
        # Not an error: a change that took out the last tag of a folder may have been green before.
        print(f"{entry} has no tags any more: take it out of PENDING in scripts/model_tags.py")
    if not wrong:
        print(f"no new model tags; {len(files)} files still have old ones")
    return 1 if wrong else 0


def fix(paths: list[str]) -> int:
    changed, left = 0, []
    for path in tracked(paths):
        if under(path, KEEP):
            continue
        text = read(path)
        if text is None or not ANY.search(text):
            continue
        new = strip(text)
        if new != text:
            (ROOT / path).write_bytes(new.encode())
            changed += 1
        left += tags(path)
    print(f"{changed} files changed")
    for line in left:
        print(f"by hand: {line}")
    return 1 if left else 0


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__.split("\n")[0])
    mode = parser.add_mutually_exclusive_group(required=True)
    mode.add_argument("--check", action="store_true")
    mode.add_argument("--fix", nargs="+", metavar="PATH")
    args = parser.parse_args()
    return check() if args.check else fix(args.fix)


if __name__ == "__main__":
    sys.exit(main())
