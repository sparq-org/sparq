#!/usr/bin/env python3
"""Tests for the nightly failure alerts: nightly-alerts.yml, scripts/nightly_alert.py,
scripts/ci_report_finding.py and the shared scripts/lib/bot_issues.py.

Hermetic: a small in-memory GitHub answers in place of `gh`.
"""
from __future__ import annotations

import contextlib
from datetime import datetime, timedelta, timezone
import importlib.util
import io
import json
import os
from pathlib import Path
import re
import subprocess
import sys
import tempfile
import unittest
from unittest import mock

ROOT = Path(__file__).resolve().parents[2]
sys.path[:0] = [str(ROOT / "scripts"), str(ROOT / "scripts" / "tests")]
import ci_report_finding  # noqa: E402
import main_health  # noqa: E402
import nightly_alert  # noqa: E402
from _yaml_seam import yaml_or_local_skip  # noqa: E402
from lib import bot_issues, post_merge  # noqa: E402

REAL_GH = bot_issues.gh


def denied(*args, **kwargs):
    raise AssertionError("unexpected network call in alert tests")


block_gh = mock.patch.object(bot_issues, "gh", denied)
block_gh.start()
unittest.addModuleCleanup(block_gh.stop)
yaml = yaml_or_local_skip()
WORKFLOWS = {p.name: yaml.safe_load(p.read_text(encoding="utf-8"))
             for p in sorted((ROOT / ".github" / "workflows").glob("*.yml"))}
ALERTS = WORKFLOWS["nightly-alerts.yml"]


def triggers(doc: dict) -> dict:
    on = doc.get("on", doc.get(True))  # PyYAML's YAML 1.1 spelling of `on`.
    return on if isinstance(on, dict) else dict.fromkeys([on] if isinstance(on, str) else on)


def job(name, conclusion, *errors, step=None, runner_id=None):
    return {"name": name, "conclusion": conclusion, "errors": errors, "step": step,
            "runner_id": runner_id}


NOW = datetime(2026, 12, 30, 12, tzinfo=timezone.utc)


class FixedClock(datetime):
    @classmethod
    def now(cls, tz=None):
        return NOW


class GitHub:
    """Enough of the REST API for nightly_alert, two items to a page."""

    def __init__(self):
        self.runs, self.jobs, self.issues, self.comments = {}, {}, [], []
        self.refuse = set()  # path suffixes of writes that fail
        self.commenter = bot_issues.BOT
        self.asked = []

    def run(self, run_id, conclusion, *jobs, attempt=1, lane="kani.yml", listed=True,
            event="schedule", actor=post_merge.BOT):
        self.jobs[run_id] = jobs
        run = {"id": run_id, "run_attempt": attempt, "conclusion": conclusion, "event": event,
               "path": f".github/workflows/{lane}", "workflow_id": lane.split(".")[0],
               "created_at": f"2026-12-{run_id:02}T03:17:00Z", "head_sha": "0" * 40,
               "actor": {"login": actor},
               "updated_at": f"2026-12-{run_id:02}T05:00:00Z",
               "html_url": f"https://x.test/{run_id}"}
        if listed:
            self.runs[run_id] = run
        return run

    def file(self, title, body="", login=bot_issues.BOT, **extra):
        self.issues.append({"number": len(self.issues) + 1, "title": title, "body": body,
                            "user": {"login": login}, **extra})
        return self.issues[-1]

    def gh(self, *argv, stdin=None):
        url = next(a for a in argv if a.startswith("repos/"))
        path, _, query = url.removeprefix("repos/o/r/").partition("?")
        if "--paginate" in argv:
            assert "--slurp" in argv and "per_page=100" in query, argv
            key = {"jobs": "jobs", "runs": "workflow_runs"}.get(path.split("/")[-1])
            items = self.listing(path, query)
            pages = [items[i:i + 2] for i in range(0, len(items), 2)] or [[]]
            return json.dumps([{key: p} if key else p for p in pages])
        method, fields = argv[argv.index("-X") + 1], json.loads(stdin)
        if method in self.refuse:
            raise subprocess.CalledProcessError(1, "gh")
        if (method, path) == ("POST", "issues"):
            return json.dumps(self.file(**fields))
        number = int(path.split("/")[1])
        if method == "PATCH":
            self.issues[number - 1].update(fields)
        else:
            assert (method, path) == ("POST", f"issues/{number}/comments")
            if "COMMENT" in self.refuse:
                raise subprocess.CalledProcessError(1, "gh")
            self.comments.append((number, fields["body"]))
        return "{}"

    def listing(self, path, query):
        self.asked.append(path)
        match path.split("/"):
            case ["issues"]:
                closed = "state=closed" in query
                assert closed or "state=open" in query
                return [i for i in self.issues[::-1]  # newest first, like GitHub
                        if (i.get("state") == "closed") is closed]
            case ["actions", "runs"]:
                assert "branch=main&event=workflow_dispatch&status=completed" in query
                since = query.split("created=%3E%3D")[1].split("&")[0]
                return [r for r in reversed(self.runs.values())
                        if r["event"] == "workflow_dispatch" and r["created_at"] >= since]
            case ["issues", number, "comments"]:
                return [{"user": {"login": self.commenter}, "body": body}
                        for n, body in self.comments if n == int(number)]
            case ["actions", "workflows", lane, "runs"]:
                # The event is filtered in the script, not in the query: one lane keeps one
                # issue across both watched events.
                catching_up = "event=workflow_dispatch&" in query
                assert catching_up or "event=" not in query, query
                assert "branch=main&" in query and "&status=completed" in query
                since = query.split("created=%3E%3D")[1].split("&")[0]
                return [r for r in reversed(self.runs.values())
                        if r["workflow_id"] == lane.split(".")[0] and r["created_at"] >= since
                        and (r["event"] == "workflow_dispatch" or not catching_up)]
            case ["actions", "runs", number, "jobs"]:
                return [{"id": int(number) * 100 + i, "name": j["name"],
                         "conclusion": j["conclusion"], "runner_id": j["runner_id"],
                         "html_url": f"https://x.test/{number}/job/{i}",
                         "steps": [{"name": j["step"], "conclusion": "failure"}] * bool(j["step"])}
                        for i, j in enumerate(self.jobs[int(number)])]
            case ["check-runs", number, "annotations"]:
                run_id, index = divmod(int(number), 100)
                return [{"annotation_level": "warning", "message": "a warning"}] + [
                    {"annotation_level": "failure", "message": m}
                    for m in self.jobs[run_id][index]["errors"]]
        raise AssertionError(path)


class AlertCase(unittest.TestCase):
    def setUp(self):
        self.github = GitHub()
        for patch in (mock.patch.object(bot_issues, "gh", self.github.gh),
                      mock.patch.dict(os.environ, {"GITHUB_REPOSITORY": "o/r"})):
            patch.start()
            self.addCleanup(patch.stop)

    def handle(self, *args, **kwargs):
        return nightly_alert.handle(self.github.run(*args, **kwargs))

    @property
    def body(self):
        return self.github.issues[0]["body"]

    def assertComments(self, *expected):
        self.assertEqual(len(self.github.comments), len(expected), self.github.comments)
        for (_, comment), text in zip(self.github.comments, expected):
            self.assertIn(text, comment)


