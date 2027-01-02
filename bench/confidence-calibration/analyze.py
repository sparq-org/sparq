#!/usr/bin/env python3
"""Measure whether the confidence of findings is calibrated, by the plan in PREREG.md.

    analyze.py sheet FINDINGS                  the sheet for the auditor, without confidences
    analyze.py score FINDINGS SHEET --population NAME [--append]

FINDINGS is the JSON result of findings.rq. `--append` adds the report to RESULTS.md.
"""

from __future__ import annotations

import argparse
import csv
import datetime
import hashlib
import json
import math
import re
import sys
import tomllib
from bisect import bisect_right
from decimal import Decimal
from pathlib import Path

HERE = Path(__file__).resolve().parent
PLAN = HERE / "PREREG.md"
RESULTS = HERE / "RESULTS.md"
COLUMNS = ["finding", "title", "statement", "source", "place", "label", "auditor"]
LABELS = {"correct", "incorrect", "undecidable"}
#: The 97.5 % point of the normal distribution: a two-sided interval of 95 %.
Z = 1.959963984540054
NO_CLAIM = "No calibrated-confidence claim."


def sha256(data: bytes) -> str:
    return hashlib.sha256(data).hexdigest()


def plan() -> dict:
    """The numbers of the plan. PREREG.md is the only place that has them."""
    [block] = re.findall(r"^```toml\n(.*?)^```$", PLAN.read_text(encoding="utf-8"), re.M | re.S)
    return tomllib.loads(block)


def read_findings(path: Path) -> list[dict]:
    """The rows of a SPARQL JSON result, checked."""
    rows = [{name: cell["value"] for name, cell in row.items()}
            for row in json.loads(path.read_text(encoding="utf-8"))["results"]["bindings"]]
    seen = set()
    for row in rows:
        row["confidence"] = Decimal(row["confidence"])
        if not row["confidence"].is_finite() or not 0 <= row["confidence"] <= 1:
            sys.exit(f"{row['finding']}: the confidence {row['confidence']} is not between 0 and 1")
        if row["finding"] in seen:
            sys.exit(f"{row['finding']}: two rows; a finding needs one confidence and one source")
        seen.add(row["finding"])
    return rows


def sample(findings: list[dict], rules: dict) -> list[dict]:
    """At most a fixed number of findings per source, in an order that only the seed decides."""
    taken: dict[str, int] = {}
    chosen = []
    for row in sorted(findings, key=lambda row: sha256(f"{rules['seed']} {row['finding']}".encode())):
        taken[row["source"]] = taken.get(row["source"], 0) + 1
        if taken[row["source"]] <= rules["max_findings_per_source"]:
            chosen.append(row)
    return chosen


def write_sheet(rows: list[dict], out) -> None:
    """The sheet for the auditor. The confidence is no column, so it is left out."""
    writer = csv.DictWriter(out, COLUMNS, extrasaction="ignore", restval="", lineterminator="\n")
    writer.writeheader()
    writer.writerows(rows)


def read_labels(path: Path, rows: list[dict]) -> dict[str, str]:
    """Finding -> label. The sheet must have each finding of the sample once, with a label."""
    with path.open(encoding="utf-8", newline="") as file:
        reader = csv.DictReader(file)
        if reader.fieldnames != COLUMNS:
            sys.exit(f"{path}: expected the columns written by `analyze.py sheet`")
        sheet = list(reader)
    names = [line["finding"] for line in sheet]
    expected = {row["finding"]: row for row in rows}
    if len(set(names)) != len(names) or set(names) != expected.keys():
        sys.exit(f"{path}: not the sample that `analyze.py sheet` draws from these findings")
    for line in sheet:
        row = expected[line["finding"]]
        if None in line or any(line[key] != row.get(key, "") for key in ("title", "statement", "source", "place")):
            sys.exit(f"{path}: {line['finding']}: not the sample described on this sheet")
        if line["label"] not in LABELS or not (line["auditor"] or "").strip():
            sys.exit(f"{path}: {line['finding']}: needs an auditor and one of {', '.join(sorted(LABELS))}")
    return {line["finding"]: line["label"] for line in sheet}


def wilson(correct: int, n: int) -> tuple[float, float]:
    """The 95 % Wilson score interval of a share."""
    share, spread = correct / n, Z * Z / n
    centre = (share + spread / 2) / (1 + spread)
    half = Z * math.sqrt(share * (1 - share) / n + spread / (4 * n)) / (1 + spread)
    return centre - half, centre + half


