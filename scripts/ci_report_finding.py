#!/usr/bin/env python3
"""Turn a nightly fuzz lane's log into a report that outlives the log.

Reads the seeded fuzzers' `MISMATCH`, `UNREVIEWED-SPLIT`, `VIOLATION` or `ENGINE-FAILURE`
lines with `seed=N`, one summary line and a `FIRST FAILING CASE:` block, then
writes the failing seeds, the replay command and the first failing case

  * in full to the job summary, and
  * shortened to an error annotation, which .github/workflows/nightly-alerts.yml copies
    into a comment on the lane's issue.

A log without that contract (cargo-fuzz, or a panic before any verdict) is reported by its
crash lines and its tail. The first line identifies the finding, so that it is posted once:
by title and seeds, or by crash site (panic location, kind of crash or error line, not the
input or tonight's numbers). Two out-of-memory bugs in one target therefore look the same:
their stacks carry no symbols and the largest allocation varies between runs of one bug.
Needs no token: the job that builds and runs the fuzzer stays read-only.

    scripts/ci_report_finding.py --log LOG --title TITLE \\
        [--replay 'cargo run ... {seed} {count}' --seed-start N --count M]
"""
from __future__ import annotations

import argparse
import hashlib
import os
import re
from pathlib import Path

from lib.bot_issues import fence

SEED_RE = re.compile(r"^(?:MISMATCH|UNREVIEWED-SPLIT|VIOLATION|ENGINE-FAILURE) seed=(\d+)\b", re.MULTILINE)
SUMMARY_RE = re.compile(r"^(?:fuzz\[\w+\]|update-fuzz|metamorph) seeds .*$", re.MULTILINE)
CRASH_RE = re.compile(r"^.*(?:panicked at |Test unit written to ).*$|^(?:SUMMARY|Base64): .*$",
                      re.MULTILINE)
SITE_RE = re.compile(r"panicked at (\S+)|^(SUMMARY: .+|(?:ERROR|error)\b.+)$"
                     r"|artifacts/([\w-]+/[a-z]+)-[0-9a-f]{40}", re.MULTILINE)
# What changes from night to night in the lines of one failure.
VOLATILE_RE = re.compile(r"0x[0-9a-f]+|[0-9a-f]{40}|\d+")
CASE_MARK = "FIRST FAILING CASE:"
# The runner cuts an annotation at 4096 characters.
ANNOTATION_CHARS = 3500
SUMMARY_CHARS = 200_000


def report(title: str, log: str, replay: str, start: str, count: str, limit: int) -> str:
    seeds = list(dict.fromkeys(SEED_RE.findall(log)))
    crashes = [] if seeds else CRASH_RE.findall(log)
    sites = {panic or VOLATILE_RE.sub("#", line + artifact)
             for panic, line, artifact in SITE_RE.findall(log)}
    identity = seeds or sorted(sites) or [VOLATILE_RE.sub("#", log.strip().split("\n")[-1])]
    key = hashlib.sha256("\n".join([title, *identity]).encode()).hexdigest()[:12]
    lines = [f"Finding {key}", title]
    if seeds:
        more = f" and {len(seeds) - 20} more" if len(seeds) > 20 else ""
        lines.append(f"{len(seeds)} failing seed(s): {', '.join(seeds[:20])}{more}")
        start, count = seeds[0], "1"
    if replay:
        lines.append("Replay: " + replay.replace("{seed}", start).replace("{count}", count))
    lines += SUMMARY_RE.findall(log)[-1:]
    head = "\n".join(lines + ["\n".join(crashes)[:limit // 2]]).strip()
    room = limit - len(head) - 80  # what the fixed lines below take
    if CASE_MARK in log:
        case = log.split(CASE_MARK, 1)[1].strip()
        shown = case if len(case) <= room else case[:room] + "\n(shortened, in full in the job summary)"
        return f"{head}\n{CASE_MARK}\n{shown}".strip()
    tail = log.strip()
    shown = tail if len(tail) <= room else "(shortened)\n" + tail[-room:]
    return f"{head}\nEnd of the log:\n{shown}".strip()


def annotation(title: str, message: str) -> str:
    """An `::error::` workflow command, escaped so that the log cannot add commands."""
    def escape(text: str) -> str:
        return text.replace("%", "%25").replace("\r", "%0D").replace("\n", "%0A")
    prop = escape(title).replace(":", "%3A").replace(",", "%2C")
    return f"::error title={prop}::{escape(message)}"


def main() -> None:
    ap = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    ap.add_argument("--log", required=True, type=Path)
    ap.add_argument("--title", required=True)
    ap.add_argument("--replay", default="", help="command with {seed} and {count} placeholders")
    ap.add_argument("--seed-start", default="unknown")
    ap.add_argument("--count", default="unknown")
    args = ap.parse_args()
    if not args.log.exists():
        print("no log: the job failed before the fuzzer ran")
        return
    log = args.log.read_text(encoding="utf-8", errors="replace")
    text = args.title, log, args.replay, args.seed_start, args.count
    with open(os.environ["GITHUB_STEP_SUMMARY"], "a", encoding="utf-8") as summary:
        summary.write(f"### {args.title}\n\n{fence(report(*text, SUMMARY_CHARS))}\n")
    print(annotation(args.title, report(*text, ANNOTATION_CHARS)))


if __name__ == "__main__":
    main()
