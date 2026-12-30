#!/usr/bin/env python3
"""Tests for scripts/main_health.py: is main green, and may this commit be released?

Hermetic: a small in-memory GitHub answers in place of `gh`. Nothing here writes.

Run: python3 scripts/tests/test_main_health.py
"""
from __future__ import annotations

import contextlib
import io
import json
import os
from pathlib import Path
import re
import subprocess
import sys
import unittest
from unittest import mock

ROOT = Path(__file__).resolve().parents[2]
sys.path[:0] = [str(ROOT / "scripts"), str(ROOT / "scripts" / "tests")]
import main_health  # noqa: E402
from _yaml_seam import yaml_or_local_skip  # noqa: E402
from lib import post_merge  # noqa: E402
from lib.run_outcomes import NO_RUNNER, STOPPED, TIMED_OUT  # noqa: E402

WORKFLOWS = ROOT / ".github" / "workflows"
A, B, C, D = ("a" * 40, "b" * 40, "c" * 40, "d" * 40)
REPO = "o/r"


class GitHub:
    """Enough of the REST API for main_health, 100 items to a page."""

    def __init__(self):
        self.runs: dict[str, list[dict]] = {}
        self.jobs: dict[int, list[dict]] = {}
        self.notes: dict[int, list[str]] = {}
        self.history: list[dict] = []
        self.files = [{"filename": "a"}]  # what every comparison says has changed
        self.broken: set[str] = set()

    def run(self, workflow, run_id, conclusion, sha, *, event="push", status="completed",
            repo=REPO, branch="main", jobs=()):
        """One run, newest first. `jobs` is (conclusion, runner_name, *annotations) each."""
        self.runs.setdefault(workflow, []).insert(0, {
            "id": run_id, "status": status, "conclusion": conclusion, "event": event,
            "head_sha": sha, "head_branch": branch,
            "head_repository": {"full_name": repo},
            "created_at": f"2026-12-{run_id % 28 + 1:02}T03:17:00Z",
            "html_url": f"https://x.test/{run_id}"})
        self.jobs[run_id] = []
        for index, job in enumerate(jobs):
            outcome, runner, *notes = job
            job_id = run_id * 1000 + index
            self.jobs[run_id].append(
                {"id": job_id, "name": f"job {index}", "conclusion": outcome,
                 "runner_name": runner})
            self.notes[job_id] = list(notes)

    def replaced(self, workflow, run_id, sha, **kw):
        """A run a newer push superseded: one job killed WITH its runner recorded."""
        self.run(workflow, run_id, "cancelled", sha, jobs=[
            ("cancelled", "", STOPPED[0] + " workflow has been queued"),
            ("cancelled", "runner-1", STOPPED[0] + " workflow has been queued")], **kw)

    def no_runner(self, workflow, run_id, sha, **kw):
        """A job nobody ever picked up, beside jobs that finished."""
        self.run(workflow, run_id, "cancelled", sha, jobs=[
            ("success", "runner-1"),
            ("cancelled", "", "The job was not acquired by Runner of type hosted even "
                              "after multiple attempts")], **kw)

    def no_runner_amid_the_wreckage(self, workflow, run_id, sha, **kw):
        """The v0.1.10 shape exactly: a job nobody took, and the run's other jobs killed.

        Structurally this is indistinguishable from a replacement — something died WITH its
        runner recorded — so only the annotation says what happened.
        """
        self.run(workflow, run_id, "cancelled", sha, jobs=[
            ("success", "runner-1"),
            ("cancelled", "runner-2", STOPPED[1] + " a user"),
            ("cancelled", "", "The job was not acquired by Runner of type hosted even "
                              "after multiple attempts")], **kw)

    def timed_out(self, workflow, run_id, sha, **kw):
        """A hung job: GitHub ends it, and the run, as cancelled."""
        self.run(workflow, run_id, "cancelled", sha, jobs=[
            ("success", "runner-1"),
            ("cancelled", "runner-2",
             f"The job running on runner runner-2 has {TIMED_OUT} of 360 minutes")], **kw)

    def commits(self, *shas):
        """main's history, newest first."""
        self.history = [{"sha": sha, "commit": {"message": f"a merge\n\nof {sha[:4]}"}}
                        for sha in shas]

    def gh(self, *argv, stdin=None):
        url = next(a for a in argv if a.startswith("repos/"))
        path, _, query = url.removeprefix(f"repos/{REPO}/").partition("?")
        assert argv[0] == "api" and "-X" not in argv, argv  # read-only
        if any(bad in url for bad in self.broken):
            raise subprocess.CalledProcessError(1, "gh")
        terms = dict(p.split("=", 1) for p in query.split("&") if "=" in p)
        page = int(terms.get("page", 1))
        match path.split("/"):
            case ["actions", "workflows", workflow, "runs"]:
                assert "status=" not in query, query  # a re-run must not hide a failure
                runs = self.runs.get(workflow, [])
                if "head_sha" in terms:
                    runs = [r for r in runs if r["head_sha"] == terms["head_sha"]]
                else:
                    assert terms.get("branch") == "main", query
                    runs = [r for r in runs if r["head_branch"] == "main"]
                return json.dumps({"workflow_runs": self.page(runs, page)})
            case ["actions", "runs", run_id, "jobs"]:
                return json.dumps({"jobs": self.jobs.get(int(run_id), [])})
            case ["check-runs", job_id, "annotations"]:
                return json.dumps([{"annotation_level": "failure", "message": note}
                                   for note in self.notes.get(int(job_id), [])])
            case ["commits", "main"]:
                if not self.history:
                    raise subprocess.CalledProcessError(422, "gh")
                return json.dumps(self.history[0])
            case ["compare", pair]:
                base, head = pair.split("...")
                shas = [c["sha"] for c in self.history]
                head = shas[0] if head == "main" and shas else head
                if base not in shas or head not in shas:
                    raise subprocess.CalledProcessError(404, "gh")
                between = self.history[shas.index(head):shas.index(base)]
                return json.dumps({"commits": list(reversed(between)),
                                   "total_commits": len(between), "files": self.files if between else [],
                                   "status": "ahead" if between else "identical"})
        raise AssertionError(path)

    @staticmethod
    def page(items, number):
        return items[(number - 1) * 100:number * 100]


