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
        """One group around the whole run would make a replacement wait for the run it
        supersedes before it could even queue its own jobs."""
        self.assertEqual(self.workflow["concurrency"], {
            "group": "ci-fast-${{ github.event_name == 'push' && github.ref || github.run_id }}",
            "cancel-in-progress": False})

    def test_a_new_push_to_a_pull_request_replaces_the_required_job(self):
        """`ci-fast` is the job that does the work on a pull request, so a new push must
        replace it; on every other event the expression is the run id, a group of one, so
        the aggregator is never cancelled while it waits for the jobs it reports."""
        self.assertEqual(self.jobs["ci-fast"]["concurrency"], {
            "group": "ci-fast-gate-${{ github.event.pull_request.number || github.run_id }}",
            "cancel-in-progress": True})

    def test_mains_own_jobs_are_grouped_per_run(self):
        """They carry `if: github.event_name != 'pull_request'`, so they never have a
        pull request to be replaced for; a per-run group keeps one main run intact while
        the workflow-level group holds the next one back."""
        for name, job in self.jobs.items():
            if name == "ci-fast":
                continue
            matrix = "".join(f"-${{{{ matrix.{key} }}}}" for key in job.get("strategy", {}).get("matrix", {}))
            with self.subTest(name):
                self.assertEqual(job["if"], "github.event_name != 'pull_request'")
                self.assertEqual(job.get("concurrency"), {
                    "group": f"ci-fast-{name}{matrix}-${{{{ github.run_id }}}}",
                    "cancel-in-progress": True})

    def test_marking_a_draft_ready_does_not_repeat_the_run(self):
        trigger = self.workflow.get("on", self.workflow.get(True))
        self.assertEqual(trigger["pull_request"]["types"], ["opened", "synchronize", "reopened"])


if __name__ == "__main__":
    unittest.main()