class Lifecycle(AlertCase):
    def test_failure_opens_one_issue_naming_the_failing_jobs(self):
        self.handle(1, "failure", job("ok", "success"),
                    job("proofs (a)", "failure", "bound too small",
                        "Process completed with exit code 1.", step="run kani"),
                    job("lint", "failure", "Process completed with exit code 2.", step="clippy"),
                    job("sibling", "cancelled", "The operation was canceled."))
        [issue] = self.github.issues
        self.assertEqual(issue["title"], "[nightly] kani.yml failures on main")
        self.assertIn("[`proofs (a)`](https://x.test/1/job/1) failed\n", self.body)
        self.assertIn("bound too small", self.body)
        self.assertIn("Failed step: clippy", self.body)
        for absent in ("sibling", "exit code", "a warning", "`ok`", "Error text"):
            self.assertNotIn(absent, self.body)
        self.assertComments()

    def test_a_dry_run_writes_nothing(self):
        run = self.github.run(1, "failure", job("a", "failure", Findings.SEED.format(1)))
        self.assertIn("=== comment ===", nightly_alert.handle(run, dry_run=True))
        self.assertEqual((self.github.issues, self.github.comments), ([], []))

    def test_the_same_run_twice_changes_nothing(self):
        self.handle(5, "failure", job("a", "failure"))
        self.handle(6, "failure", job("b", "failure"))
        before = json.dumps([self.github.issues, self.github.comments])
        self.handle(6, "failure", job("b", "failure"))
        self.assertEqual(json.dumps([self.github.issues, self.github.comments]), before)

    def test_only_jobs_new_to_the_episode_are_commented_on(self):
        for run_id, name in enumerate("abab", 1):
            other = "b" if name == "a" else "a"
            self.handle(run_id, "failure", job(name, "failure"), job(other, "success"))
        self.assertComments("Newly failing in [2026-12-02](https://x.test/2): `b`.")
        self.assertIn("https://x.test/4", self.body)
        self.assertIn("**Failing since:** [2026-12-01](https://x.test/1)", self.body)

    def test_another_shard_of_a_failing_job_is_listed_without_a_comment(self):
        self.handle(1, "failure", job("miri (shard 1/24)", "failure"), job("g1 lws", "failure"))
        self.handle(2, "failure", job("miri (shard 7/24)", "failure"), job("g12 lws", "failure"))
        self.assertComments()
        self.assertIn("`miri (shard 7/24)`", self.body)
        self.handle(3, "failure", job("miri doctests", "failure"), job("g3 geo", "failure"))
        self.assertComments("`g3 geo`, `miri doctests`")

    def test_recovery_closes_the_issue_and_a_relapse_comments_if_reopened(self):
        self.handle(1, "failure", job("a", "failure"))
        self.handle(2, "success", job("a", "success"))
        self.handle(3, "success", job("a", "success"))
        self.assertIn("passes again", self.body)
        self.assertNotIn("`a`", self.body.split("-->")[1])
        self.assertEqual(self.github.issues[0].get("state"), "closed")
        self.assertComments()
        self.github.issues[0]["state"] = "open"
        self.handle(4, "failure", job("a", "failure"))
        self.assertIn("**Failing since:** [2026-12-04]", self.body)
        self.assertComments("Failing again in [2026-12-04](https://x.test/4): `a`.")
        self.assertEqual(len(self.github.issues), 1)

    def test_a_job_leaves_the_list_only_by_passing(self):
        self.handle(1, "failure", job("mutants", "failure"))
        self.handle(2, "failure", job("mutants", "skipped"), job("wasm", "failure"))
        self.assertIn("`mutants`](https://x.test/1/job/0) failed on 2026-12-01, not run since",
                      self.body)
        self.handle(3, "success", job("wasm", "success"))
        self.assertIn("passed, but without every job", self.body)
        self.assertIn("not run since", self.body)
        self.handle(4, "success", job("mutants", "success"))
        self.assertIn("passes again", self.body)

    def test_a_job_that_cannot_fail_the_run_is_still_reported(self):
        # These lanes no longer run on pull requests, so a `continue-on-error` job that
        # fails on main is seen by nobody: the run is green and the health report says
        # PASS. The issue is the only place it can be heard.
        advisory = job("advisory", "failure", "red but tolerated")
        self.handle(1, "failure", advisory, job("gate", "failure"))
        self.handle(2, "success", advisory, job("gate", "success"))
        self.assertNotIn("passes again", self.body)
        self.assertIn("ADVISORY jobs only", self.body)
        self.assertIn("advisory: the run stayed green", self.body)
        self.assertIn("red but tolerated", self.body)

    def test_an_advisory_failure_opens_the_issue_on_its_own(self):
        # The run concluded success, so the old code returned before reading any job.
        self.handle(1, "success", job("advisory", "failure", "red but tolerated"),
                    job("gate", "success"))
        self.assertEqual(len(self.github.issues), 1, self.github.issues)
        self.assertIn("ADVISORY jobs only", self.body)

    def test_an_advisory_job_leaves_the_list_by_passing(self):
        advisory = job("advisory", "failure", "red but tolerated")
        self.handle(1, "success", advisory, job("gate", "success"))
        self.handle(2, "success", job("advisory", "success"), job("gate", "success"))
        self.assertIn("passes again", self.body)

    def test_a_cancelled_job_inside_a_green_run_is_not_news(self):
        # A matrix row that was never scheduled, inside a run the other rows carried to
        # green: there is no failure to report, and saying so every run would be noise.
        self.handle(1, "success", job("never-scheduled", "cancelled"), job("gate", "success"))
        self.assertEqual(len(self.github.issues), 0, self.github.issues)

    def test_a_run_nobody_took_says_so_instead_of_linking_a_blank_failure(self):
        # The v0.1.10 shape: the RUN concluded `failure` while its only trouble was a job
        # no runner accepted. No job reached a verdict and no step failed, so without this
        # the issue is a bare link to a run with nothing in it.
        self.handle(1, "failure",
                    job("macos thing", "cancelled",
                        "The job was not acquired by Runner of type hosted even after "
                        "multiple attempts"),
                    job("gate", "success"))
        self.assertIn("No runner accepted macos thing", self.body)
        self.assertIn("Nothing here is a verdict on the code", self.body)
        self.assertIn("/actions/runs/1/rerun", self.body)

    def test_a_rerun_that_passes_is_a_recovery(self):
        self.handle(1, "failure", job("a", "failure"))
        self.handle(1, "success", job("a", "success"), attempt=2)
        self.assertIn("passes again", self.body)

    def test_passing_lane_without_an_issue_does_nothing(self):
        self.handle(1, "success", job("a", "success"))
        self.assertEqual(self.github.issues, [])


class OutOfOrder(AlertCase):
    """Run 1 (weekly, long) completes after the nightly run 2."""

    def late(self, newer, *jobs):
        self.github.run(2, *newer)
        return self.handle(1, "failure", *jobs)

    def test_no_issue_for_a_job_a_newer_run_passed(self):
        self.assertIn("newer run", self.late(("success", job("a", "success")), job("a", "failure")))
        self.assertEqual(self.github.issues, [])

    def test_a_job_only_the_older_run_ran_is_added(self):
        self.late(("success", job("a", "success"), job("weekly", "skipped")),
                  job("a", "failure"), job("weekly", "failure"))
        self.assertIn("`weekly`](https://x.test/1/job/1) failed on 2026-12-01, not run", self.body)
        self.assertNotIn("`a`", self.body)
        self.assertIn("**Latest run:** [2026-12-02](https://x.test/2), `success`", self.body)
        self.handle(3, "success", job("weekly", "success"))
        self.assertIn("passes again", self.body)

    def test_an_older_run_does_not_override_a_newer_verdict(self):
        self.handle(2, "failure", job("a", "failure"), job("slow", "cancelled", Cancelled.TIMEOUT))
        self.handle(1, "failure", job("a", "success"), job("slow", "success"),
                    job("weekly", "failure"))
        for name in ("a", "slow", "weekly"):
            self.assertIn(f"[`{name}`]", self.body)
        self.assertComments("Newly failing in [2026-12-01](https://x.test/1): `weekly`.")


