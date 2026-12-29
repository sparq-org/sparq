#!/usr/bin/env python3
"""A superseded `ci-fast` run must not hold up its replacement, and main must finish.

The two legs now live in two files, which is what makes the concurrency simple enough to
state in one line each: `ci-fast.yml` cancels its predecessor because a new push to a
pull request makes the old answer worthless, and `ci-main.yml` never cancels because the
run already reporting on main is the one the merge script reads.
"""

import sys
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
from _yaml_seam import yaml_or_local_skip  # noqa: E402

yaml = yaml_or_local_skip()
WORKFLOWS = Path(__file__).resolve().parents[2] / ".github/workflows"
GATE = WORKFLOWS / "ci-fast.yml"
MAIN = WORKFLOWS / "ci-main.yml"


class RequiredCheckConcurrency(unittest.TestCase):
    def setUp(self):
        self.workflow = yaml.safe_load(GATE.read_text())
        self.jobs = self.workflow["jobs"]

    def test_a_new_push_to_a_pull_request_replaces_the_whole_run(self):
        """ONE group around the whole run, because the run is one job: there is nothing
        else in this file that a cancellation could leave half-finished."""
        self.assertEqual(self.workflow["concurrency"], {
            "group": "ci-fast-${{ github.event.pull_request.number || github.ref }}",
            "cancel-in-progress": True})

    def test_no_job_carries_a_group_of_its_own(self):
        """A per-job group was what the two-legged file needed; one job needs none, and a
        second group around the same work is a way for a run to cancel itself."""
        for name, job in self.jobs.items():
            with self.subTest(name):
                self.assertNotIn("concurrency", job)

    def test_the_merge_queue_is_a_group_of_its_own(self):
        """A queued commit's run must not be cancelled by a pull-request push: in the
        queue `github.event.pull_request.number` is unset and `github.ref` is the queue's
        own ref, so the group cannot collide with any pull request's."""
        group = self.workflow["concurrency"]["group"]
        self.assertIn("github.event.pull_request.number", group)
        self.assertIn("github.ref", group)

    def test_marking_a_draft_ready_does_not_repeat_the_run(self):
        trigger = self.workflow.get("on", self.workflow.get(True))
        self.assertEqual(trigger["pull_request"]["types"], ["opened", "synchronize", "reopened"])


class PostMergeConcurrency(unittest.TestCase):
    def setUp(self):
        self.workflow = yaml.safe_load(MAIN.read_text())

    def test_a_burst_of_merges_collapses_without_killing_a_running_suite(self):
        """scripts/main_health.py reads the newest run that reached a verdict, so the run
        already going must finish; only the waiting one is replaced."""
        self.assertEqual(self.workflow["concurrency"], {
            "group": "ci-main-${{ github.ref }}",
            "cancel-in-progress": False})

    def test_no_job_of_the_post_merge_file_cancels_anything(self):
        """The short jobs take turns; test_pr_trigger_policy.py checks their groups. The
        `test` job saves the cache pull requests restore, so it waits for nothing."""
        self.assertNotIn("concurrency", self.workflow["jobs"]["test"])
        for name, job in self.workflow["jobs"].items():
            if name != "test":
                with self.subTest(name):
                    self.assertEqual(set(job["concurrency"]), {"group", "queue"})
                    self.assertEqual(job["concurrency"]["queue"], "max")


if __name__ == "__main__":
    unittest.main()