class HealthCase(unittest.TestCase):
    def setUp(self):
        self.github = GitHub()
        for patch in (mock.patch.object(main_health, "gh", self.github.gh),
                      mock.patch.dict(os.environ, {"GITHUB_REPOSITORY": REPO})):
            patch.start()
            self.addCleanup(patch.stop)
        # The forge reads are cached per process; each test gets its own forge.
        for cached in (main_health.run_jobs, main_health.job_notes, main_health.repository,
                       main_health.merged_since):
            cached.cache_clear()
            self.addCleanup(cached.cache_clear)

    def cli(self, *argv):
        out = io.StringIO()
        with contextlib.redirect_stdout(out):
            code = main_health.main(list(argv))
        return code, out.getvalue()


class ExitCodes(unittest.TestCase):
    def test_unknown_is_never_green(self):
        self.assertEqual(main_health.worst(["passed", "unknown"]), "unknown")
        self.assertEqual(main_health.worst(["red", "unknown", "passed"]), "red")
        self.assertEqual(main_health.worst(["passed"]), "passed")
        self.assertEqual(main_health.EXIT, {"passed": 0, "red": 1, "unknown": 2})


class OneRunsState(HealthCase):
    """`run_state`: the whole verdict grammar, one run at a time."""

    def state(self, maker, *args, **kw):
        maker("js.yml", 1, *args, **kw)
        return main_health.run_state(self.github.runs["js.yml"][0])

    def test_an_unfinished_run_has_no_verdict(self):
        for status in ("queued", "in_progress", "waiting", "requested", "pending"):
            with self.subTest(status=status):
                self.assertEqual(
                    self.state(self.github.run, None, A, status=status), "unknown")
                self.github.runs.clear()

    def test_a_job_waiting_for_a_runner_lane_leaves_the_run_without_a_verdict(self):
        # A post-merge job waits in a concurrency group while others of its run have ended.
        # Neither a pass nor a failure among those may answer for the whole run yet, and
        # nobody should be told to start again a job that is only waiting for its turn.
        for ended in ("success", "failure"):
            for status in ("queued", "in_progress", "waiting", "pending"):
                with self.subTest(ended=ended, status=status):
                    self.assertEqual(self.state(
                        self.github.run, None, A, status=status,
                        jobs=[(ended, "runner-1"), (None, "")]), "unknown")
                    run = self.github.runs["js.yml"][0]
                    self.assertFalse(main_health.needs_a_rerun(run))
                    self.assertIn("since", main_health.describe(run))
                    self.github.runs.clear()

    def test_success_is_the_only_pass(self):
        self.assertEqual(self.state(self.github.run, "success", A), "passed")

    def test_the_plainly_red_conclusions(self):
        for conclusion in ("failure", "timed_out", "startup_failure"):
            with self.subTest(conclusion=conclusion):
                self.assertEqual(self.state(self.github.run, conclusion, A), "red")
                self.github.runs.clear()

    def test_a_conclusion_that_says_nothing_is_unknown_not_green(self):
        for conclusion in ("neutral", "skipped", "action_required", "stale", "whatever"):
            with self.subTest(conclusion=conclusion):
                self.assertEqual(self.state(self.github.run, conclusion, A), "unknown")
                self.github.runs.clear()

    def test_a_replaced_run_is_no_verdict(self):
        self.assertEqual(self.state(self.github.replaced, A), "unknown")

    def test_a_timed_out_job_is_red_behind_the_word_cancelled(self):
        # Without this a hanging suite reads as "replaced" forever and never alerts.
        self.assertEqual(self.state(self.github.timed_out, A), "red")

    def test_a_job_no_runner_took_is_no_verdict_rather_than_red(self):
        self.assertEqual(self.state(self.github.no_runner, A), "unknown")

    def test_a_job_no_runner_took_asks_for_a_rerun_not_for_a_fix(self):
        self.github.no_runner("js.yml", 1, A)
        run = self.github.runs["js.yml"][0]
        self.assertTrue(main_health.needs_a_rerun(run))
        self.assertIn("run it again", main_health.describe(run))

    def test_only_the_annotation_finds_a_stall_that_took_the_run_down_with_it(self):
        # The shape the structural fallback CANNOT see: another job was killed with its
        # runner recorded, which is exactly what a replacement looks like.
        self.github.no_runner_amid_the_wreckage("gui.yml", 1, A)
        run = self.github.runs["gui.yml"][0]
        self.assertTrue(main_health.needs_a_rerun(run))
        self.assertIn("no runner ever took job 2", main_health.describe(run))

    def test_a_run_that_CONCLUDED_FAILURE_on_an_unacquired_job_is_no_verdict(self):
        # Release run 52389835922 of v0.1.10, read back from the forge: two macOS jobs
        # cancelled with "was not acquired by Runner of type hosted", nothing else wrong,
        # and the RUN concluded `failure`. Reading that as red would send someone to fix
        # code that was never tested.
        self.github.run("gui.yml", 1, "failure", A, jobs=[
            ("success", "runner-1"),
            ("cancelled", "", "The job was not acquired by Runner of type hosted even "
                              "after multiple attempts"),
            ("cancelled", "", "The job was not acquired by Runner of type hosted even "
                              "after multiple attempts")])
        run = self.github.runs["gui.yml"][0]
        self.assertEqual(main_health.run_state(run), "unknown")
        self.assertTrue(main_health.needs_a_rerun(run))
        self.assertIn("failure: no runner ever took job 1", main_health.describe(run))

    def test_a_real_failure_beside_an_unacquired_job_is_still_red(self):
        # "Only" is the load-bearing word: telling someone to just run it again here would
        # be telling them to ignore a test that genuinely failed.
        self.github.run("gui.yml", 1, "failure", A, jobs=[
            ("failure", "runner-1", "Process completed with exit code 101."),
            ("cancelled", "", "The job was not acquired by Runner of type hosted even "
                              "after multiple attempts")])
        run = self.github.runs["gui.yml"][0]
        self.assertEqual(main_health.run_state(run), "red")
        self.assertFalse(main_health.needs_a_rerun(run))

    def test_a_timeout_beside_an_unacquired_job_is_still_red(self):
        self.github.run("gui.yml", 1, "cancelled", A, jobs=[
            ("cancelled", "runner-1", f"The job has {TIMED_OUT} of 360 minutes"),
            ("cancelled", "", "The job was not acquired by Runner of type hosted even "
                              "after multiple attempts")])
        run = self.github.runs["gui.yml"][0]
        self.assertEqual(main_health.run_state(run), "red")
        self.assertFalse(main_health.needs_a_rerun(run))

    def test_a_replaced_run_does_not_ask_for_a_rerun(self):
        self.github.replaced("js.yml", 1, A)
        self.assertFalse(main_health.needs_a_rerun(self.github.runs["js.yml"][0]))

    def test_an_annotation_without_a_message_hides_nothing(self):
        self.github.run("gui.yml", 9, "cancelled", "a", jobs=[
            ("cancelled", "runner-1", None, f"The job has {TIMED_OUT} of 360 minutes")])
        [run] = self.github.runs["gui.yml"]
        self.assertEqual(main_health.job_summary(run)["timed_out"], ["job 0"])

    def test_a_timed_out_run_does_not_ask_for_a_rerun(self):
        self.github.timed_out("js.yml", 1, A)
        self.assertFalse(main_health.needs_a_rerun(self.github.runs["js.yml"][0]))

    def test_an_unreadable_job_list_leaves_a_cancelled_run_as_no_verdict(self):
        self.github.no_runner("js.yml", 1, A)
        self.github.broken.add("/jobs")
        self.assertEqual(main_health.run_state(self.github.runs["js.yml"][0]), "unknown")

    def test_the_structural_fallback_finds_a_stall_with_no_annotation(self):
        # Annotations expire; the shape stays. A job cancelled with no runner recorded
        # while every other job settled is nobody having taken it.
        self.github.run("js.yml", 1, "cancelled", A, jobs=[
            ("success", "runner-1"), ("skipped", None), ("cancelled", "")])
        self.assertTrue(main_health.needs_a_rerun(self.github.runs["js.yml"][0]))

    def test_a_run_replaced_while_still_queued_is_not_a_stall(self):
        # Every job cancelled with no runner and no annotation: nothing had started, which
        # is a run superseded before it began, not a job nobody would take.
        self.github.run("js.yml", 1, "cancelled", A, jobs=[
            ("cancelled", ""), ("cancelled", ""), ("cancelled", "")])
        run = self.github.runs["js.yml"][0]
        self.assertFalse(main_health.needs_a_rerun(run))
        self.assertIn("replaced by a newer run", main_health.describe(run))

    def test_a_run_replaced_mid_flight_is_not_a_stall(self):
        # The false positive this rule was written twice for: a run replaced ten minutes in
        # has a job or two finished and a pile never assigned, which looks exactly like a
        # stall until you notice something was killed WITH its runner.
        self.github.run("js.yml", 1, "cancelled", A, jobs=[
            ("success", "runner-1"), ("cancelled", ""), ("cancelled", ""),
            ("cancelled", "runner-2")])
        self.assertFalse(main_health.needs_a_rerun(self.github.runs["js.yml"][0]))