class Findings(AlertCase):
    SEED = "Finding {0:012x}\n1 failing seed(s): {0}\nReplay: run {0} 1\nFIRST FAILING CASE:\nq{0}"

    def night(self, run_id, *seeds, conclusion="failure"):
        jobs = [job("shard", "failure", self.SEED.format(s)) for s in seeds]
        self.handle(run_id, conclusion, *(jobs or [job("shard", "success")]),
                    lane="differential.yml")

    def test_every_finding_is_its_own_comment_and_survives(self):
        self.night(1, 11)
        self.night(2, 22)
        self.night(3, 11)
        self.night(4, conclusion="success")
        self.assertComments("Replay: run 11 1\nFIRST FAILING CASE:\nq11", "Replay: run 22 1")
        self.assertIn("**Findings:** 2", self.body)
        self.assertNotIn("Replay", self.body)

    def test_a_moving_lane_never_claims_a_recovery(self):
        self.night(1, 11)
        self.night(2, conclusion="success")
        self.assertIn("a later window passed; the findings below still need a replay", self.body)
        self.assertNotIn("passes again", self.body)
        self.assertNotEqual(self.github.issues[0].get("state"), "closed")
        self.night(3, 11)  # the same finding is not news
        self.assertEqual(len(self.github.comments), 1)

    def test_a_failure_without_a_finding_still_comments(self):
        self.night(1, 11)
        self.handle(2, "failure", job("build", "failure", "no space"), lane="differential.yml")
        self.assertComments("Replay", "Newly failing in [2026-12-02](https://x.test/2): `build`.")
        self.assertIn("no space", self.body)

    def test_a_marker_in_someone_elses_comment_does_not_count(self):
        self.night(1, 11)
        self.github.commenter = "someone"
        self.night(2, 11)
        self.assertComments("Replay: run 11 1", "Replay: run 11 1")

    def test_several_shards_each_keep_their_finding(self):
        self.night(1, *range(1, 25))
        self.assertEqual(len(self.github.comments), 24)
        self.assertNotIn("Error text", self.body)
        self.assertNotIn("Replay", self.body)


class FailedWrites(AlertCase):
    def test_a_lost_comment_is_an_error_and_the_retry_posts_it_once(self):
        self.handle(1, "failure", job("a", "failure"))
        for refused in ("COMMENT", "PATCH"):
            self.github.refuse = {refused}
            with self.assertRaises(subprocess.CalledProcessError):
                self.handle(2, "failure", job("b", "failure"))
        self.github.refuse = set()
        self.handle(2, "failure", job("b", "failure"))
        self.assertComments("Newly failing")
        self.assertIn("`b`", self.body)

    def test_a_finding_lost_while_opening_the_issue_is_posted_by_the_retry(self):
        finding = job("shard", "failure", Findings.SEED.format(7))
        self.github.refuse = {"COMMENT"}
        with self.assertRaises(subprocess.CalledProcessError):
            self.handle(1, "failure", finding)
        self.github.refuse = set()
        self.handle(1, "failure", finding)
        self.assertEqual(len(self.github.issues), 1)
        self.assertComments("Replay: run 7 1")

    def test_a_failing_gh_is_never_an_answer(self):
        with tempfile.TemporaryDirectory() as tmp:
            fake = Path(tmp, "gh")
            fake.write_text("#!/bin/sh\necho '[[]]'\nexit 1\n", encoding="utf-8")
            fake.chmod(0o755)
            with mock.patch.dict(os.environ, {"PATH": f"{tmp}:{os.environ['PATH']}"}), \
                    self.assertRaises(subprocess.CalledProcessError):
                REAL_GH("api", "--paginate", "x")


