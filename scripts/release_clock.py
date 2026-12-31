#!/usr/bin/env python3
"""Start the release train when GitHub has not started it for almost an hour.

GitHub can delay or drop scheduled runs for hours. post-merge.yml runs this after each merge, so an
active main keeps the train hourly. While a release is on its way nothing else merges, and the
train's own `again` job starts the next run.
Use --dry-run to print the decision without starting anything.
"""
from __future__ import annotations

import argparse
import subprocess
import sys
from datetime import datetime, timedelta, timezone

import main_health
from lib.bot_issues import gh

WORKFLOW = "release-train.yml"
PAUSE = timedelta(minutes=50)


def overdue(runs: list[dict], now: datetime) -> bool:
    """A run that is queued or going will do the work. Its follow-up is its own job."""
    if not runs:
        return True
    newest = runs[0]
    return newest["status"] == "completed" and now - datetime.fromisoformat(newest["created_at"]) >= PAUSE


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--dry-run", action="store_true")
    args = parser.parse_args(argv)
    try:
        if not overdue(main_health.suite_runs(WORKFLOW, limit=5), datetime.now(timezone.utc)):
            print("The release train ran within the hour or is still going.")
            return 0
        print("The release train is overdue. Starting it.")
        if not args.dry_run:
            gh("api", "-X", "POST",
               f"repos/{main_health.repository()}/actions/workflows/{WORKFLOW}/dispatches",
               "-f", "ref=main", "-f", "inputs[dry_run]=false")
    except (OSError, subprocess.SubprocessError, ValueError, TypeError, KeyError,
            main_health.Unreadable) as error:
        print(f"::error::Cannot keep the release train on time: {error}", file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main())