class WhoseRunCounts(HealthCase):
    """`branch=main` matches a branch NAME, so the listing is not all ours."""

    def test_a_pull_request_run_on_a_branch_called_main_is_ignored(self):
        # A contributor's branch may be named `main`, and on a pull request the workflow
        # file is theirs. Reading such a run as main's answer would be reading someone
        # else's verdict about someone else's code.
        self.github.run("js.yml", 1, "success", A)
        self.github.run("js.yml", 2, "success", B, event="pull_request", repo="fork/r")
        code, out = self.cli("--workflow", "js.yml")
        self.assertEqual(code, 0, out)
        self.assertIn(f"PASS js.yml at {A[:12]}", out)

    def test_a_pull_request_run_cannot_make_a_commit_releasable(self):
        self.github.run("js.yml", 2, "success", B, event="pull_request", repo="fork/r")
        code, out = self.cli("--workflow", "js.yml", "--commit", B)
        self.assertEqual(code, 2, out)
        self.assertIn("no run of this suite on this commit", out)

    def test_a_pull_request_run_from_THIS_repository_is_ignored_too(self):
        # A branch in this repository, so the head-repository check says nothing: only the
        # event does. A pull-request run judges the contributor's branch tip in the
        # contributor's own configuration, which is not main's verdict on that commit.
        self.github.run("js.yml", 2, "success", B, event="pull_request", branch="topic")
        code, out = self.cli("--workflow", "js.yml", "--commit", B)
        self.assertEqual(code, 2, out)
        self.assertIn("no run of this suite on this commit", out)

    def test_a_pull_request_run_from_THIS_repository_is_not_mains_health(self):
        self.github.run("js.yml", 1, "success", A)
        self.github.run("js.yml", 2, "failure", B, event="pull_request")
        code, out = self.cli("--workflow", "js.yml")
        self.assertEqual(code, 0, out)
        self.assertIn(f"PASS js.yml at {A[:12]}", out)

    def test_a_push_run_from_another_repository_is_ignored(self):
        self.github.run("js.yml", 2, "success", B, repo="someone/else")
        code, out = self.cli("--workflow", "js.yml", "--commit", B)
        self.assertEqual(code, 2, out)

    def test_a_schedule_or_a_dispatch_is_this_repository_speaking(self):
        for event in ("schedule", "workflow_dispatch"):
            with self.subTest(event=event):
                self.github.runs.clear()
                self.github.run("js.yml", 1, "success", B, event=event)
                code, out = self.cli("--workflow", "js.yml", "--commit", B)
                self.assertEqual(code, 0, out)


