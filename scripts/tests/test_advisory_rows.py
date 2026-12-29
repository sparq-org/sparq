#!/usr/bin/env python3
"""Which rows of `gui.yml`'s desktop matrix may still swallow a failure.

`continue-on-error` on a lane that no longer runs on pull requests hides a failure from
everybody: the run concludes `success`, so no issue opens and `scripts/main_health.py`
reads the lane as passing. Which rows may keep it is therefore an evidence question, and
the two expressions in `gui.yml` are the answer. They are written twice — once to decide
whether the row swallows its failure, once to decide whether its name says `advisory` — and
if they ever disagree, the job either gates while claiming to be advisory (the #3773 trap)
or claims to gate while swallowing. These tests keep them equal, and keep the advisory
registry keyed to the live name.
"""
from __future__ import annotations

import json
from pathlib import Path
import re
import unittest

import yaml

ROOT = Path(__file__).resolve().parents[2]
GUI = ROOT / ".github/workflows/gui.yml"
REGISTRY = ROOT / ".github/advisory-registry.json"
# The rows still allowed to swallow a failure, and why. Evidence: every job's outcomes over
# the main runs surveyed for this change, recorded in the pull request text.
ADVISORY_ROWS = {
    "arm64-darwin": "produced no verdict at all on main in the surveyed window — the "
                    "runner image it asks for was retired, so there is no evidence either "
                    "way; re-assess once the macos-15 move gives it real runs",
    "x64-darwin": "its one observed failure was the toolchain-install step rather than the "
                  "build, which is the flake class that would red main for no code reason",
}
GATING_ROWS = {"x64-linux", "arm64-linux", "win-x64"}


def job() -> dict:
    return yaml.safe_load(GUI.read_text(encoding="utf-8"))["jobs"]["tauri-build"]


def labels_in(expression: str) -> set[str]:
    """Every row label an expression compares against."""
    return set(re.findall(r"matrix\.label == '([^']+)'", expression))


class AdvisorySiteSuites(unittest.TestCase):
    def test_a_failure_reaches_the_job_so_it_can_open_an_issue(self):
        # A step-level `continue-on-error` records the job as passed, and
        # scripts/nightly_alert.py reads job conclusions.
        for name in ("site-visual", "site-e2e-hero"):
            with self.subTest(name):
                path = ROOT / f".github/workflows/{name}.yml"
                (lane,) = yaml.safe_load(path.read_text(encoding="utf-8"))["jobs"].values()
                self.assertIs(lane["continue-on-error"], True)
                self.assertEqual([s for s in lane["steps"] if "continue-on-error" in s], [])


class AdvisoryRows(unittest.TestCase):
    def test_the_matrix_holds_exactly_the_rows_this_file_classifies(self):
        rows = {row["label"] for row in job()["strategy"]["matrix"]["include"]}
        self.assertEqual(rows, set(ADVISORY_ROWS) | GATING_ROWS, rows)

    def test_continue_on_error_names_exactly_the_advisory_rows(self):
        expression = str(job()["continue-on-error"])
        self.assertEqual(labels_in(expression), set(ADVISORY_ROWS), expression)
        # An unconditional `true` would swallow every row's failure again.
        self.assertNotIn("true", expression.replace("matrix.label", ""))

    def test_the_job_name_says_advisory_for_exactly_those_rows(self):
        name = job()["name"]
        self.assertEqual(labels_in(name), set(ADVISORY_ROWS), name)
        self.assertIn(", advisory", name)
        # A row that gates must not carry the token: since #3773 the token alone does not
        # make a job non-gating, so a gating job called advisory misleads every reader.
        self.assertIn("|| ''", name, name)

    def test_the_two_expressions_cannot_drift(self):
        self.assertEqual(labels_in(str(job()["continue-on-error"])),
                         labels_in(job()["name"]))

    def test_the_rows_are_named_by_label_not_by_runner_image(self):
        # macos-14 was retired under this matrix. Keying the decision on the image would
        # have promoted a row silently the moment someone renamed it.
        for expression in (str(job()["continue-on-error"]), job()["name"]):
            self.assertNotIn("matrix.os", expression)
            for image in ("macos", "ubuntu", "windows"):
                self.assertNotIn(image, expression)

    def test_every_advisory_row_carries_a_reason(self):
        for label, reason in ADVISORY_ROWS.items():
            with self.subTest(row=label):
                self.assertGreater(len(reason), 40, label)

    def test_the_registry_entry_is_keyed_to_the_live_name(self):
        # check-advisory-registry.py enforces this too (C4); here it fails with the reason
        # rather than as one of eighteen entries.
        registry = json.loads(REGISTRY.read_text(encoding="utf-8"))
        entries = registry["jobs"] if "jobs" in registry else registry
        entry = entries.get(job()["name"])
        self.assertIsNotNone(entry, "no registry entry matches tauri-build's current name")
        self.assertEqual(entry["job_id"], "tauri-build")
        for row in ADVISORY_ROWS:
            self.assertIn(row, entry["promotion_criteria"],
                          "the criterion must say what each remaining advisory row needs")


if __name__ == "__main__":
    unittest.main(verbosity=2)