class Cancelled(AlertCase):
    SUPERSEDED = "Canceling since a higher priority waiting request for kani exists"
    TIMEOUT = "The job has exceeded the maximum execution time of 2h0m0s"

    def test_superseded_or_stopped_runs_are_not_failures(self):
        self.handle(1, "cancelled", job("a", "cancelled", self.SUPERSEDED))
        self.handle(2, "cancelled", job("a", "failure", "The run was canceled by @someone."))
        self.handle(3, "cancelled", job("a", "cancelled"))
        self.assertEqual(self.github.issues, [])

    def test_a_failed_push_run_on_main_files_the_lane_s_issue(self):
        self.handle(1, "failure", job("site-e2e", "failure", "axe found a violation"),
                    lane="site-e2e.yml", event="push")
        [issue] = self.github.issues
        self.assertEqual(issue["title"], "[nightly] site-e2e.yml failures on main")
        self.assertIn("`site-e2e.yml` is failing on `main`.", self.body)
        self.assertIn("on `push`", self.body)
        self.assertIn("axe found a violation", self.body)

    def test_a_push_run_replaced_while_it_waited_files_nothing(self):
        # A replaced run may have no job at all.
        self.handle(1, "cancelled", lane="site-e2e.yml", event="push")
        self.handle(2, "cancelled", job("site-e2e", "cancelled", self.SUPERSEDED),
                    lane="site-e2e.yml", event="push")
        self.assertEqual(self.github.issues, [])

    def test_a_passing_run_of_either_event_clears_the_lane(self):
        self.handle(1, "failure", job("forge", "failure", "a forged proof verified"),
                    lane="zk-toolchain.yml", event="schedule")
        self.assertIn("is failing on `main`", self.body)
        self.handle(2, "success", job("forge", "success"), lane="zk-toolchain.yml", event="push")
        self.assertIn("passes again", self.body)
        self.assertEqual(len(self.github.issues), 1)

    def test_a_run_of_an_unwatched_event_never_judges_a_failing_job(self):
        # A lane outside ci/post-merge.toml, and a person's short run of one that asks for its own.
        for issues, lane in enumerate(("scorecard.yml", "nightly-full-sweep.yml"), 1):
            with self.subTest(lane):
                by_hand = {"lane": lane, "event": "workflow_dispatch", "actor": "someone"}
                self.handle(1, "failure", job("a", "failure"), lane=lane)
                self.github.run(2, "success", job("a", "success"), **by_hand)
                self.handle(1, "failure", job("a", "failure"), lane=lane)
                self.handle(3, "success", job("a", "success"), **by_hand)
                self.assertEqual(len(self.github.issues), issues)
                self.assertIn("is failing on `main`", self.github.issues[-1]["body"])
        self.handle(4, "failure", job("b", "failure"), lane="codeql.yml",
                    event="workflow_dispatch")
        self.assertEqual(len(self.github.issues), 2)
        self.handle(5, "success", job("a", "success"), lane="nightly-full-sweep.yml",
                    event="workflow_dispatch")
        self.assertIn("passes again", self.github.issues[-1]["body"])

    def test_a_daily_check_keeps_its_issue_whoever_starts_it(self):
        for run_id, conclusion, words in ((1, "failure", "is failing on `main`"),
                                          (2, "success", "passes again")):
            self.handle(run_id, conclusion, job("a", conclusion), lane="kani.yml",
                        event="workflow_dispatch", actor="someone")
            self.assertIn(words, self.body)

    def test_a_suite_started_after_merges_files_and_clears_its_issue(self):
        for run_id, conclusion, words in ((1, "failure", "is failing on `main`"),
                                          (2, "success", "passes again")):
            self.handle(run_id, conclusion, job("a", conclusion), lane="ci-main.yml",
                        event="workflow_dispatch")
            self.assertIn(words, self.body)
        self.assertEqual(len(self.github.issues), 1)

    def finished(self, run_id, conclusion, minutes, lane="ci-main.yml", event="workflow_dispatch"):
        end = NOW - timedelta(minutes=minutes)
        self.github.run(run_id, conclusion, job("a", conclusion), lane=lane, event=event).update(
            created_at=f"{end - timedelta(hours=2):%Y-%m-%dT%H:%M:%SZ}",
            updated_at=f"{end:%Y-%m-%dT%H:%M:%SZ}")

    def catch_up(self, *runs, whole=True):
        """`runs`: (id, conclusion, minutes since it finished); returns what was printed."""
        for run_id, conclusion, minutes in runs:
            self.finished(run_id, conclusion, minutes)
        out = io.StringIO()
        with mock.patch.object(nightly_alert, "datetime", FixedClock), \
                contextlib.redirect_stdout(out):
            self.assertIs(nightly_alert.catch_up(), whole)
        return out.getvalue()

    def test_the_catch_up_records_a_failure_that_no_alert_recorded(self):
        self.catch_up((29, "failure", 45))
        self.assertIn("`ci-main.yml` is failing on `main`.", self.body)
        self.assertEqual(self.catch_up(), "")  # recorded now
        self.catch_up((30, "success", 40))
        self.assertIn("passes again", self.body)
        self.assertEqual(len(self.github.issues), 1)

    def test_catch_up_closes_a_recovered_issue_across_events(self):
        self.handle(27, "failure", job("a", "failure"), job("b", "failure"),
                    lane="post-merge.yml", event="push")
        self.finished(28, "success", 0, "post-merge.yml", "schedule")
        self.github.jobs[28] = [job("a", "success"), job("b", "skipped")]
        self.catch_up()
        self.assertIn("passed, but without every job", self.body)
        self.assertNotEqual(self.github.issues[0].get("state"), "closed")
        self.finished(29, "success", 0, "post-merge.yml", "push")
        self.github.jobs[29] = [job("b", "success")]
        self.catch_up()
        self.assertIn("passes again", self.body)
        self.assertIn("https://x.test/29", self.body)
        self.assertEqual(self.github.issues[0].get("state"), "closed")
        self.assertEqual(self.catch_up(), "")

    def test_catch_up_reports_a_red_job_in_a_green_run(self):
        self.finished(29, "success", 0, "gui.yml")
        self.github.jobs[29] = [job("gate", "success"), job("desktop", "failure", "screen froze")]
        self.catch_up()
        self.assertEqual(len(self.github.issues), 1)
        self.assertIn("ADVISORY jobs only", self.body)
        self.assertIn("[`desktop`](https://x.test/29/job/1)", self.body)
        self.assertIn("screen froze", self.body)
        self.assertNotIn("`gate`", self.body)

    def test_a_late_failure_linking_a_newer_pass_does_not_hide_the_recovery(self):
        self.handle(26, "failure", job("a", "failure"), lane="scorecard.yml")
        self.finished(29, "success", 0, "scorecard.yml", "schedule")
        self.handle(28, "failure", job("a", "failure"), lane="scorecard.yml")
        self.assertIn("https://x.test/29", self.body)
        self.catch_up()
        self.assertEqual(self.github.issues[0].get("state"), "closed")

    def test_catch_up_distinguishes_a_timeout_from_a_replaced_run(self):
        self.finished(28, "cancelled", 0, "codeql.yml", "schedule")
        self.github.jobs[28] = [job("slow", "cancelled", self.TIMEOUT, runner_id=42)]
        self.finished(29, "cancelled", 0, "post-merge.yml", "push")
        self.github.jobs[29] = [job("waiting", "cancelled", self.SUPERSEDED, runner_id=0)]
        self.catch_up()
        self.assertEqual([i["title"] for i in self.github.issues],
                         ["[nightly] codeql.yml failures on main"])
        self.assertIn(self.TIMEOUT, self.body)
        self.assertIn("[`slow`](https://x.test/28/job/0)", self.body)
        self.assertNotIn("check-runs/2900/annotations", self.github.asked)

    def test_one_pass_reads_only_runs_that_can_change_an_issue(self):
        self.handle(20, "failure", job("a", "failure"), lane="scorecard.yml")
        self.finished(21, "success", 0, "scorecard.yml", "schedule")
        self.finished(22, "failure", 45, "gui.yml")
        self.finished(23, "success", 0, "gui.yml")
        self.github.jobs[23] = [job("desktop", "failure", "red inside green")]
        self.finished(24, "cancelled", 0, "post-merge.yml", "push")
        self.github.jobs[24] = [job("start", "cancelled", self.TIMEOUT)]
        self.finished(25, "success", 45, "ci-main.yml")
        self.finished(26, "failure", 45, "dependency-monitoring.yml", "schedule")
        self.finished(27, "failure", 45, "release-plz.yml", "push")
        self.finished(28, "failure", 45, "miri.yml", "pull_request")
        self.finished(29, "failure", 45, "post-merge.yml", "workflow_dispatch")
        self.github.asked.clear()
        self.catch_up()
        self.assertEqual(self.github.issues[0].get("state"), "closed")
        self.assertCountEqual([i["title"] for i in self.github.issues[1:]], [
            "[nightly] gui.yml failures on main", "[nightly] post-merge.yml failures on main"])
        paths = self.github.asked
        listings = [path for path in paths if path.endswith("/runs")]
        self.assertCountEqual(listings, ["actions/runs"] + [
            f"actions/workflows/{name}/runs" for name, doc in WORKFLOWS.items()
            if name == "mutants.yml" or ("schedule" in triggers(doc)
                                        and doc["name"] != "dependency-monitoring")])
        self.assertCountEqual([path for path in paths if path.endswith("/jobs")],
                              [f"actions/runs/{n}/jobs" for n in (21, 23, 24)])
        self.assertEqual(paths.count("issues"), 2)
        paths.clear()
        self.catch_up()
        self.assertFalse([path for path in paths if path.endswith("/jobs")])

    def test_catch_up_dry_run_previews_changes_without_writing(self):
        self.handle(27, "failure", job("a", "failure"), lane="post-merge.yml")
        self.finished(28, "success", 0, "post-merge.yml", "push")
        self.finished(29, "failure", 45, "gui.yml")
        self.github.refuse = {"PATCH", "POST"}
        out = io.StringIO()
        del os.environ["GITHUB_REPOSITORY"]
        with mock.patch.object(sys, "argv", ["nightly_alert.py", "--catch-up", "--dry-run"]), \
                mock.patch.object(main_health, "remote_url", return_value="o/r"), \
                mock.patch.object(nightly_alert, "datetime", FixedClock), \
                contextlib.redirect_stdout(out), self.assertRaises(SystemExit) as done:
            nightly_alert.main()
        self.assertEqual(done.exception.code, 0)
        self.assertIn("passes again", out.getvalue())
        self.assertIn("`gui.yml` is failing", out.getvalue())
        self.assertEqual(len(self.github.issues), 1)
        self.assertIn("is failing", self.body)

    def test_catch_up_tracks_attempts_even_when_the_run_url_is_already_in_the_issue(self):
        self.finished(29, "failure", 45)
        self.github.jobs[29] = [job("mac", "cancelled", "The job was not acquired by Runner")]
        self.catch_up()
        self.assertIn("No runner accepted mac", self.body)
        self.github.runs[29]["run_attempt"] = 2
        self.github.jobs[29] = [job("mac", "failure", "the test failed")]
        self.catch_up()
        self.assertIn("the test failed", self.body)
        self.assertNotIn("No runner accepted", self.body)
        self.assertIn("https://x.test/29/attempts/2", self.body)
        self.assertEqual(self.catch_up(), "")
        self.github.runs[29].update(run_attempt=3, conclusion="success",
                                    updated_at=(NOW - timedelta(hours=3)).isoformat())
        self.github.jobs[29] = [job("mac", "success")]
        self.catch_up()
        self.assertIn("passes again", self.body)
        self.assertIn("https://x.test/29/attempts/3", self.body)
        self.assertEqual(self.catch_up(), "")
        self.assertEqual(len(self.github.issues), 1)

    def test_the_catch_up_judges_a_suite_by_its_newest_verdict(self):
        self.catch_up((28, "failure", 100), (29, "success", 45), (30, "cancelled", 40))
        self.assertEqual([p for p in self.github.asked if p.endswith("/jobs")],
                         ["actions/runs/30/jobs"])
        self.assertEqual(self.github.issues, [])

    def test_the_catch_up_leaves_fresh_and_old_runs_alone(self):
        self.assertEqual(self.catch_up((29, "failure", 10)), "")
        self.assertEqual(self.catch_up((29, "failure", 25 * 60)), "")
        self.assertEqual(self.catch_up((29, "success", 3 * 60)), "")
        self.assertEqual(self.github.issues, [])

    def test_the_catch_up_records_a_failure_after_hours_without_a_scheduled_run(self):
        self.catch_up((29, "failure", 23 * 60))
        self.assertIn("`ci-main.yml` is failing on `main`.", self.body)

    def test_the_catch_up_sees_a_sweep_that_ran_for_days(self):
        for run_id, lane in ((27, "mutants.yml"), (28, "ci-main.yml")):
            self.finished(run_id, "failure", 45, lane=lane)
            self.github.runs[run_id]["created_at"] = "2026-12-20T00:00:00Z"
        self.catch_up()
        self.assertEqual([i["title"] for i in self.github.issues],
                         ["[nightly] mutants.yml failures on main"])

    def test_the_catch_up_sees_a_red_job_in_a_green_sweep_for_a_day(self):
        # The jobs of the sweep have `continue-on-error`, so the run passes without them.
        for minutes, issues in ((45, 1), (10 * 60, 1), (23 * 60, 1), (25 * 60, 0)):
            with self.subTest(minutes):
                self.github.issues = []
                self.finished(29, "success", minutes, lane="mutants.yml")
                self.github.jobs[29] = (job("whole", "success"), job("part", "failure", "x"))
                self.catch_up()
                self.assertEqual(len(self.github.issues), issues)
                if issues:
                    self.assertIn("`part`", self.body)

    def test_the_catch_up_goes_on_when_one_listing_cannot_be_read(self):
        self.assertLessEqual(set(nightly_alert.CATCH_UP_SLOW), set(post_merge.suites()))
        listing = self.github.listing
        self.finished(28, "failure", 45, lane="mutants.yml")
        self.finished(29, "failure", 45)
        self.github.runs[28]["created_at"] = "2026-12-20T00:00:00Z"  # only in its own listing
        for path, lane in (("actions/workflows/mutants.yml/runs", "ci-main.yml"),
                           ("actions/runs", "mutants.yml")):
            def broken(asked, query, path=path):
                if asked == path:
                    raise subprocess.CalledProcessError(1, "gh")
                return listing(asked, query)
            with self.subTest(path), mock.patch.object(self.github, "listing", broken):
                self.github.issues = []
                self.assertIn("could not be listed", self.catch_up(whole=False))
                self.assertEqual([i["title"] for i in self.github.issues],
                                 [f"[nightly] {lane} failures on main"])

    def test_a_run_without_an_actor_stops_nothing(self):
        self.finished(28, "failure", 45)
        self.finished(29, "failure", 45, lane="ci.yml")
        self.github.runs[29]["actor"] = None
        self.catch_up()
        self.assertEqual([i["title"] for i in self.github.issues],
                         ["[nightly] ci-main.yml failures on main"])

    def test_the_catch_up_clears_an_open_issue_after_hours_without_a_scheduled_run(self):
        self.catch_up((29, "failure", 24 * 60 - 1))
        self.catch_up((30, "success", 23 * 60))
        self.assertIn("passes again", self.body)
        # Recorded now, so the next call asks for nothing.
        self.assertEqual(self.catch_up(), "")

    def test_the_catch_up_does_not_reopen_a_closed_issue(self):
        self.catch_up((29, "failure", 45))
        self.github.issues[0]["state"] = "closed"
        self.assertEqual(self.catch_up(), "")
        self.assertEqual(len(self.github.issues), 1)

    def test_only_earlier_bot_issues_can_mark_an_attempt_as_recorded(self):
        for run_id, lane, extra in ((26, "gui.yml", {}), (27, "js.yml", {"login": "someone"}),
                                    (28, "ci-main.yml", {"pull_request": {}})):
            self.finished(run_id, "failure", 45, lane)
            self.github.file(f"[nightly] {lane} failures on main",
                             f"**Latest run:** [date](https://x.test/{run_id})",
                             state="closed", **extra)
        self.finished(29, "skipped", 0, "ci-main.yml")
        self.catch_up()
        self.assertCountEqual([i["title"] for i in self.github.issues[3:]], [
            "[nightly] js.yml failures on main", "[nightly] ci-main.yml failures on main"])
        self.assertCountEqual([p for p in self.github.asked if p.endswith("/jobs")],
                              ["actions/runs/27/jobs", "actions/runs/28/jobs"])

    def test_the_catch_up_handles_the_other_suites_when_one_cannot_be_read(self):
        listing = self.github.listing

        def broken(path, query):
            if path == "actions/runs/29/jobs":
                raise subprocess.CalledProcessError(1, "gh")
            return listing(path, query)
        self.finished(28, "failure", 45, lane="js.yml")
        self.finished(29, "failure", 45)
        with mock.patch.object(self.github, "listing", broken):
            self.assertIn("::error::ci-main.yml", self.catch_up(whole=False))
        self.assertEqual(len(self.github.issues), 1)

    def test_an_annotation_without_a_message_stops_nothing(self):
        for run_id, lane in ((28, "js.yml"), (29, "ci-main.yml")):
            self.finished(run_id, "failure", 45, lane=lane)
        self.github.jobs[28] = (job("a", "failure", None),)
        self.catch_up()
        self.assertEqual(len(self.github.issues), 2)

    def test_an_unexpected_answer_about_one_suite_leaves_the_others_alone(self):
        listing = self.github.listing
        self.finished(28, "failure", 45, lane="js.yml")
        self.finished(29, "failure", 45)
        for answer in (None, [None], [{"id": 1, "name": None}]):
            with self.subTest(answer), mock.patch.object(
                    self.github, "listing", lambda path, query, answer=answer: answer
                    if path == "actions/runs/28/jobs" else listing(path, query)):
                self.github.issues = []
                self.assertIn("::error::js.yml", self.catch_up(whole=False))
                self.assertIn("`ci-main.yml` is failing", self.body)

    def test_the_catch_up_reads_the_issues_once(self):
        for run_id, lane in enumerate(("js.yml", "gui.yml", "python.yml", "ci-main.yml"), 26):
            self.finished(run_id, "success" if run_id < 29 else "failure", 45, lane=lane)
        self.catch_up()
        self.assertEqual(len(self.github.issues), 1)
        self.assertEqual(self.github.asked.count("issues"), 2)  # the open and the closed ones

    def test_the_catch_up_opens_one_issue_for_two_failures(self):
        self.finished(28, "failure", 100)
        self.github.run(29, "cancelled", job("slow", "cancelled", self.TIMEOUT),
                        lane="ci-main.yml", event="workflow_dispatch").update(
            created_at=f"{NOW - timedelta(hours=2):%Y-%m-%dT%H:%M:%SZ}",
            updated_at=f"{NOW - timedelta(minutes=45):%Y-%m-%dT%H:%M:%SZ}")
        self.catch_up()
        self.assertEqual(len(self.github.issues), 1)
        self.assertIn("`slow`", self.body)
        self.assertIn("`a`", self.body)
        self.assertIn("**Latest run:** [2026-12-30](https://x.test/29)", self.body)
        self.assertEqual(self.github.asked.count("issues"), 2)
        self.assertEqual(self.catch_up(), "")

    def test_a_job_timeout_is_a_failure_although_github_says_cancelled(self):
        self.handle(1, "cancelled", job("slow", "cancelled", self.TIMEOUT))
        self.assertIn("exceeded the maximum execution time", self.body)

    def test_a_failed_job_in_a_cancelled_run_is_a_failure(self):
        self.handle(1, "cancelled", job("bad", "failure", "boom"),
                    job("rest", "cancelled", self.SUPERSEDED))
        self.assertIn("`bad`", self.body)
        self.assertNotIn("`rest`", self.body)

    def test_a_run_without_a_failed_job_is_listed_itself(self):
        self.handle(1, "startup_failure")
        self.assertIn("[`(the run itself)`](https://x.test/1) failed", self.body)
        self.handle(2, "success", job("a", "success"))
        self.assertIn("passes again", self.body)

    def test_a_run_with_a_job_still_waiting_for_a_runner_lane_files_nothing(self):
        # `gh run rerun` can reopen a run between its completion event and this read.
        self.handle(1, None, job("done", "failure", "boom"), job("waiting", None))
        self.assertEqual(self.github.issues, [])

    def test_other_conclusions(self):
        self.handle(1, "timed_out", job("a", "timed_out"))
        self.handle(3, "skipped", lane="fuzz.yml")
        self.assertEqual(len(self.github.issues), 1)