class Health(HealthCase):
    """No `--commit`: the newest run on main itself, whatever its status."""

    def test_a_passing_suite_reports_its_commit_and_exits_zero(self):
        self.github.commits(A)
        self.github.run("js.yml", 7, "success", A)
        code, out = self.cli("--workflow", "js.yml")
        self.assertEqual(code, 0, out)
        self.assertIn("PASS js.yml at " + A[:12], out)
        self.assertIn("Every suite passed.", out)

    def test_a_red_suite_names_the_merges_since_its_last_pass(self):
        self.github.commits(C, B, A)
        self.github.run("js.yml", 1, "success", A)
        self.github.run("js.yml", 2, "failure", C)
        code, out = self.cli("--workflow", "js.yml")
        self.assertEqual(code, 1, out)
        self.assertIn("RED  js.yml at " + C[:12], out)
        self.assertIn(f"suspect {B[:12]} a merge", out)
        self.assertIn(f"suspect {C[:12]} a merge", out)
        self.assertIn("NOT GREEN: js.yml.", out)

    def test_the_newest_run_decides_even_when_an_older_one_passed(self):
        self.github.commits(B, A)
        self.github.run("js.yml", 1, "success", A)
        self.github.run("js.yml", 2, "failure", B)
        code, out = self.cli("--workflow", "js.yml")
        self.assertEqual(code, 1, out)

    def test_an_unfinished_newest_run_reports_the_last_verdict_under_it(self):
        self.github.commits(B, A)
        self.github.run("js.yml", 1, "success", A)
        self.github.run("js.yml", 2, None, B, status="in_progress")
        code, out = self.cli("--workflow", "js.yml")
        self.assertEqual(code, 2, out)
        self.assertIn("???? js.yml", out)
        self.assertIn("in progress since", out)
        self.assertIn(f"the last verdict was passed at {A[:12]}", out)

    def test_a_red_under_an_unfinished_run_is_still_said_out_loud(self):
        self.github.commits(B, A)
        self.github.run("js.yml", 1, "failure", A)
        self.github.run("js.yml", 2, None, B, status="queued")
        code, out = self.cli("--workflow", "js.yml")
        self.assertEqual(code, 2, out)
        self.assertIn(f"the last verdict was red at {A[:12]}", out)

    def test_a_suite_that_never_reached_a_verdict_says_so(self):
        self.github.commits(A)
        self.github.replaced("js.yml", 1, A)
        code, out = self.cli("--workflow", "js.yml")
        self.assertEqual(code, 2, out)
        self.assertIn("no verdict in the 10 runs before it either", out)

    def test_a_suite_with_no_run_at_all_is_unknown_not_green(self):
        code, out = self.cli("--workflow", "js.yml")
        self.assertEqual(code, 2, out)
        self.assertIn("???? js.yml", out)
        self.assertIn("no run of this suite on main", out)
        self.assertIn("NOT GREEN: js.yml.", out)

    def test_a_listing_that_cannot_be_read_is_unknown_not_green(self):
        self.github.broken.add("js.yml")
        code, out = self.cli("--workflow", "js.yml")
        self.assertEqual(code, 2, out)
        self.assertIn("could not read", out)

    def test_red_outranks_unknown_across_suites(self):
        self.github.commits(A)
        self.github.run("js.yml", 1, "failure", A)
        code, out = self.cli("--workflow", "js.yml", "--workflow", "gui.yml")
        self.assertEqual(code, 1, out)
        self.assertIn("no run of this suite on main", out)

    def test_a_suite_nobody_took_prints_its_own_rerun_command(self):
        # The release run of v0.1.10 died this way. "Fix or revert" is the wrong
        # instruction for it and "wait" is the wrong instruction for it.
        self.github.commits(A)
        self.github.no_runner("gui.yml", 42, A)
        code, out = self.cli("--workflow", "gui.yml")
        self.assertEqual(code, 2, out)
        self.assertIn("no runner ever took job 1", out)
        self.assertIn("gui.yml only needs those jobs started again", out)
        self.assertIn(f"repos/{REPO}/actions/runs/42/rerun-failed-jobs", out)

    def test_json_carries_the_same_verdicts(self):
        self.github.run("js.yml", 1, "success", A)
        code, out = self.cli("--workflow", "js.yml", "--json")
        self.assertEqual((code, json.loads(out)[0]["state"]), (0, "passed"))


