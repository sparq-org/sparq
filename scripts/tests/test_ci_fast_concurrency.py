#!/usr/bin/env python3
"""A superseded ci-fast run must not hold up its replacement, and main must finish."""

import sys
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
from _yaml_seam import yaml_or_local_skip  # noqa: E402

yaml = yaml_or_local_skip()
WORKFLOW = Path(__file__).resolve().parents[2] / ".github/workflows/ci-fast.yml"


class CiFastConcurrency(unittest.TestCase):
    def setUp(self):
        self.workflow = yaml.safe_load(WORKFLOW.read_text())
        self.jobs = self.workflow["jobs"]

    def test_only_pushes_share_a_group_for_the_whole_run(self):
        """The `if: always()` aggregator keeps a superseded pull request run alive until it
        gets a runner, so a group around the run would block the replacement until then."""
        self.assertEqual(self.workflow["concurrency"], {
            "group": "ci-fast-${{ github.event_name == 'push' && github.ref || github.run_id }}",
            "cancel-in-progress": False})
        self.assertNotIn("concurrency", self.jobs["ci-fast"])

    def test_a_new_push_to_a_pull_request_replaces_every_other_job(self):
        for name, job in self.jobs.items():
            if name == "ci-fast":
                continue
            matrix = "".join(f"-${{{{ matrix.{key} }}}}" for key in job.get("strategy", {}).get("matrix", {})
                             if key not in ("include", "exclude"))
            with self.subTest(name):
                self.assertEqual(job.get("concurrency"), {
                    "group": f"ci-fast-{name}{matrix}-"
                             "${{ github.event.pull_request.number || github.run_id }}",
                    "cancel-in-progress": True})

    def test_marking_a_draft_ready_does_not_repeat_the_run(self):
        trigger = self.workflow.get("on", self.workflow.get(True))
        self.assertEqual(trigger["pull_request"]["types"], ["opened", "synchronize", "reopened"])


if __name__ == "__main__":
    unittest.main()