class Lookup(AlertCase):
    def test_every_page_is_read_and_only_the_bots_issues_count(self):
        self.handle(1, "failure", job("a", "failure"))
        title, body = "[nightly] kani.yml failures on main", self.github.issues.pop()["body"]
        self.github.file(title, body, login="someone")
        self.github.file(title, body, pull_request={})
        issue = self.github.file(title, body)
        for n in range(4):
            self.github.file(f"noise {n}")
        self.handle(2, "failure", job("a", "failure"))
        self.assertEqual(len(self.github.issues), 7)
        self.assertEqual([i for i in self.github.issues if "https://x.test/2" in i["body"]], [issue])

    def test_lanes_with_a_common_prefix_stay_apart(self):
        for name in ("differential-update", "differential"):
            self.handle(1, "failure", job("a", "failure"), lane=f"{name}.yml")
        self.assertEqual(len(self.github.issues), 2)

    def test_a_malformed_record_affects_its_own_lane_only(self):
        broken = "<!-- nightly-alert {broken} -->"
        self.github.file("[nightly] miri.yml failures on main", broken)
        self.handle(1, "failure", job("a", "failure"))
        self.assertEqual((len(self.github.issues), self.github.issues[0]["body"]), (2, broken))
        out = io.StringIO()
        with contextlib.redirect_stdout(out):
            self.handle(1, "failure", job("b", "failure"), lane="miri.yml")
        self.assertIn("::warning::#1 has no readable record", out.getvalue())
        self.assertEqual(len(self.github.issues), 2)
        self.assertIn("`b`", self.body)

    def test_an_unreadable_listing_files_nothing(self):
        listing = self.github.listing

        def broken(path, query):
            if path == "issues":
                raise subprocess.CalledProcessError(1, "gh")
            return listing(path, query)
        self.github.listing = broken
        with self.assertRaises(subprocess.CalledProcessError):
            self.handle(1, "failure", job("a", "failure"))
        self.assertEqual(self.github.issues, [])

    def test_benchmark_issues_use_the_same_lookup(self):
        spec = importlib.util.spec_from_file_location("triage", ROOT / "scripts/bench-triage.py")
        triage = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(triage)
        self.github.file("[bench-flake] suite=q+parse: benchmarks")
        self.assertIsNone(triage.find_open_issue("[bench-flake]", "suite=q"))
        self.github.file("[bench-flake] suite=q: benchmarks")
        self.github.file("noise")
        self.assertEqual(triage.find_open_issue("[bench-flake]", "suite=q"), "2")
        with mock.patch.object(self.github, "listing", side_effect=KeyError("jobs")), \
                self.assertRaises(KeyError):
            triage.find_open_issue("[bench-flake]", "suite=q")