class ReleaseRule(HealthCase):
    """`--commit`: a passing run whose head_sha IS this commit. Nothing subtler."""

    def test_a_pass_on_the_commit_itself_is_the_whole_rule(self):
        self.github.commits(B, A)
        self.github.run("js.yml", 1, "success", B)
        code, out = self.cli("--workflow", "js.yml", "--commit", B)
        self.assertEqual(code, 0, out)
        self.assertIn(f"Every suite has a passing run on {B[:12]}", out)

    def test_a_pass_on_an_ANCESTOR_does_not_cover_this_commit(self):
        # The rule the clever version got wrong: no ancestry, no path filters, no
        # "an earlier run covers it". A later commit is a different commit.
        self.github.commits(B, A)
        self.github.run("js.yml", 1, "success", A)
        code, out = self.cli("--workflow", "js.yml", "--commit", B)
        self.assertEqual(code, 2, out)
        self.assertIn("no run of this suite on this commit", out)

    def test_a_pass_on_a_LATER_commit_does_not_cover_this_one(self):
        self.github.commits(B, A)
        self.github.run("js.yml", 1, "success", B)
        code, out = self.cli("--workflow", "js.yml", "--commit", A)
        self.assertEqual(code, 2, out)

    def test_a_dispatch_on_any_branch_counts_when_it_names_the_commit(self):
        # The half of the rule that makes it fair: a run can always be put on a commit.
        self.github.commits(C, B)
        self.github.run("js.yml", 1, "success", B, event="workflow_dispatch",
                        branch="release-check-bbbbbbbbbbbb")
        code, out = self.cli("--workflow", "js.yml", "--commit", B)
        self.assertEqual(code, 0, out)

    def test_the_newest_run_at_the_commit_decides_both_ways(self):
        self.github.commits(B)
        self.github.run("js.yml", 1, "failure", B)
        self.github.run("js.yml", 2, "success", B)
        self.assertEqual(self.cli("--workflow", "js.yml", "--commit", B)[0], 0)
        self.github.run("js.yml", 3, "failure", B)
        self.assertEqual(self.cli("--workflow", "js.yml", "--commit", B)[0], 1)

    def test_a_run_being_re_run_is_not_a_pass(self):
        # Filtering the listing to completed runs would drop the in-flight re-run and let
        # the old pass answer in its place.
        self.github.commits(B)
        self.github.run("js.yml", 1, "success", B)
        self.github.run("js.yml", 2, None, B, status="in_progress")
        code, out = self.cli("--workflow", "js.yml", "--commit", B)
        self.assertEqual(code, 2, out)
        self.assertIn("NOT READY YET", out)

    def test_a_red_at_the_commit_asks_for_a_new_version_commit(self):
        self.github.commits(B)
        self.github.run("js.yml", 9, "failure", B)
        code, out = self.cli("--workflow", "js.yml", "--commit", B)
        self.assertEqual(code, 1, out)
        self.assertIn("RED AT THIS COMMIT: js.yml.", out)
        self.assertIn("Land a new version commit", out)
        self.assertIn(f"repos/{REPO}/actions/runs/9/rerun-failed-jobs", out)
        self.assertNotIn("NOT READY YET", out)

    def test_a_timed_out_job_at_the_commit_is_red(self):
        self.github.commits(B)
        self.github.timed_out("js.yml", 1, B)
        code, out = self.cli("--workflow", "js.yml", "--commit", B)
        self.assertEqual(code, 1, out)
        self.assertIn("exceeded its time limit", out)

    def test_an_unfinished_suite_reads_as_not_ready_rather_than_broken(self):
        # The ordinary release shape: the version commit lands, the tag job starts at
        # once, long before the suites finish. Nothing is red; the answer is simply not in.
        self.github.commits(B)
        self.github.run("js.yml", 1, None, B, status="in_progress")
        with mock.patch.dict(os.environ, {"GITHUB_RUN_ID": "987654"}):
            code, out = self.cli("--workflow", "js.yml", "--commit", B)
        self.assertEqual(code, 2, out)
        self.assertIn("NOT READY YET", out)
        self.assertNotIn("NOT GREEN", out)
        self.assertIn(f"repos/{REPO}/actions/runs/987654/rerun-failed-jobs", out)
        self.assertIn(f"Refusing to treat {B[:12]} as a release source", out)

    def test_a_suite_nobody_took_is_told_to_start_again_not_to_wait(self):
        # v0.1.10: two macOS jobs of the release run ended cancelled because no runner
        # accepted them. Waiting would never help and no fix is owed.
        self.github.commits(B)
        self.github.no_runner("gui.yml", 77, B)
        code, out = self.cli("--workflow", "gui.yml", "--commit", B)
        self.assertEqual(code, 2, out)
        self.assertIn("No runner ever took a job of these", out)
        self.assertIn(f"gui.yml: gh api -X POST repos/{REPO}/actions/runs/77/rerun-failed-jobs", out)
        self.assertNotIn("Still running", out)
        self.assertNotIn("No verdict on this commit", out)

    def test_a_replaced_run_at_the_commit_needs_a_fresh_run_not_patience(self):
        # Nothing is running, so "wait" would have the operator re-run the tag job for ever.
        self.github.commits(B)
        self.github.replaced("js.yml", 5, B)
        code, out = self.cli("--workflow", "js.yml", "--commit", B)
        self.assertEqual(code, 2, out)
        self.assertNotIn("Still running", out)
        self.assertNotIn("/actions/runs/5/", out)
        self.assertIn("waiting will not help: js.yml", out)
        self.assertIn("workflows/js.yml/dispatches", out)

    def test_a_red_and_an_unknown_are_both_reported(self):
        self.github.commits(B)
        self.github.run("js.yml", 1, "failure", B)
        code, out = self.cli("--workflow", "js.yml", "--workflow", "gui.yml", "--commit", B)
        self.assertEqual(code, 1, out)
        self.assertIn("RED AT THIS COMMIT: js.yml.", out)
        self.assertIn("NOT READY YET: gui.yml.", out)

    def test_the_commit_must_be_a_full_sha(self):
        with self.assertRaises(SystemExit), contextlib.redirect_stderr(io.StringIO()):
            main_health.main(["--commit", "abc1234"])

    def test_an_unknown_workflow_is_refused_before_any_read(self):
        with self.assertRaises(SystemExit), contextlib.redirect_stderr(io.StringIO()):
            main_health.main(["--workflow", "no-such-lane.yml"])


