#!/usr/bin/env python3
"""bench/confidence-calibration/analyze.py: the sample, the sheet, the verdicts, the results file.

Run:  python3 scripts/tests/test_confidence_calibration.py
"""
from __future__ import annotations

import contextlib
import csv
import importlib.util
import io
import json
import os
import subprocess
from pathlib import Path
import tempfile
import unittest
from unittest.mock import patch

HARNESS = Path(__file__).resolve().parents[2] / "bench" / "confidence-calibration"
spec = importlib.util.spec_from_file_location("analyze", HARNESS / "analyze.py")
analyze = importlib.util.module_from_spec(spec)
spec.loader.exec_module(analyze)
RULES = analyze.plan()


def data(*bins: tuple[float, int, int], undecidable: int = 0) -> tuple[list[dict], dict[str, str]]:
    """Findings and labels: for each bin (confidence, labels, correct ones)."""
    rows, labels = [], {}
    for confidence, n, correct in bins:
        for i in range(n):
            name = f"urn:example:{confidence}:{i}"
            rows.append({"finding": name, "confidence": confidence, "source": name})
            labels[name] = "correct" if i < correct else "incorrect"
    for i in range(undecidable):
        name = f"urn:example:undecidable:{i}"
        rows.append({"finding": name, "confidence": 0.95, "source": name})
        labels[name] = "undecidable"
    return rows, labels


def verdict(*bins: tuple[float, int, int], undecidable: int = 0) -> str:
    kind, body = analyze.score(*data(*bins, undecidable=undecidable), RULES)
    # A claim is possible only after a pass.
    assert (analyze.NO_CLAIM in body) == (kind != "PASS"), body
    return kind


class Verdicts(unittest.TestCase):
    GOOD = (0.5, 400, 200), (0.75, 400, 300), (0.95, 400, 380)

    def test_calibrated(self):
        self.assertEqual(verdict(*self.GOOD), "PASS")

    def test_too_few_labels_or_bins(self):
        self.assertEqual(verdict((0.5, 99, 50), *self.GOOD[1:]), "INSUFFICIENT DATA")
        self.assertEqual(verdict(*self.GOOD[1:]), "INSUFFICIENT DATA")
        self.assertEqual(verdict(), "INSUFFICIENT DATA")

    def test_two_confidences_in_one_bin_are_one_bin(self):
        self.assertEqual(verdict((0.7, 400, 280), (0.75, 400, 300), (0.95, 400, 380)), "INSUFFICIENT DATA")

    def test_too_many_undecidable(self):
        self.assertEqual(verdict(*self.GOOD, undecidable=63), "PASS")  # 63 of 1,263 is below 5 %
        self.assertEqual(verdict(*self.GOOD, undecidable=64), "INSUFFICIENT DATA")

    def test_one_bin_is_off(self):
        # 200 of 400 is far below 0.75, and 360 of 400 far above 0.5.
        self.assertEqual(verdict(self.GOOD[0], (0.75, 400, 200), self.GOOD[2]), "NOT CALIBRATED")
        self.assertEqual(verdict((0.5, 400, 360), *self.GOOD[1:]), "NOT CALIBRATED")

    def test_a_small_bin_that_is_off_fails_a_large_set(self):
        # The calibration error is far below the limit here: only the bin itself shows it.
        good = [(c, 4000, round(4000 * c)) for c in (0.5, 0.95)]
        self.assertEqual(verdict(*good, (0.75, 100, 50)), "NOT CALIBRATED")

    def test_labels_of_bins_that_are_not_judged_do_not_dilute_the_error(self):
        off = [(c, 400, round(400 * (c - 0.0525))) for c in (0.5, 0.75, 0.95)]
        self.assertEqual(verdict(*off, (0.1, 99, 10)), "NOT CALIBRATED")

    def test_every_bin_within_but_the_error_is_too_large(self):
        n = 4000
        off = [(c, n, round(n * (c - 0.07))) for c in (0.5, 0.75, 0.95)]
        self.assertEqual(verdict(*off), "NOT CALIBRATED")
        self.assertEqual(verdict(*[(c, n, round(n * (c - 0.04))) for c in (0.5, 0.75, 0.95)]), "PASS")

    def test_exactly_the_calibration_limit_is_allowed(self):
        # Each bin is off by exactly 0.05. One more wrong answer crosses the limit.
        middle = (0.50, 4000, 2200)
        high = (0.75, 4000, 3200)
        self.assertEqual(verdict((0.25, 4000, 800), middle, high), "PASS")
        self.assertEqual(verdict((0.25, 4000, 799), middle, high), "NOT CALIBRATED")

    def test_an_interval_that_is_too_wide_does_not_pass(self):
        self.assertEqual(verdict((0.5, 100, 52), *self.GOOD[1:]), "INCONCLUSIVE")

    def test_a_bin_that_is_not_judged_does_not_change_the_verdict(self):
        self.assertEqual(verdict(*self.GOOD, (0.1, 99, 99)), "PASS")

    def test_edges_belong_to_the_bin_above_except_one(self):
        for confidence, place in ((0.0, 0), (0.8, 3), (0.9, 4), (1.0, 4)):
            body = analyze.score(*data((confidence, 3, 3)), RULES)[1]
            counts = [line.split("|")[2].strip() for line in body.splitlines()[2:7]]
            self.assertEqual(counts, ["3" if i == place else "0" for i in range(5)], confidence)

    def test_wilson_interval(self):
        for (correct, n), expected in (((0, 10), (0.0, 0.2775)), ((50, 100), (0.4038, 0.5962)),
                                       ((95, 100), (0.8882, 0.9785))):
            for got, want in zip(analyze.wilson(correct, n), expected):
                self.assertAlmostEqual(got, want, places=4)