def score(rows: list[dict], labels: dict[str, str], rules: dict) -> tuple[str, str]:
    """(the verdict, the table and the reason as Markdown)."""
    edges = [Decimal(str(edge)) for edge in rules["edges"]]
    bins: list[list[dict]] = [[] for _ in edges[1:]]
    for row in rows:
        if labels[row["finding"]] != "undecidable":
            value = Decimal(str(row["confidence"]))
            bins[min(bisect_right(edges, value), len(bins)) - 1].append(row)

    lines = ["| confidence | n | mean confidence | correct | 95 % interval | |", "|---|--:|--:|--:|---|---|"]
    states, error = [], Decimal(0)
    for low, high, members in zip(edges, edges[1:], bins):
        name, n = f"{low:.2f} to {high:.2f}", len(members)
        if n == 0:
            lines.append(f"| {name} | 0 | | | | not judged |")
            continue
        # Keep the decimal sum for the error threshold. Wilson intervals use floats.
        total = sum(Decimal(str(row["confidence"])) for row in members)
        confidence = float(total / n)
        correct = sum(labels[row["finding"]] == "correct" for row in members)
        lower, upper = wilson(correct, n)
        nearest = max(lower - confidence, confidence - upper, 0)
        farthest = max(confidence - lower, upper - confidence)
        if n < rules["min_labels_per_bin"]:
            state = "not judged"
        else:
            state = ("off" if nearest > rules["tolerance"]
                     else "within" if farthest <= rules["tolerance"] else "undecided")
            states.append((state, name))
            error += abs(total - correct)
        lines.append(f"| {name} | {n} | {confidence:.3f} | {correct / n:.3f} "
                     f"| {lower:.3f} to {upper:.3f} | {state} |")

    undecidable = sum(label == "undecidable" for label in labels.values())
    judged = sum(len(b) for b in bins if len(b) >= rules["min_labels_per_bin"])
    error = error / judged if judged else Decimal(0)
    kinds = {state for state, _ in states}
    if undecidable > rules["max_undecidable"] * len(rows):
        verdict, why = "INSUFFICIENT DATA", f"{undecidable} of {len(rows)} findings are undecidable."
    elif len(states) < rules["min_bins"]:
        verdict, why = "INSUFFICIENT DATA", (
            f"{len(states)} bins have {rules['min_labels_per_bin']} labels; "
            f"the plan needs {rules['min_bins']}.")
    elif "off" in kinds or error > Decimal(str(rules["max_calibration_error"])):
        verdict, why = "NOT CALIBRATED", f"Calibration error {error:.3f}."
    elif "undecided" in kinds:
        verdict, why = "INCONCLUSIVE", f"Calibration error {error:.3f}, but an interval is too wide."
    else:
        verdict, why = "PASS", f"Calibration error {error:.3f}. Holds for confidences {', '.join(n for _, n in states)}."
    lines += ["", f"{len(rows)} findings in the sample, {undecidable} undecidable.", "",
              f"**{verdict}.** {why}" + ("" if verdict == "PASS" else f" {NO_CLAIM}")]
    return verdict, "\n".join(lines)


def entry(population: str, body: str, findings: Path, sheet: Path, rows: list[dict], before: str) -> str:
    """One entry of RESULTS.md. `Above` makes a later change to an earlier entry visible."""
    names = "\n".join(sorted(row["finding"] for row in rows)).encode()
    return f"""
## {datetime.date.today().isoformat()}: {population}

- Above: `{sha256(before.encode())}`
- Plan: `{sha256(PLAN.read_bytes())}`
- Findings: `{sha256(findings.read_bytes())}`
- Sheet: `{sha256(sheet.read_bytes())}`
- Sample: `{sha256(names)}`

{body}
"""


def broken_entries(text: str, plan_checksum: str, *, previous: str = "") -> list[str]:
    """What is wrong with the entries of RESULTS.md."""
    errors = []
    if (not text.startswith(previous)
            or (previous and text != previous and not text[len(previous):].startswith("\n## "))):
        errors.append("previous results changed")
    samples = re.findall(r"^- Sample: `(\w+)`$", text, re.M)
    if len(set(samples)) != len(samples):
        errors.append("a sample has two verdicts")
    starts = [match.start() - 1 for match in re.finditer(r"^## ", text, re.M)]
    for start, end in zip(starts, [*starts[1:], len(text)]):
        part, title = text[start:end], text[start:end].strip().splitlines()[0]
        if f"- Above: `{sha256(text[:start].encode())}`" not in part:
            errors.append(f"{title}: the text above it has changed")
        if f"- Plan: `{plan_checksum}`" not in part:
            errors.append(f"{title}: PREREG.md has changed since")
    return errors


def main(argv: list[str] | None = None) -> int:
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    sub = ap.add_subparsers(dest="command", required=True)
    for name in ("sheet", "score"):
        sub.add_parser(name).add_argument("findings", type=Path)
    sub.choices["score"].add_argument("sheet", type=Path)
    sub.choices["score"].add_argument("--population", required=True, help="whose confidences these are")
    sub.choices["score"].add_argument("--append", action="store_true", help="add the report to RESULTS.md")
    args = ap.parse_args(argv)

    rules = plan()
    rows = sample(read_findings(args.findings), rules)
    if args.command == "sheet":
        write_sheet(rows, sys.stdout)
        needed = rules["min_bins"] * rules["min_labels_per_bin"]
        if len(rows) < needed:
            print(f"{len(rows)} findings in the sample. Fewer than {needed} always give "
                  f"INSUFFICIENT DATA, whatever the labels are.", file=sys.stderr)
        return 0

    _, body = score(rows, read_labels(args.sheet, rows), rules)
    before = RESULTS.read_text(encoding="utf-8")
    text = entry(args.population, body, args.findings, args.sheet, rows, before)
    if args.append:
        if any(row["finding"].startswith("urn:example:") for row in rows):
            sys.exit("these are made-up findings: not for RESULTS.md")
        if errors := broken_entries(before + text, sha256(PLAN.read_bytes())):
            sys.exit("\n".join(errors))
        with RESULTS.open("a", encoding="utf-8") as file:
            file.write(text)
    print(text.strip())
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
