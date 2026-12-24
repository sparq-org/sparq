#!/usr/bin/env python3
"""Condense a `rust-dependency-graphs.py watch-advisories` report into an issue body.

The raw report prints advisory text and dependency trees once per lockfile. That is
far over GitHub's issue size limit, and over what one environment variable can hold,
so dependency-monitoring.yml passes the report as a file and posts one row per
finding. The full report stays in the job log.
"""
from __future__ import annotations

import argparse
from pathlib import Path
import re

LIMIT = 60_000  # GitHub rejects issue bodies over 65,536 characters.
GRAPH = re.compile(r"^Dependency graph: (\S+) \(")
FINDING = re.compile(r"^error\[([\w-]+)\]: (.+)$")
PACKAGE = re.compile(r"^\s*\d+ │ (\S+ \d\S*) \S+\+")
ADVISORY = re.compile(r"^\s*├ ID: (\S+)$")
# A graph that could not be checked at all, from cargo, cargo-deny or our own script.
FAILURE = re.compile(r"^(?:ERROR|error): .+$")


def parse(report: str) -> tuple[list[dict], list[str]]:
    findings: list[dict] = []
    failures: list[str] = []
    graph, current = "unknown", {}
    for line in report.splitlines():
        if match := GRAPH.match(line):
            graph, current = match[1], {}
        elif match := FINDING.match(line):
            current = {"graph": graph, "kind": match[1], "title": match[2], "package": "", "id": ""}
            findings.append(current)
        elif re.match(r"^\w+\[", line):
            current = {}  # A warning or note: its lines describe no finding.
        elif FAILURE.match(line):
            failures.append(f"{graph}: {line}")
        elif current and not current["package"] and (match := PACKAGE.match(line)):
            current["package"] = match[1]
        elif current and not current["id"] and (match := ADVISORY.match(line)):
            current["id"] = match[1]
    return findings, list(dict.fromkeys(failures))  # cargo-deny repeats the cause.


def cell(text: str) -> str:
    # Advisory titles are third-party text: no table breaks, markup or mentions.
    return text.replace("|", "\\|").replace("<", "&lt;").replace("@", "@\u200b")


def render(report: str, run_url: str, limit: int = LIMIT) -> str:
    findings, failures = parse(report)
    rows: dict[tuple, list[str]] = {}
    for f in findings:
        # The advice on a yanked crate depends on the graph. Keep one row for all.
        title = "yanked from the registry" if f["kind"] == "yanked" else f["title"]
        graphs = rows.setdefault((f["package"], f["id"] or f["kind"], title), [])
        if f["graph"] not in graphs:
            graphs.append(f["graph"])
    lines = [
        "`cargo deny check advisories` reported one or more findings on the scheduled "
        "dependency-monitoring run.",
        "",
        f"The full report is in the job log: {run_url}",
        "",
    ]
    footer = [
        "",
        "_This issue is maintained idempotently by `.github/workflows/dependency-monitoring.yml`._",
    ]
    entries = [f"- Not checked: `{failure[:500]}`" for failure in failures]
    if entries:
        entries.append("")
    if rows:
        entries += ["| Crate | Finding | Summary | Lockfile of |", "| --- | --- | --- | --- |"]
        for (package, finding, title), graphs in sorted(rows.items()):
            where = ", ".join(f"`{g}`" for g in graphs)
            entries.append(f"| `{package}` | {finding} | {cell(title)} | {where} |")
    if not entries:
        entries = ["No finding could be read from the report. See the job log."]

    room = limit - len("\n".join(lines + footer)) - 100  # For the notice below.
    kept = []
    for i, entry in enumerate(entries):
        room -= len(entry) + 1
        if room < 0:
            kept += ["", f"_{len(entries) - i} more lines are only in the job log._"]
            break
        kept.append(entry)
    return "\n".join(lines + kept + footer) + "\n"


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("report", type=Path)
    parser.add_argument("--run-url", required=True)
    args = parser.parse_args()
    print(render(args.report.read_text(encoding="utf-8", errors="replace"), args.run_url), end="")


if __name__ == "__main__":
    main()
