#!/usr/bin/env python3
"""Show which issues in this repository a PR would close on merge.

    python3 scripts/check-issue-links.py 1234

Each issue needs its own keyword. Even "does not fix #1" and "partly fixes #1"
close #1. Flag those mistakes, invalid closing targets, a non-default base and
closures of epics, issues with open sub-issues or issues waiting for a person.
"""
from __future__ import annotations

import json
import os
import re
import subprocess
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
from lib import bot_issues  # noqa: E402

REPO = re.escape(os.environ.setdefault("GITHUB_REPOSITORY", "sparq-org/sparq"))
REF = rf"(?:#|GH-|{REPO}#|https?://github\.com/{REPO}/(?:issues|pull)/)" r"(?P<number>[0-9]{1,19})\b"
MORE = re.compile(rf"(?:[ \t]*[,&+][ \t]*|[ \t]+)(?:and[ \t]+)?{REF}", re.I)
# Keep the negation next to the verb. "Not a rewrite, fixes #1" is fine.
HEDGE = (r"(?:\bnot|n['’]t|\bnever|\bcannot|\bwithout|\bpart(?:ly|ial(?:ly)?)|\b(?:part|half) of(?: what)?)"
         r"(?:[ \t]+(?:yet|fully|actually|really|quite|completely|directly|intended to))?[ \t]+")
LINK = re.compile(
    rf"(?P<hedge>{HEDGE})?(?<![\w-])(?:(?P<address>address(?:es|ed)?)|"
    rf"close[sd]?|fix(?:e[sd])?|resolve[sd]?):?[ \t]+{REF}", re.I)
# Match the opening fence's length, so a shorter fence inside an example is harmless.
EXAMPLES = re.compile(
    r"^ {0,3}(?P<fence>(?P<mark>[~`])(?P=mark){2,})[^`\n]*\n.*?(?:^ {0,3}(?P=fence)(?P=mark)*[ \t]*$|\Z)"
    r"|^(?:[ \t]*>|    |\t)[^\n]*|<!--.*?(?:-->|\Z)"
    r"|<(?P<tag>blockquote|code|pre)\b[^>]*>.*?</(?P=tag)>"
    r"|(?<!`)(?P<ticks>`+)(?!`).*?(?<!`)(?P=ticks)(?!`)"
    r"""|"[^"\n]*"|“[^”\n]*”|(?<!\w)'[^'\n]*'(?!\w)|‘[^’\n]*’""", re.I | re.M | re.S)
WAITS_FOR_A_PERSON = {"needs:user", "needs:maintainer", "needs:decision", "needs:design"}


def links(*texts: str) -> tuple[set[int], set[int], list[str]]:
    """Read each message separately so an unfinished example cannot hide another commit."""
    closes, stays, missing, hedged = set(), set(), set(), set()
    for text in texts:
        text = EXAMPLES.sub(".", text.replace("\r\n", "\n"))
        for found in LINK.finditer(text):
            address, number = found["address"], int(found["number"])
            if address:
                stays.add(number)
            else:
                closes.add(number)
                if found["hedge"]:
                    hedged.add(number)
            end = found.end()
            while more := MORE.match(text, end):
                (stays if address else missing).add(int(more["number"]))
                end = more.end()
    missing -= closes | stays
    mistakes = [f"Words like 'not' or 'partly' do not cancel a closing keyword. Write `Addresses #{n}`."
                for n in sorted(hedged)]
    mistakes += [f"#{n} needs its own keyword. Write `Closes #{n}` for a full fix."
                 for n in sorted(missing)]
    return closes, (stays | missing) - closes, mistakes


def unfinished(issue: dict) -> str | None:
    """Why no pull request should close this issue."""
    labels = {label["name"].casefold() for label in issue["labels"]}
    kind = (issue.get("type") or {}).get("name", "").casefold()
    if (kind == "epic" or labels & {"kind:epic", "epic"} or
            re.match(r"\s*(?:\w[\w.-]*:\s*)?(?:\[epic\]|epic:)", issue["title"], re.I)):
        return "is an epic"
    if waits := labels & WAITS_FOR_A_PERSON:
        return f"is labelled {', '.join(sorted(waits))}"
    parts = issue.get("sub_issues_summary")
    if parts is None:
        children = bot_issues.api_pages(f"issues/{issue['number']}/sub_issues")
        has_open = any(child["state"] == "open" for child in children)
    else:
        has_open = parts["total"] > parts["completed"]
    if has_open:
        return "has open sub-issues"
    return None


def check(number: int) -> tuple[list[str], list[str]]:
    pull = bot_issues.api(f"pulls/{number}")
    base = pull["base"]
    # The PR commits endpoint stops at 250 even with pagination.
    if pull.get("commits", 0) > 250:
        commits = bot_issues.api_pages(f"compare/{base['sha']}...{pull['head']['sha']}", "commits")
    else:
        commits = bot_issues.api_pages(f"pulls/{number}/commits")
    closes, stays, mistakes = links(pull["body"] or "", *(c["commit"]["message"] for c in commits))
    if closes and base["ref"] != base["repo"]["default_branch"]:
        mistakes.append("Closing keywords have no effect until the PR targets the default branch.")
        stays.update(closes)
        closes.clear()

    # Only emit numbers and our own words. Titles and branch names can contain markup.
    effects = []
    for n in sorted(closes):
        try:
            issue = bot_issues.api(f"issues/{n}")
        except subprocess.CalledProcessError as error:
            response = json.loads(error.stdout or "{}")
            if str(response.get("status")) != "404" and response.get("message") != "Not Found":
                raise
            mistakes.append(f"Issue #{n} was not found. Check the number.")
            continue
        if "pull_request" in issue:
            mistakes.append(f"#{n} is a pull request. Use the issue number instead.")
        elif issue["state"] == "closed":
            effects.append(f"#{n} is already closed")
        else:
            effects.append(f"Closes #{n}")
            if why := unfinished(issue):
                mistakes.append(f"#{n} {why}. Write `Addresses #{n}` and say what remains.")
    effects += [f"Leaves #{n} open" for n in sorted(stays)]
    return effects, mistakes


def main() -> int:
    try:
        effects, mistakes = check(int(sys.argv[1]))
    except (subprocess.CalledProcessError, json.JSONDecodeError):
        lines = ["Could not read the pull request or its issues from GitHub."]
        status = 2
    else:
        lines = effects or ["Closes no issue"]
        lines += [f"Mistake: {m}" for m in mistakes]
        status = 1 if mistakes else 0
    print("\n".join(lines))
    if summary := os.environ.get("GITHUB_STEP_SUMMARY"):
        with open(summary, "a", encoding="utf-8") as out:
            out.write("### Issues\n\n" + "".join(f"- {line}\n" for line in lines))
    return status


if __name__ == "__main__":
    sys.exit(main())