class DispatchCommands(HealthCase):
    """What a reader is told to run when a suite has no run on the commit."""

    def test_main_still_at_the_commit_dispatches_on_main(self):
        self.github.commits(B)
        code, out = self.cli("--workflow", "js.yml", "--commit", B)
        self.assertEqual(code, 2, out)
        self.assertIn("waiting will not help: js.yml.", out)
        self.assertIn(f"workflows/js.yml/dispatches -f ref=main", out)
        self.assertNotIn("git/refs", out)

    def test_main_moved_on_so_a_branch_is_pointed_at_the_commit(self):
        self.github.commits(C, B)
        code, out = self.cli("--workflow", "js.yml", "--commit", B)
        self.assertEqual(code, 2, out)
        branch = f"release-check-{B[:12]}"
        self.assertIn(f"git/refs -f ref=refs/heads/{branch} -f sha={B}", out)
        self.assertIn(f"workflows/js.yml/dispatches -f ref={branch}", out)
        self.assertIn(f"git/refs/heads/{branch}", out)

    def test_an_unreadable_main_takes_the_branch_route(self):
        # Guessing "main is still there" would print a command that runs the wrong commit.
        self.github.broken.add("commits/main")
        code, out = self.cli("--workflow", "js.yml", "--commit", B)
        self.assertEqual(code, 2, out)
        self.assertIn("git/refs -f ref=refs/heads/", out)

    def test_every_missing_suite_gets_a_command(self):
        self.github.commits(B)
        code, out = self.cli("--workflow", "js.yml", "--workflow", "gui.yml",
                             "--commit", B)
        self.assertEqual(code, 2, out)
        for workflow in ("js.yml", "gui.yml"):
            self.assertIn(f"workflows/{workflow}/dispatches", out)


class ReleasePlz(HealthCase):
    """`--release-plz`: the tag job runs on every push, so it must stay quiet between them."""

    def setUp(self):
        super().setUp()
        self.github.commits(B)
        self.github.run("js.yml", 1, "success", B)

    def test_an_already_tagged_version_exits_zero_from_inside_the_script(self):
        # Not a step `if:`: the gate cannot be switched off from the workflow.
        with mock.patch.object(main_health, "workspace_version", return_value="0.1.10"), \
                mock.patch.object(main_health, "release_tag_exists", return_value=True):
            code, out = self.cli("--workflow", "js.yml", "--release-plz", "--commit", C)
        self.assertEqual(code, 0, out)
        self.assertIn("v0.1.10 is already tagged", out)
        self.assertNotIn("NOT READY YET", out)

    def test_an_untagged_version_is_judged_against_the_commit(self):
        with mock.patch.object(main_health, "workspace_version", return_value="0.1.11"), \
                mock.patch.object(main_health, "release_tag_exists", return_value=False):
            code, out = self.cli("--workflow", "js.yml", "--release-plz", "--commit", C)
        self.assertEqual(code, 2, out)
        self.assertIn("v0.1.11 is not tagged yet", out)

    def test_an_untagged_version_on_a_green_commit_passes(self):
        with mock.patch.object(main_health, "workspace_version", return_value="0.1.11"), \
                mock.patch.object(main_health, "release_tag_exists", return_value=False):
            code, out = self.cli("--workflow", "js.yml", "--release-plz", "--commit", B)
        self.assertEqual(code, 0, out)

    def test_an_unreadable_tag_list_judges_the_commit_rather_than_passing(self):
        with mock.patch.object(main_health, "workspace_version", return_value="0.1.11"), \
                mock.patch.object(main_health, "release_tag_exists",
                                  side_effect=main_health.TagUnreadable("no network")):
            code, out = self.cli("--workflow", "js.yml", "--release-plz", "--commit", C)
        self.assertEqual(code, 2, out)
        self.assertIn("Cannot tell whether this version is tagged", out)

    def test_an_unreadable_manifest_judges_the_commit_rather_than_passing(self):
        with mock.patch.object(main_health, "workspace_version",
                               side_effect=main_health.TagUnreadable("no manifest")):
            code, out = self.cli("--workflow", "js.yml", "--release-plz", "--commit", C)
        self.assertEqual(code, 2, out)
        self.assertIn("Cannot tell whether this version is tagged", out)