class HostileText(AlertCase):
    def test_fence_outgrows_any_backtick_run(self):
        for text in ("plain", "a ``` b", "`````\n# heading\n```"):
            first, *_, last = bot_issues.fence(text).split("\n")
            self.assertNotIn(last, text)
            self.assertEqual(first, last + "text")
            self.assertGreaterEqual(len(last), 3)

    def test_job_text_cannot_break_out(self):
        name = 'a` --> <!-- nightly-alert {"lane": "miri.yml"} -->'
        self.handle(1, "failure", job(name, "failure", "```\n@everyone"))
        body = self.github.issues[0]["body"]
        self.assertIn("````text\n```\n@everyone\n````", body)
        header = next(line for line in body.split("\n") if line.startswith("<!--"))
        self.assertEqual(header.index("-->"), len(header) - 3)
        issue, state = nightly_alert.find_issue("kani.yml")
        self.assertEqual((issue["number"], list(state["jobs"])), (1, [name]))
        self.assertEqual(nightly_alert.find_issue("miri.yml"), (None, {}))

    def test_a_huge_failure_fits_in_one_issue(self):
        self.handle(1, "failure", *[
            job(f"shard {i} " + "n" * 90, "failure", "e" * 4096, step="s" * 90) for i in range(99)])
        body = self.github.issues[0]["body"]
        self.assertLess(len(body), 65536)
        self.assertIn("- and 49 more, on [2026-12-01](https://x.test/1)", body)
        shown = body.count("eeee\n```")
        self.assertGreater(shown, 0)
        # Every one of these errors is cut or left out, and said to be.
        self.assertIn("missing or cut here for 99 job(s)", body)

    def test_error_text_left_out_for_length_is_counted(self):
        self.handle(1, "failure", *[
            job(f"shard {i:02}", "failure", f"start {i:02} " + "e" * 3000) for i in range(30)])
        body = self.github.issues[0]["body"]
        shown = sum(f"start {i:02}" in body for i in range(30))
        self.assertTrue(0 < shown < 30)
        self.assertIn(f"missing or cut here for {30 - shown} job(s): follow the job links", body)