class SheetAndResults(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.dir = Path(tmp.name)
        self.results = self.dir / "RESULTS.md"
        self.results.write_text("# Results\n")

    def findings(self, rows: list[dict]) -> Path:
        path = self.dir / "findings.json"
        cells = [{name: {"value": str(value)} for name, value in row.items()} for row in rows]
        path.write_text(json.dumps({"results": {"bindings": cells}}))
        return path

    def run_main(self, *args: object) -> str:
        out = io.StringIO()
        with (patch.object(analyze, "RESULTS", self.results), contextlib.redirect_stdout(out),
              contextlib.redirect_stderr(io.StringIO())):
            self.assertEqual(analyze.main([str(arg) for arg in args]), 0)
        return out.getvalue()

    def refused(self, *args: object) -> str:
        with self.assertRaises(SystemExit) as caught:
            self.run_main(*args)
        return str(caught.exception)

    def filled(self, findings: Path, label=lambda line: "correct") -> Path:
        lines = list(csv.DictReader(io.StringIO(self.run_main("sheet", findings))))
        path = self.dir / "sheet.csv"
        with path.open("w", newline="") as file:
            writer = csv.DictWriter(file, analyze.COLUMNS)
            writer.writeheader()
            writer.writerows(line | {"label": label(line), "auditor": "somebody"} for line in lines)
        return path

    def test_the_sheet_hides_the_confidence_and_limits_each_source(self):
        rows = [{"finding": f"urn:f:{i}", "confidence": 0.123, "source": f"urn:s:{i % 2}"} for i in range(40)]
        sheet = self.run_main("sheet", self.findings(rows))
        self.assertNotIn("0.123", sheet)
        self.assertNotIn("confidence", sheet)
        lines = list(csv.DictReader(io.StringIO(sheet)))
        self.assertEqual(sorted(line["source"] for line in lines), ["urn:s:0"] * 5 + ["urn:s:1"] * 5)
        # Only the seed decides which ones, not the order of the export.
        self.assertNotEqual(analyze.sample(rows, RULES), analyze.sample(rows, RULES | {"seed": "another"}))
        self.assertEqual(sheet, self.run_main("sheet", self.findings(rows[::-1])))

    def test_wrong_findings_are_refused(self):
        row = {"finding": "urn:f", "confidence": 0.5, "source": "urn:s"}
        self.assertIn("two rows", self.refused("sheet", self.findings([row, row | {"source": "urn:t"}])))
        for wrong in (1.01, -0.1, "nan"):
            self.assertIn("not between", self.refused("sheet", self.findings([row | {"confidence": wrong}])))

    def test_a_sheet_with_a_gap_is_refused(self):
        rows, _ = data((0.5, 3, 0))
        findings = self.findings(rows)
        sheet = self.filled(findings)
        good = sheet.read_text()
        lines = good.splitlines(keepends=True)
        for text, reason in (("".join(lines[:-1]), "not the sample"), (good + lines[1], "not the sample"),
                             (good.replace("correct", "", 1), "needs an auditor"),
                             (good.replace("correct", "yes", 1), "needs an auditor"),
                             (good.replace("somebody", " ", 1), "needs an auditor")):
            sheet.write_text(text)
            self.assertIn(reason, self.refused("score", findings, sheet, "--population", "x"))

    def test_the_sheet_must_describe_the_same_evidence(self):
        row = {"finding": "urn:f", "title": "A", "statement": "Claim", "source": "urn:s",
               "place": "page 1", "confidence": 0.5}
        sheet = self.filled(self.findings([row]))
        for key in ("title", "statement", "source", "place"):
            with self.subTest(key=key):
                changed = self.findings([row | {key: "different"}])
                self.assertIn("not the sample", self.refused("score", changed, sheet, "--population", "x"))

    def test_the_last_entry_cannot_be_changed_or_removed(self):
        first = self.results.read_text()
        rows = [{"finding": "urn:f", "source": "urn:s", "confidence": 0.5}]
        findings = self.findings(rows)
        self.run_main("score", findings, self.filled(findings), "--population", "x", "--append")
        last = self.results.read_text()
        plan = analyze.sha256(analyze.PLAN.read_bytes())
        self.assertEqual(analyze.broken_entries(last, plan, previous=first), [])
        for edited in (last.replace("INSUFFICIENT DATA", "PASS"), first, last[:-1], last + "amended"):
            with self.subTest(edited=edited):
                self.assertIn("previous results changed", analyze.broken_entries(edited, plan, previous=last))

    def test_results_only_grow_and_a_sample_counts_once(self):
        for name in ("a", "b"):
            rows = [{"finding": f"urn:{name}:{i}", "confidence": 0.9, "source": "urn:s"} for i in range(3)]
            findings = self.findings(rows)
            args = "score", findings, self.filled(findings), "--population", name
            self.run_main(*args)
            before = self.results.read_text()
            self.run_main(*args, "--append")
            self.assertTrue(self.results.read_text().startswith(before))
            self.assertIn("two verdicts", self.refused(*args, "--append"))
        text, checksum = self.results.read_text(), analyze.sha256(analyze.PLAN.read_bytes())
        self.assertEqual(text.count("INSUFFICIENT DATA"), 2)
        self.assertEqual(analyze.broken_entries(text, checksum), [])
        self.assertIn(": b: the text above", analyze.broken_entries(text.replace("INSUFFICIENT DATA", "PASS", 1), checksum)[0])
        self.assertEqual(len(analyze.broken_entries(text, "0")), 2)

    def test_the_committed_fixture_has_too_few_labels(self):
        args = "score", HARNESS / "fixtures/small-findings.json", HARNESS / "fixtures/small-sheet.csv"
        report = self.run_main(*args, "--population", "made up")
        self.assertIn("**INSUFFICIENT DATA.**", report)
        self.assertIn("| 0.90 to 1.00 | 8 | 0.950 | 0.750 |", report)
        self.assertIn("made-up", self.refused(*args, "--population", "made up", "--append"))
        self.assertEqual(self.results.read_text(), "# Results\n")

    def test_a_larger_set_gets_a_verdict_from_the_command(self):
        rows = [{"finding": f"urn:f:{c}:{i}", "confidence": c, "source": f"urn:s:{c}:{i}"}
                for c in (0.5, 0.7, 0.95) for i in range(300)]
        findings = self.findings(rows)
        wrong = {0.5: 150, 0.7: 90, 0.95: 15}
        def label(line):
            _, _, confidence, i = line["finding"].split(":")
            return "incorrect" if int(i) < wrong[float(confidence)] else "correct"
        args = "--population", "made up"
        self.assertIn("**PASS.**", self.run_main("score", findings, self.filled(findings, label), *args))
        self.assertIn("**NOT CALIBRATED.**", self.run_main("score", findings, self.filled(findings), *args))

    def test_the_committed_results_are_unchanged(self):
        text = analyze.RESULTS.read_bytes().decode("utf-8")
        previous = ""
        if os.environ.get("GITHUB_EVENT_NAME") == "pull_request":
            # The first parent of the tested merge is main, including on a CI refresh.
            # The first PR adding the harness has no results file on that parent.
            root = HARNESS.parents[1]
            path = analyze.RESULTS.relative_to(root).as_posix()
            if subprocess.check_output(["git", "ls-tree", "HEAD^1", "--", path], cwd=root):
                previous = subprocess.check_output(["git", "show", f"HEAD^1:{path}"], cwd=root).decode("utf-8")
        self.assertEqual(analyze.broken_entries(text, analyze.sha256(analyze.PLAN.read_bytes()),
                                                previous=previous), [])


if __name__ == "__main__":
    unittest.main()