class Suspects(HealthCase):
    def test_a_long_suspect_list_is_counted_not_printed(self):
        shas = [f"{i:040x}" for i in range(1, 60)]
        self.github.commits(*shas)
        self.github.run("js.yml", 1, "success", shas[-1])
        self.github.run("js.yml", 2, "failure", shas[0])
        code, out = self.cli("--workflow", "js.yml")
        self.assertEqual(code, 1, out)
        self.assertEqual(out.count("suspect "), main_health.SUSPECT_LIMIT, out)
        self.assertIn(f"{len(shas) - 1} merge(s) since this suite last passed", out)
        self.assertIn(f"... and {len(shas) - 1 - main_health.SUSPECT_LIMIT} more", out)

    def test_a_short_suspect_list_is_printed_whole(self):
        self.github.commits(C, B, A)
        self.github.run("js.yml", 1, "success", A)
        self.github.run("js.yml", 2, "failure", C)
        code, out = self.cli("--workflow", "js.yml")
        self.assertEqual(code, 1, out)
        self.assertEqual(out.count("suspect "), 2, out)
        self.assertNotIn("more,", out)

    def test_a_suite_with_no_pass_to_compare_against_names_no_suspects(self):
        self.github.commits(B, A)
        self.github.run("js.yml", 1, "failure", B)
        code, out = self.cli("--workflow", "js.yml")
        self.assertEqual(code, 1, out)
        self.assertNotIn("suspect ", out)

    def test_an_unreadable_comparison_does_not_sink_the_report(self):
        self.github.commits(B, A)
        self.github.run("js.yml", 1, "success", A)
        self.github.run("js.yml", 2, "failure", B)
        self.github.broken.add("compare/")
        code, out = self.cli("--workflow", "js.yml")
        self.assertEqual(code, 1, out)
        self.assertIn("RED  js.yml", out)


    def test_a_pass_from_before_the_newest_merges_says_so(self):
        self.github.commits(C, B, A)
        self.github.run("js.yml", 1, "success", A)
        self.github.run("gui.yml", 1, "success", A)
        self.github.run("python.yml", 1, "success", C)
        argv = ("--workflow", "js.yml", "--workflow", "gui.yml", "--workflow", "python.yml")
        code, out = self.cli(*argv)
        self.assertEqual(code, 0, out)
        self.assertIn(f"PASS js.yml at {A[:12]} — not run yet on what the 2 merge(s)", out)
        # gui does not read the file that changed, and python has run on the newest commit.
        self.assertTrue(out.endswith("newest merges: js.yml.\n"), out)
        # A rename away from a path it reads, more files than a comparison lists, no answer.
        for files, broken in (([{"filename": "x", "previous_filename": "gui/package.json"}], None),
                              ([{"filename": "x"}] * 300, None), ([], "compare/")):
            with self.subTest(files=len(files), broken=broken):
                main_health.merged_since.cache_clear()
                self.github.files = files
                self.github.broken = {broken} - {None}
                code, out = self.cli(*argv)
                self.assertEqual(code, 0, out)
                self.assertIn(" gui.yml", out.splitlines()[-1])


# ------------------------------------------------------------------ the real workflows


def event_condition(expression, event: str) -> bool:
    """Could a job with this `if:` run for this event?

    Optimistic: anything that is not an `github.event_name` comparison — an input, a
    `needs` output, a draft flag — is taken as satisfied, because this is asking which
    events a job is CAPABLE of running for, not whether it will.
    """
    if expression is None:
        return True
    text = str(expression).strip()
    if text.startswith("${{"):
        text = text.removeprefix("${{").removesuffix("}}").strip()
    # Status functions say nothing about the event, so they are taken as satisfied.
    text = re.sub(r"\b(always|success|failure|cancelled)\(\)", "True", text)
    assert "(" not in text and ")" not in text, (
        f"this reader does not understand {text!r}; teach it before using it")
    for operator, wanted in (("==", True), ("!=", False)):
        text = re.sub(rf"github\.event_name\s*{operator}\s*'([^']*)'",
                      lambda m, w=wanted: str((m.group(1) == event) is w), text)
    assert "github.event_name" not in text, text
    text = text.replace("&&", " and ").replace("||", " or ")
    text = re.sub(r"!(?!=)", " not ", text)
    text = re.sub(r"[A-Za-z_][\w.\[\]'\"-]*(\s*[=!]=\s*[^\s()]+)?",
                  lambda m: m.group(0) if m.group(0).strip() in
                  {"and", "or", "not", "True", "False"} else "True", text)
    tokens = [t for t in re.split(r"[\s()]+", text) if t]
    assert set(tokens) <= {"and", "or", "not", "True", "False"}, (text, tokens)
    return bool(eval(text, {"__builtins__": {}}, {}))  # noqa: S307 - pinned above