class Finding(unittest.TestCase):
    CASE = "seed=42\n--- query ---\nSELECT * {}\n--- graph ---\n<s> <p> <o> ."
    LOG = ("MISMATCH seed=42\nVIOLATION seed=42 oracle=tlp: x\nENGINE-FAILURE seed=57 oracle=tlp: y\n"
           "@SUMMARY 0..9 : checked=9\n\nFIRST FAILING CASE:\n" + CASE + "\n")

    def report(self, log, replay="run {seed} {count}", limit=3500):
        return ci_report_finding.report("t", log, replay, "100", "900", limit)

    def key(self, log, title="t"):
        found = nightly_alert.FINDING_RE.match(
            ci_report_finding.report(title, log, "", "0", "9", 3500))
        return found[1]

    def test_a_finding_is_identified_by_lane_and_seeds(self):
        log = self.LOG.replace("@SUMMARY", "fuzz[path] seeds")
        self.assertEqual(self.key(log), self.key(log.replace("checked=9", "checked=8")))
        self.assertNotEqual(self.key(log), self.key(log.replace("57", "58")))
        self.assertNotEqual(self.key(log), self.key(log, "other shard"))

    def test_a_crash_is_identified_by_its_site(self):
        def crash(target="parse_n3", site="src/n3.rs:4:2", digest="0" * 40):
            return (f"#{digest[:3]} NEW\nthread '<unnamed>' (71) panicked at {site}:\nboom\n"
                    f"SUMMARY: libFuzzer: deadly signal\nartifact_prefix='x'; Test unit written "
                    f"to /fuzz/artifacts/{target}/crash-{digest}\nBase64: Zm9v\n" + "tail\n" * 2000)
        self.assertEqual(self.key(crash()), self.key(crash(digest="1" * 40)))
        self.assertNotEqual(self.key(crash()), self.key(crash(site="src/n3.rs:9:9")))
        self.assertNotEqual(self.key(crash()), self.key(crash(target="parse_ttl")))
        text = self.report(crash())
        for line in ("panicked at src/n3.rs:4:2", "crash-" + "0" * 40, "Base64: Zm9v"):
            self.assertIn(line, text)
        self.assertLessEqual(len(text), 3500)

    def test_a_failure_without_seeds_keeps_its_key_the_next_night(self):
        for text in ("   Compiling a v{0}\nERROR: fuzz[bgp] checked 0 of 9 seeds\nseeds {0}..{0}1",
                     "SUMMARY: AddressSanitizer: {0} byte(s) leaked in {0} allocation(s).",
                     "SUMMARY: AddressSanitizer: SEGV (/t/parse_n3+0x{1}) (BuildId: " + "{1}" * 20 + ")",
                     "seeds {0}..{0}1\nkilled after {0}s"):
            self.assertEqual(self.key(text.format(1, "a1")),
                             self.key(text.format(2, "2b")), text)
        self.assertNotEqual(self.key("noise\nno such file"), self.key("noise\nkilled"))
        self.assertNotEqual(self.key("ERROR: no seeds\nend"), self.key("ERROR: no graph\nend"))

    def test_seeds_replay_summary_and_case(self):
        for prefix in ("fuzz[path] seeds", "update-fuzz seeds", "metamorph seeds"):
            text = self.report(self.LOG.replace("@SUMMARY", prefix))
            self.assertIn("t\n2 failing seed(s): 42, 57\nReplay: run 42 1\n" + prefix, text)
            self.assertIn(self.CASE, text)

    def test_report_finding_for_an_unreviewed_split_or_dead_oracle(self):
        for marker, bucket in (("UNREVIEWED-SPLIT", "unreviewed_split"),
                               ("ENGINE-FAILURE", "jena_failed")):
            summary = f"fuzz[ask] seeds 40..50 : checked=10 full_mismatch=0 count_mismatch=0 {bucket}=1"
            log = f"{marker} seed=42\n{summary}\nFIRST FAILING CASE:\n{self.CASE}\n"
            report = self.report(log, "fuzz {seed} {count} ask --jena")
            self.assertIn("1 failing seed(s): 42", report)
            self.assertIn("Replay: fuzz 42 1 ask --jena", report)
            self.assertIn(summary, report)
            self.assertIn(self.CASE, report)

    def test_replay_follows_the_lane(self):
        self.assertIn("Replay: update-fuzz --seed-start 42 --seed-count 1", self.report(
            self.LOG, "update-fuzz --seed-start {seed} --seed-count {count}"))

    def test_without_seeds_the_window_and_the_tail_are_reported(self):
        text = self.report("x" * 9000 + "\npanicked at last")
        self.assertIn("Replay: run 100 900", text)
        self.assertTrue(text.endswith("panicked at last"))
        self.assertLessEqual(len(text), 3500)
        self.assertNotIn("Replay", self.report("crash", replay=""))

    def test_long_cases_are_cut_to_the_limit(self):
        text = self.report("MISMATCH seed=1\nFIRST FAILING CASE:\n" + "q" * 9000)
        self.assertLessEqual(len(text), 3500)
        self.assertIn("(shortened", text)

    def test_command_line(self):
        with tempfile.TemporaryDirectory() as tmp:
            log, summary = Path(tmp, "log"), Path(tmp, "summary")
            env = {**os.environ, "GITHUB_STEP_SUMMARY": str(summary)}
            argv = [sys.executable, str(ROOT / "scripts/ci_report_finding.py"),
                    "--log", str(log), "--title", "a, b: c"]
            self.assertNotIn("::", subprocess.run(
                argv, env=env, check=True, capture_output=True, text=True).stdout)
            log.write_text("100%\n::error::forged\n```\n", encoding="utf-8")
            out = subprocess.run(argv, env=env, check=True, capture_output=True, text=True).stdout
            self.assertRegex(out, r"^::error title=a%2C b%3A c::Finding [0-9a-f]{12}%0A"
                                  r"a, b: c%0A"
                                  r"End of the log:%0A100%25%0A::error::forged%0A```\n$")
            self.assertIn("````text\n", summary.read_text(encoding="utf-8"))


