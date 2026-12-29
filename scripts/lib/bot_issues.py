"""GitHub REST helpers for the scripts that keep one open issue per finding.

Dedupe reads the full list of open issues the workflow token filed, never the search
index: search lags new issues and tokenises `[]`, `=` and `/` unpredictably, so a lookup
can miss an open issue and file a duplicate. A failed or truncated listing raises, so no
caller can mistake "could not tell" for "none open".
"""
from __future__ import annotations

import json
import os
import re
import subprocess

BOT = "github-actions[bot]"


def gh(*argv: str, stdin: str | None = None) -> str:
    """Run gh and return stdout; raises CalledProcessError on failure."""
    return subprocess.run(
        ["gh", *argv], check=True, stdout=subprocess.PIPE, text=True, input=stdin
    ).stdout.strip()


def api(path: str, method: str = "GET", **fields):
    """One REST call, `path` relative to the current repository."""
    args = ["api", "-X", method, f"repos/{os.environ['GITHUB_REPOSITORY']}/{path}"]
    if fields:
        return json.loads(gh(*args, "--input", "-", stdin=json.dumps(fields)))
    return json.loads(gh(*args))


def api_pages(path: str, key: str | None = None) -> list[dict]:
    """Every item of a paginated REST list (under `key` when the page is an object)."""
    sep = "&" if "?" in path else "?"
    pages = json.loads(gh(
        "api", "--paginate", "--slurp",
        f"repos/{os.environ['GITHUB_REPOSITORY']}/{path}{sep}per_page=100",
    ))
    return [item for page in pages for item in (page[key] if key else page)]


def open_bot_issues() -> list[dict]:
    """Open issues filed by the workflow token, oldest first.

    Restricted to that author because anyone can open an issue on a public repository, and
    a look-alike title or marker must not capture a lane's reports.
    """
    items = api_pages("issues?state=open&creator=github-actions%5Bbot%5D")
    return sorted(
        (i for i in items if i["user"]["login"] == BOT and "pull_request" not in i),
        key=lambda i: i["number"],
    )


def fence(text: str) -> str:
    """`text` in a code fence longer than any backtick run inside it, so it cannot escape."""
    longest = max((len(run) for run in re.findall("`+", text)), default=0)
    ticks = "`" * max(3, longest + 1)
    return f"{ticks}text\n{text}\n{ticks}"