class Wiring(unittest.TestCase):
    """Facts about the real workflow files that the release rule leans on."""

    def setUp(self):
        self.yaml = yaml_or_local_skip()

    def doc(self, workflow: str) -> dict:
        document = self.yaml.safe_load((WORKFLOWS / workflow).read_text(encoding="utf-8"))
        return document

    def test_every_suite_exists_and_runs_on_main_after_merges(self):
        self.assertGreater(len(main_health.SUITES), 10)
        self.assertEqual(len(set(main_health.SUITES)), len(main_health.SUITES))
        for workflow in main_health.SUITES:
            with self.subTest(workflow=workflow):
                self.assertTrue((WORKFLOWS / workflow).is_file(), workflow)
                self.assertIn(workflow, post_merge.suites())

    def test_every_suite_accepts_a_dispatch(self):
        # Without this a commit with no run could never be made releasable, and the blunt
        # rule would be a trap rather than a gate.
        for workflow in main_health.SUITES:
            with self.subTest(workflow=workflow):
                document = self.doc(workflow)
                on = document.get("on", document.get(True))
                self.assertIn("workflow_dispatch", on, workflow)

    def test_a_dispatch_runs_every_job_that_no_event_or_input_reserves(self):
        # The release rule believes a dispatch's pass, so a dispatch that quietly skipped a job
        # that any other event on main runs would launder a gap into a green tag.
        for workflow in main_health.SUITES:
            document = self.doc(workflow)
            for job_id, job in (document.get("jobs") or {}).items():
                with self.subTest(workflow=workflow, job=job_id):
                    if event_condition(job.get("if"), "push"):
                        self.assertTrue(event_condition(job.get("if"), "workflow_dispatch"),
                                        f"{workflow}:{job_id} would run on a push but not on a "
                                        f"dispatch: {job.get('if')!r}")

    def test_a_dispatch_on_a_branch_does_not_queue_behind_mains_runs(self):
        # The recipe for an uncovered commit dispatches on a branch while main keeps
        # merging. A group without the ref would make one wait for the other, or cancel it.
        for workflow in main_health.SUITES:
            with self.subTest(workflow=workflow):
                group = str(self.doc(workflow).get("concurrency", {}).get("group", ""))
                self.assertIn("github.ref", group, f"{workflow}: {group!r}")

    def test_no_suite_can_publish_or_deploy_anything(self):
        # Dispatching every suite on a throwaway branch has to be safe, so none of them may
        # hold a write token — not at the workflow level and not on a job.
        for workflow in main_health.SUITES:
            with self.subTest(workflow=workflow):
                document = self.doc(workflow)
                blocks = [document.get("permissions")]
                blocks += [job.get("permissions")
                           for job in (document.get("jobs") or {}).values()]
                self.assertIsInstance(blocks[0], dict,
                                      f"{workflow} grants the default token scope")
                for block in blocks:
                    if block is None:
                        continue
                    self.assertIsInstance(block, dict, f"{workflow}: {block!r}")
                    for scope, level in block.items():
                        self.assertNotEqual(level, "write", f"{workflow}: {scope}")

    def test_no_suite_runs_a_publishing_command(self):
        # The permission check above is the real guard; this one names the mistake, so a
        # step added with an explicit token still trips something.
        forbidden = ("npm publish", "cargo publish", "docker push", "gh release create",
                     "docker/build-push-action", "actions/deploy-pages",
                     "peaceiris/actions-gh-pages", "softprops/action-gh-release")
        for workflow in main_health.SUITES:
            document = self.doc(workflow)
            for job_id, job in (document.get("jobs") or {}).items():
                for step in job.get("steps") or []:
                    body = f"{step.get('uses', '')}\n{step.get('run', '')}"
                    for token in forbidden:
                        with self.subTest(workflow=workflow, job=job_id, token=token):
                            self.assertNotIn(token, body)

    def test_the_script_never_writes(self):
        # Every test above also asserts it structurally: the fake forge refuses any `gh`
        # call carrying `-X`. This pins the call shape itself, so no future edit can add a
        # write without rewriting these lines.
        source = (ROOT / "scripts/main_health.py").read_text(encoding="utf-8")
        calls = re.findall(r"(?<![\w.])gh\(.*", source)
        self.assertEqual(len(calls), 1, calls)
        self.assertTrue(calls[0].startswith('gh("api", f"repos/'), calls)
        # `-X` appears only inside the operator hints this script prints.
        for line in source.splitlines():
            if "-X POST" in line or "-X DELETE" in line:
                self.assertRegex(line.strip(), r'(^#|")?gh api -X (POST|DELETE)|f"gh api', line)
        # The only other process it starts reads this checkout's remote.
        others = re.findall(r"subprocess\.run\(\[([^\]]*)\]", source)
        self.assertEqual(others, ['"git", "remote", "get-url", "origin"'], others)

    def test_the_shared_annotation_wording_is_the_one_this_file_fakes(self):
        # If `lib/run_outcomes.py` renames a marker, these fixtures stop reproducing the
        # real thing silently; this fails instead.
        self.assertIn(NO_RUNNER, "The job was not acquired by Runner of type hosted even "
                                 "after multiple attempts")
        self.assertIn(TIMED_OUT, f"The job running on runner r has {TIMED_OUT} of 360 minutes")
        self.assertTrue(STOPPED[0].startswith("Canceling since"))


class RepositoryName(unittest.TestCase):
    """Without GITHUB_REPOSITORY the script used to report a KeyError for every suite."""

    def setUp(self):
        main_health.repository.cache_clear()
        self.addCleanup(main_health.repository.cache_clear)

    def test_the_environment_wins(self):
        with mock.patch.dict(os.environ, {"GITHUB_REPOSITORY": "o/r"}):
            self.assertEqual(main_health.repository(), "o/r")

    def test_the_origin_remote_is_the_fallback(self):
        for url in ("https://github.com/sparq-org/sparq.git",
                    "https://github.com/sparq-org/sparq",
                    "git@github.com:sparq-org/sparq.git",
                    "https://x-access-token:secret@github.com/sparq-org/sparq.git"):
            with self.subTest(url=url):
                main_health.repository.cache_clear()
                with mock.patch.dict(os.environ, {}, clear=True), \
                        mock.patch.object(main_health.subprocess, "run",
                                          return_value=mock.Mock(stdout=url + "\n")):
                    self.assertEqual(main_health.repository(), "sparq-org/sparq")

    def test_a_remote_that_is_not_github_is_unknown_not_a_guess(self):
        with mock.patch.dict(os.environ, {}, clear=True), \
                mock.patch.object(main_health.subprocess, "run",
                                  return_value=mock.Mock(stdout="/srv/git/bare.git\n")):
            with self.assertRaises(main_health.Unreadable):
                main_health.repository()

    def test_an_unreadable_remote_is_unknown(self):
        with mock.patch.dict(os.environ, {}, clear=True), \
                mock.patch.object(main_health.subprocess, "run",
                                  side_effect=subprocess.CalledProcessError(128, "git")):
            with self.assertRaises(main_health.Unreadable):
                main_health.repository()

    def test_a_name_is_never_invented_when_nothing_can_be_read(self):
        # The merge script runs this from a shell with no workflow environment, and this
        # checkout may have no remote at all (a tarball, a fresh worktree on a mirror), so
        # the test asks for the RULE, not for this machine's answer: either the remote
        # names a repository or the answer is unknown. A placeholder would be neither.
        with mock.patch.dict(os.environ, {}, clear=True):
            try:
                name = main_health.repository()
            except main_health.Unreadable:
                return
        self.assertRegex(name, r"\A[^/\s]+/[^/\s]+\Z")
        self.assertEqual(main_health.named_repository(), name)


if __name__ == "__main__":
    unittest.main()