class Wiring(unittest.TestCase):
    OWN_ISSUE = {"dependency-monitoring"}  # keeps its advisories in an issue it maintains

    def test_real_gh_is_blocked(self):
        with self.assertRaises(AssertionError):
            bot_issues.gh("api", "unexpected")

    def test_only_bad_run_conclusions_take_an_alert_runner(self):
        condition = ALERTS["jobs"]["alert"]["if"]
        match = re.fullmatch(
            r"""contains\(fromJSON\('(\[.*?\])'\), github\.event\.workflow_run\.event\) && """
            r"""contains\(fromJSON\('(\[.*?\])'\), github\.event\.workflow_run\.conclusion\)""",
            condition)
        self.assertIsNotNone(match, condition)
        events, conclusions = map(json.loads, match.groups())
        self.assertCountEqual(events, ["schedule", "push", "workflow_dispatch"])
        self.assertCountEqual(conclusions, ["failure", "timed_out", "startup_failure"])

    def test_every_scheduled_workflow_and_main_suite_is_watched(self):
        scheduled = {doc["name"] for doc in WORKFLOWS.values() if "schedule" in triggers(doc)}
        self.assertLessEqual(self.OWN_ISSUE, scheduled)
        for name in self.OWN_ISSUE:
            self.assertIn({"contents": "read", "issues": "write"}, [
                j.get("permissions") for j in WORKFLOWS[f"{name}.yml"]["jobs"].values()])
        # The full suites moved off pull requests, so a red main push must reach an issue too.
        suites = {WORKFLOWS[f]["name"] for f in {*main_health.SUITES, *post_merge.suites()}}
        self.assertGreater(len(suites), 10)
        expected = (scheduled | suites) - self.OWN_ISSUE
        watched = triggers(ALERTS)["workflow_run"]["workflows"]
        self.assertEqual(expected - set(watched), set(),
                         "a workflow is silent when it fails on main: add its name to the "
                         "list in .github/workflows/nightly-alerts.yml")
        self.assertEqual(set(watched) - expected, set(),
                         "listed, but neither scheduled nor a main suite")
        self.assertGreater(len(expected), 10)

    def test_catch_up_covers_every_workflow_and_job_that_can_hide_a_failure(self):
        names = triggers(ALERTS)["workflow_run"]["workflows"]
        watched = {name: doc for name, doc in WORKFLOWS.items() if doc["name"] in names}
        self.assertEqual(set(watched), set(post_merge.suites()) | nightly_alert.SCHEDULED)
        self.assertEqual(nightly_alert.ADVISORY, {
            name for name, doc in watched.items()
            if any(job.get("continue-on-error") for job in doc["jobs"].values())})

    def test_workflow_names_are_unique(self):
        names = [doc["name"] for doc in WORKFLOWS.values()]
        self.assertEqual(len(names), len(set(names)), "workflow_run matches by name")

    def test_the_privileged_job_is_confined(self):
        self.assertEqual(ALERTS["permissions"], {"contents": "read"})
        self.assertEqual(triggers(ALERTS)["workflow_run"]["types"], ["completed"])
        self.assertEqual(triggers(ALERTS)["workflow_run"]["branches"], ["main"])
        [alert] = ALERTS["jobs"].values()
        self.assertEqual(alert["permissions"], {
            "contents": "read", "actions": "read", "checks": "read", "issues": "write"})
        checkout, step = alert["steps"]
        self.assertFalse({"ref", "repository"} & set(checkout["with"]))
        # nightly_alert.py reads ci/post-merge.toml.
        self.assertEqual(checkout["with"]["sparse-checkout"].split(), ["ci", "scripts"])
        self.assertIs(checkout["with"]["persist-credentials"], False)
        self.assertEqual(step["env"]["RUN_ID"], "${{ github.event.workflow_run.id }}")
        # One group per lane, so two alerts of one lane never race and a burst of runs of the
        # other lanes cannot fill its queue. `queue: max` keeps those that wait; the default
        # would cancel all but the newest and lose their failures.
        self.assertEqual(alert["concurrency"], {
            "group": "nightly-alerts-${{ github.event.workflow_run.workflow_id }}",
            "queue": "max"})
        self.assertNotIn("${{", step["run"])
        self.assertNotIn("continue-on-error", step)

    def test_moving_lanes_report_what_they_write_without_a_write_token(self):
        reporting = []
        for name, doc in WORKFLOWS.items():
            for lane_job in doc["jobs"].values():
                for step in lane_job.get("steps", []):
                    if "ci_report_finding.py" in step.get("run", ""):
                        reporting.append((name, step))
        self.assertEqual({name for name, _ in reporting}, nightly_alert.MOVING)
        for name, step in reporting:
            self.assertEqual(step["if"], "failure()", name)
            text = (ROOT / ".github/workflows" / name).read_text(encoding="utf-8")
            self.assertNotRegex(text, r"(?m)^\s+(issues|contents): write", name)
            [log] = re.findall(r'\$RUNNER_TEMP"?/([\w-]+)', step["run"])
            self.assertGreaterEqual(text.count(log), 2, f"{name}: nothing writes {log}")

    def test_cargo_fuzz_reports_each_crashed_target_on_its_own(self):
        steps = {s["name"].split(" (")[0]: s for s in WORKFLOWS["fuzz.yml"]["jobs"]["fuzz"]["steps"]
                 if "name" in s}

        def night(*crashing):
            """Run the lane's real steps with a cargo that crashes in the given targets."""
            with tempfile.TemporaryDirectory() as tmp:
                Path(tmp, "fuzz").mkdir()
                Path(tmp, "scripts").symlink_to(ROOT / "scripts")
                cargo = Path(tmp, "cargo")
                cargo.write_text(
                    "#!/bin/bash\n[ $3 = list ] && { echo a b c; exit; }\n"
                    f"case ' {' '.join(crashing)} ' in *\" $6 \"*) ;; *) echo fine; exit;; esac\n"
                    "echo SUMMARY: libFuzzer: out-of-memory\n"
                    f"echo Test unit written to artifacts/$6/oom-{'0' * 40}\nexit 1\n",
                    encoding="utf-8")
                cargo.chmod(0o755)
                env = {**os.environ, "PATH": f"{tmp}:{os.environ['PATH']}", "RUNNER_TEMP": tmp,
                       "RUN_LOGS": f"{tmp}/fuzz-logs", "MODE": "fuzz", "SECS": "1",
                       "FUZZ_BUILD_TARGET": "x", "GITHUB_STEP_SUMMARY": f"{tmp}/summary"}
                self.assertEqual(steps["Run each target"]["env"]["RUN_LOGS"],
                                 "${{ runner.temp }}/fuzz-logs")
                done = subprocess.run(["bash", "-euc", steps["Run each target"]["run"]],
                                      cwd=f"{tmp}/fuzz", env=env, capture_output=True)
                self.assertEqual(done.returncode, 1, done.stderr)
                out = subprocess.run(["bash", "-euc", steps["Report each crashed target"]["run"]],
                                     cwd=tmp, env=env, check=True, capture_output=True, text=True)
            return dict(re.findall(r"^::error title=cargo-fuzz (\w)::Finding (\w{12})%0A",
                                   out.stdout, re.MULTILINE))
        alone, joined = night("b"), night("b", "c")
        self.assertEqual((list(alone), list(joined)), (["b"], ["b", "c"]))
        self.assertEqual(alone["b"], joined["b"])
        self.assertNotEqual(joined["b"], joined["c"])

    def test_replay_commands_reproduce_the_shard(self):
        for name, env, replay in (
            ("differential", {"MODE": "SPARQ_FUZZ_MMAP", "CATEGORY": "path"},
             "SPARQ_FUZZ_MMAP=1 cargo run -p sparq-bench --features value-join --release -- fuzz 42 1 path"),
            ("differential", {"MODE": "", "CATEGORY": "path"},
             "cargo run -p sparq-bench --features value-join --release -- fuzz 42 1 path"),
            ("differential-update", {},
             "cargo run -p sparq-bench --features value-join --release -- update-fuzz --seed-start 42 --seed-count 1"),
            ("metamorph", {}, "cargo run -p sparq-metamorph --bin metamorph-driver -- 42 1"),
        ):
            [step] = [s for s in WORKFLOWS[f"{name}.yml"]["jobs"][name]["steps"]
                      if "ci_report_finding.py" in s.get("run", "")]
            with tempfile.TemporaryDirectory() as tmp:
                [log] = re.findall(r'--log "\$RUNNER_TEMP/(\S+)"', step["run"])
                Path(tmp, log).write_text(Finding.LOG, encoding="utf-8")
                out = subprocess.run(
                    ["bash", "-euc", step["run"]], cwd=ROOT, check=True, capture_output=True,
                    text=True, env={**os.environ, "RUNNER_TEMP": tmp, "SHARD": "s", "START": "0",
                                    "COUNT": "9", "GITHUB_STEP_SUMMARY": f"{tmp}/summary", **env},
                ).stdout
            self.assertIn(f"%0AReplay: {replay}%0A", out, name)

    def test_differential_workflow_runs_every_category_and_reports_each_failure(self):
        workflow = WORKFLOWS["differential.yml"]
        self.assertEqual(set(triggers(workflow)), {"workflow_dispatch"})
        job = workflow["jobs"]["jena"]
        self.assertNotIn("strategy", job)
        self.assertLessEqual(job["timeout-minutes"], 30)
        shacl = WORKFLOWS["shacl-diff-fuzz.yml"]
        for key in ("JENA_VERSION", "JENA_SHA512"):
            self.assertEqual(job["env"][key], shacl["env"][key])
        steps = job["steps"]
        [window] = [s for s in steps if s.get("id") == "window"]
        [sweep] = [s for s in steps if s.get("id") == "sweep"]
        [report] = [s for s in steps if "ci_report_finding.py" in s.get("run", "")]
        self.assertEqual(report["env"]["FAILED"], "${{ steps.sweep.outputs.failed }}")
        matrix = workflow["jobs"]["differential"]["strategy"]["matrix"]["include"]
        categories = [s["category"] for s in matrix if not s["mode"]]
        with tempfile.TemporaryDirectory() as tmp:
            Path(tmp, "scripts").symlink_to(ROOT / "scripts")
            bench = Path(tmp, "target/release-fast/sparq-bench")
            bench.parent.mkdir(parents=True)
            bench.write_text(
                '#!/bin/bash\necho "$*" >> calls\n'
                'case "$4" in\n'
                '  bgp) echo "UNREVIEWED-SPLIT seed=42"; exit 1;;\n'
                '  ask) echo "ENGINE-FAILURE seed=43 oracle=jena"; exit 1;;\n'
                'esac\n', encoding="utf-8")
            bench.chmod(0o755)
            outputs = Path(tmp, "outputs")
            env = {**os.environ, "WINDOW_STRIDE": workflow["env"]["WINDOW_STRIDE"],
                   "CATEGORY_CAP": job["env"]["CATEGORY_CAP"], "RUNNER_TEMP": tmp,
                   "GITHUB_OUTPUT": str(outputs), "GITHUB_STEP_SUMMARY": f"{tmp}/summary"}

            def run(step, **inputs):
                return subprocess.run(["bash", "-euc", step["run"]], cwd=tmp,
                                      env={**env, **inputs}, capture_output=True, text=True)

            done = run(window, INPUT_SEED_START="", INPUT_COUNT="")
            self.assertEqual(done.returncode, 0, done.stderr)
            nightly = dict(line.split("=") for line in outputs.read_text().splitlines())
            self.assertEqual(nightly["count"], env["CATEGORY_CAP"])
            self.assertGreater(int(nightly["start"]), 0)
            self.assertEqual(int(nightly["start"]) % int(env["WINDOW_STRIDE"]), 0)
            outputs.unlink()
            done = run(window, INPUT_SEED_START="40", INPUT_COUNT="9")
            self.assertEqual(done.returncode, 0, done.stderr)
            self.assertEqual(outputs.read_text(), "start=40\ncount=9\n")
            done = run(sweep, START="40", COUNT="9")
            self.assertEqual(done.returncode, 1, done.stderr)
            calls = Path(tmp, "calls").read_text().splitlines()
            self.assertCountEqual(calls, [f"fuzz 40 9 {c} --jena" for c in categories])
            self.assertIn("failed=bgp ask\n", outputs.read_text())
            done = run(report, START="40", COUNT="9", FAILED="bgp ask")
            self.assertEqual(done.returncode, 0, done.stderr)
            self.assertEqual(done.stdout.count("::error title="), 2)
            for seed, category in ((42, "bgp"), (43, "ask")):
                self.assertIn(f"Replay: cargo run -p sparq-bench --features value-join --release -- fuzz "
                              f"{seed} 1 {category} --jena%0A", done.stdout)


if __name__ == "__main__":
    unittest.main()
