#!/usr/bin/env python3
"""A swallowed failure on a lane that runs only after a merge has to be seen somewhere.

`continue-on-error` hides a failure from the run: it concludes `success`, and
`scripts/main_health.py` reads the lane as passing. No row of `gui.yml`'s desktop matrix may
do that. The advisory site suites may, as long as the job itself records the failure, because
`scripts/nightly_alert.py` opens an issue for it.
"""
from __future__ import annotations

import json
from pathlib import Path
import sys
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parent))
from _yaml_seam import yaml_or_local_skip  # noqa: E402

yaml = yaml_or_local_skip()

ROOT = Path(__file__).resolve().parents[2]
GUI = ROOT / ".github/workflows/gui.yml"
REGISTRY = ROOT / ".github/advisory-registry.json"
DESKTOP_ROWS = {"arm64-darwin", "x64-darwin", "x64-linux", "arm64-linux", "win-x64"}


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


class DesktopRows(unittest.TestCase):
    def setUp(self):
        self.job = yaml.safe_load(GUI.read_text(encoding="utf-8"))["jobs"]["tauri-build"]

    def test_every_platform_of_the_release_is_built(self):
        rows = {row["label"] for row in self.job["strategy"]["matrix"]["include"]}
        self.assertEqual(rows, DESKTOP_ROWS)

    def test_no_row_swallows_its_failure(self):
        self.assertNotIn("continue-on-error", self.job)
        self.assertEqual([s for s in self.job["steps"] if "continue-on-error" in s], [])

    def test_no_row_is_called_or_declared_advisory(self):
        self.assertNotIn("advisory", self.job["name"])
        jobs = json.loads(REGISTRY.read_text(encoding="utf-8"))["jobs"].values()
        self.assertEqual([j for j in jobs if j["job_id"] == "tauri-build"], [])


if __name__ == "__main__":
    unittest.main(verbosity=2)
