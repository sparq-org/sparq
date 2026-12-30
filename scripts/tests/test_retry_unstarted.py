"""The retry step, from REST listings to the exact command it would write."""
from __future__ import annotations

import contextlib
import importlib.util
import io
import os
import subprocess
import sys
import unittest
from datetime import datetime, timedelta, timezone
from pathlib import Path
from unittest.mock import patch
from urllib.parse import parse_qs, urlsplit

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / "scripts"))
spec = importlib.util.spec_from_file_location("retry", ROOT / "scripts/retry_unstarted.py")
retry = importlib.util.module_from_spec(spec)
spec.loader.exec_module(retry)


def denied(*args):
    raise AssertionError(f"unexpected network call: {args}")


retry.gh = retry.api = retry.api_pages = denied
NOW = datetime(2026, 12, 29, 12, tzinfo=timezone.utc)
REPO = "sample/repo"
NOTE = "The job was not acquired by Runner of type hosted even after multiple attempts"
RELEASE = 52389835922
SHA = "b" * 40


class Clock(datetime):
    @classmethod
    def now(cls, tz=None):
        return NOW


def job(number, outcome="cancelled", steps=None):
    return {"id": number, "name": f"job {number}", "conclusion": outcome,
            "steps": [] if steps is None else steps}


def command(number):
    return ("api", "-X", "POST", f"repos/sample/repo/actions/runs/{number}/rerun-failed-jobs")


class Rest:
    def __init__(self):
        self.runs, self.jobs, self.notes = {}, {}, {}
        self.pulls, self.tags, self.objects = {}, {}, {}
        self.fail, self.late, self.calls, self.writes = set(), {}, [], []

    def run(self, number, **changes):
        run = {"id": number, "run_attempt": 1, "workflow_id": 22, "head_branch": "main",
               "path": ".github/workflows/tests.yml", "status": "completed", "event": "push",
               "repository": {"full_name": REPO}, "head_repository": {"full_name": REPO},
               "head_sha": SHA, "conclusion": "failure", "pull_requests": [],
               "created_at": (NOW - timedelta(minutes=50)).isoformat(),
               "updated_at": (NOW - timedelta(minutes=31)).isoformat(), **changes}
        self.runs[number] = run
        self.jobs[number] = [job(number)]
        return run

    def pr(self, number=5):
        self.pulls[number] = {"number": number, "state": "open",
                              "head": {"ref": "fix/a+b", "sha": SHA, "repo": {"full_name": REPO}}}
        return self.run(44, event="pull_request", head_branch="fix/a+b",
                        pull_requests=[{"number": number}])

    def api(self, url):
        self.calls.append(url)
        path = urlsplit(url)
        if path.path in self.fail:
            raise subprocess.CalledProcessError(1, ["gh", "api", url])
        if path.path in self.late:
            return self.late[path.path]
        query = {k: v[0] for k, v in parse_qs(path.query).items()}
        page = int(query.get("page", "1"))

        def counted(key, items):
            assert query["per_page"] == "100"
            return {"total_count": len(items), key: items[100 * (page - 1):100 * page]}

        match path.path.split("/"):
            case ["actions", "runs"]:
                assert set(query) <= {"created", "page", "per_page"}, query
                start, end = map(datetime.fromisoformat, query["created"].split(".."))
                assert page <= 10, "filtered run listings stop after ten pages"
                return counted("workflow_runs", [
                    r for r in self.runs.values() if start <= datetime.fromisoformat(r["created_at"]) <= end])
            case ["actions", "runs", number, "attempts", attempt, "jobs"]:
                assert int(attempt) == self.runs[int(number)]["run_attempt"]
                return counted("jobs", self.jobs[int(number)])
            case ["actions", "workflows", workflow, "runs"]:
                assert set(query) == {"branch", "event", "per_page"}
                return counted("workflow_runs", [
                    r for r in reversed(self.runs.values())
                    if r["workflow_id"] == int(workflow) and r["event"] == query["event"]
                    and r["head_branch"] == query["branch"]])
            case ["pulls", number]:
                return self.pulls[int(number)]
            case ["git", "matching-refs", "tags", tag]:
                return [r for t, r in self.tags.items() if t.startswith(tag)]
            case ["git", "tags", oid]:
                return {"object": self.objects[oid]}
        raise AssertionError(url)

    def api_pages(self, url):
        self.calls.append(url)
        if url in self.fail:
            raise ValueError(f"cannot read {url}")
        if url == "pulls?state=open":
            return list(self.pulls.values())
        part, number, last = url.split("/")
        assert (part, last) == ("check-runs", "annotations")
        return [note if isinstance(note, dict) else {"annotation_level": "failure", "message": note}
                for note in self.notes.get(int(number), [NOTE])]

    def gh(self, *args):
        self.writes.append(args)
        if args[-1] in self.fail:
            raise subprocess.CalledProcessError(1, args)
        return ""  # the POST has no JSON body


class Retry(unittest.TestCase):
    def setUp(self):
        self.rest = Rest()
        env = patch.dict(os.environ, GITHUB_REPOSITORY=REPO)
        env.start()
        self.addCleanup(env.stop)

    def scan(self, *expected, dry=False, code=0):
        out = io.StringIO()
        self.rest.writes.clear()
        with patch.multiple(retry, gh=self.rest.gh, api=self.rest.api, api_pages=self.rest.api_pages,
                            datetime=Clock), contextlib.redirect_stdout(out):
            result = retry.main(["--dry-run"] if dry else [])
        self.assertEqual(result, code, out.getvalue())
        self.assertEqual(self.rest.writes, [command(n) for n in expected], out.getvalue()[:500])
        return out.getvalue()

    def test_no_unmocked_runner_can_reach_the_network(self):
        for reader in (retry.api, retry.api_pages, retry.gh):
            with self.assertRaises(AssertionError):
                reader("an unexpected call")

    def release(self):
        self.rest.run(RELEASE, head_branch="v0.1.10", path=".github/workflows/release.yml")
        self.rest.jobs[RELEASE] = [
            job(9, "success", [{"name": "already published"}]), job(10),
            job(11), job(12, "skipped")]
        self.rest.tags["v0.1.10"] = {"ref": "refs/tags/v0.1.10",
                                    "object": {"type": "tag", "sha": "a" * 40}}
        self.rest.objects["a" * 40] = {"type": "commit", "sha": SHA}

    def test_release_attempt_one_retries_only_the_two_unacquired_jobs(self):
        self.release()
        self.assertIn(f"Run {RELEASE}", self.scan(RELEASE))
        self.assertIn(f"actions/runs/{RELEASE}/attempts/1/jobs?per_page=100", self.rest.calls)
        self.assertIn("check-runs/10/annotations", self.rest.calls)
        self.assertIn("check-runs/11/annotations", self.rest.calls)

    def test_every_release_trigger_rechecks_its_tag(self):
        self.release()
        self.rest.tags.clear()
        for lane, event in (("release.yml", "workflow_dispatch"), ("publish.yml", "release"),
                            ("lws-container.yml", "push")):
            with self.subTest(lane=lane, event=event):
                self.rest.runs[RELEASE].update(path=f".github/workflows/{lane}", event=event)
                self.assertIn("release tag is absent", self.scan())

    def test_tag_must_still_point_at_the_run_including_annotated_tags(self):
        self.release()
        self.rest.objects["a" * 40]["sha"] = "c" * 40
        self.assertIn("tag", self.scan())
        self.rest.tags["v0.1.101"] = {"ref": "refs/tags/v0.1.101",
                                     "object": {"type": "commit", "sha": SHA}}
        self.rest.tags.pop("v0.1.10")
        self.assertIn("tag", self.scan())
        self.rest.tags["v0.1.10"] = {"ref": "refs/tags/v0.1.10",
                                    "object": {"type": "commit", "sha": SHA}}
        self.scan(RELEASE)

    def test_cancelled_run_and_failure_job_both_count_and_dry_run_never_writes(self):
        self.rest.run(44, conclusion="cancelled", run_attempt=3)
        self.rest.jobs[44] = [job(11, "failure"), job(12)]
        self.assertIn("would retry", self.scan(dry=True))
        self.assertIn("retried", self.scan(44))
        self.rest.runs[44]["run_attempt"] = 4
        self.assertIn("limit", self.scan())

    def test_an_attempt_that_just_ended_is_left_for_a_later_scan(self):
        run = self.rest.run(44, updated_at=(NOW - timedelta(minutes=29)).isoformat())
        self.assertIn("a moment ago", self.scan())
        run["updated_at"] = (NOW - timedelta(minutes=30)).isoformat()
        self.scan(44)

    def test_mixed_verdict_timeout_stop_replacement_and_unknown_are_never_retried(self):
        self.rest.run(44)
        cases = [
            ("failure", ["test assertion failed"], [], "no confirmation"),
            ("cancelled", [], [], "no confirmation"),
            ("cancelled", [NOTE], [{"name": "started"}], "ran steps"),
            ("failure", [NOTE], [{"name": "failed"}], "ran steps"),
            ("timed_out", [NOTE], [], "timed_out"),
            ("startup_failure", [], [], "startup_failure"),
            ("cancelled", [NOTE, "The job exceeded the maximum execution time"], [], "timed out"),
            ("failure", [NOTE, "The run was canceled by a user"], [], "stopped"),
            ("cancelled", [NOTE, {"annotation_level": "warning",
                                  "message": "The run was canceled by a user"}], [], "stopped"),
            ("cancelled", [NOTE, "Canceling since a higher priority run is waiting"], [], "superseded"),
        ]
        for conclusion, notes, steps, why in cases:
            with self.subTest(conclusion=conclusion, notes=notes, steps=steps):
                self.rest.jobs[44] = [job(10), job(11, conclusion, steps)]
                self.rest.notes[11] = notes
                self.assertIn(why, self.scan())

    def test_no_job_or_only_skipped_is_not_evidence_and_a_green_run_is_never_retried(self):
        self.rest.run(1, conclusion="success", workflow_id=1)
        self.rest.run(2, conclusion="timed_out", workflow_id=2)
        self.rest.run(3)
        for jobs in ([], [job(40, "skipped")], [job(40, "success")]):
            self.rest.jobs[3] = jobs
            self.assertIn("no failed or cancelled", self.scan())

    def test_all_job_pages_must_agree(self):
        self.rest.run(5)
        self.rest.jobs[5] = [job(1)] + [job(n, "success") for n in range(2, 101)] + [job(101)]
        self.rest.notes[101] = []
        self.assertIn("job 101", self.scan())
        self.rest.notes[101] = [NOTE]
        self.scan(5)

    def test_repository_and_head_must_both_be_ours(self):
        for field in ("repository", "head_repository"):
            with self.subTest(field=field):
                self.rest.run(42, **{field: {"full_name": "someone/fork"}})
                self.assertIn("fork", self.scan())
        self.rest.run(42, head_repository=None)
        self.scan()

    def test_newest_of_same_workflow_event_and_branch_regardless_of_conclusion(self):
        self.rest.run(52, event="workflow_dispatch")
        self.rest.run(53, head_branch="other")
        self.rest.run(54, workflow_id=99)
        self.rest.run(55)
        for status, result in (("queued", None), ("in_progress", None), ("completed", "success"),
                               ("completed", "cancelled")):
            with self.subTest(status=status, result=result):
                self.rest.run(56, status=status, conclusion=result, run_attempt=4)
                self.assertIn("superseded", self.scan(52, 53, 54))

    def test_pull_must_be_open_local_and_still_at_the_same_head(self):
        self.rest.pr()
        original = self.rest.pulls[5]
        self.scan(44)
        self.assertIn("pulls/5", self.rest.calls)
        self.assertTrue(any("branch=fix%2Fa%2Bb&event=pull_request" in u for u in self.rest.calls))
        for change in ({"state": "closed"}, {"number": 7}, {"head": {**original["head"], "sha": "f" * 40}},
                       {"head": {**original["head"], "ref": "other"}},
                       {"head": {"sha": SHA, "ref": "fix/a+b", "repo": {"full_name": "o/fork"}}}):
            with self.subTest(change=change):
                self.rest.pulls[5] = {**original, **change}
                self.assertIn("no open pull", self.scan())
        self.rest.pulls[5] = original
        self.rest.runs[44]["pull_requests"] = []
        self.assertIn("no open pull", self.scan())

    def test_new_run_new_attempt_and_moved_pull_during_scan_are_not_retried(self):
        run = self.rest.pr()
        for change in ({"id": 99}, {"run_attempt": 2}, {"head_sha": "f" * 40},
                       {"status": "queued"}, {"conclusion": "success"}):
            with self.subTest(change=change):
                self.rest.late["actions/workflows/22/runs"] = {"workflow_runs": [{**run, **change}]}
                self.assertIn("during the scan", self.scan())
        self.rest.late = {"pulls/5": {**self.rest.pulls[5], "state": "closed"}}
        self.assertIn("closed", self.scan())
        self.rest.late = {"actions/workflows/22/runs": {"workflow_runs": [{**run, "pull_requests": []}]}}
        self.assertIn("association changed", self.scan())

    def test_bad_attempt_missing_ref_and_unreadable_pulls_leave_independent_runs_alone(self):
        self.rest.pr()
        self.rest.fail.add("pulls?state=open")
        self.rest.run(45, head_branch=None)
        self.rest.run(46, workflow_id=23, run_attempt=0)
        self.rest.run(47, workflow_id=24)
        output = self.scan(47, code=1)
        for reason in ("cannot list open pull requests", "no branch or tag", "invalid attempt number"):
            self.assertIn(reason, output)

    def test_an_unreadable_tag_or_duplicate_run_is_reported(self):
        self.release()
        self.rest.objects["a" * 40] = {"type": "tag", "sha": "a" * 40}
        self.rest.run(1, workflow_id=123)
        self.rest.runs[2] = self.rest.runs[1].copy()
        output = self.scan(1, code=1)
        self.assertIn("duplicate run", output)
        self.assertIn("circular tag", output)

    def test_an_incomplete_day_is_an_error(self):
        self.rest.fail.add("actions/runs")
        self.assertIn("cannot list recent runs", self.scan(code=1))
        self.rest.fail.clear()
        for number in range(1001):
            self.rest.run(number + 1)
        self.assertIn("too many runs in one second", self.scan(code=1))

    def test_one_unreadable_run_or_post_does_not_stop_others_and_the_job_fails(self):
        self.rest.run(1, workflow_id=1)
        self.rest.run(2, workflow_id=2)
        self.rest.run(3, workflow_id=3)
        self.rest.run(4)
        self.rest.fail.update(["check-runs/1/annotations", "actions/runs/2/attempts/1/jobs",
                               command(3)[-1]])
        output = self.scan(3, 4, code=1)
        for number in (1, 2, 3):
            self.assertIn(f"::error::run {number}", output)
        self.assertIn("Run 4", output)

    def test_no_partial_job_list_and_no_missing_evidence(self):
        self.rest.run(1)
        self.rest.late["actions/runs/1/attempts/1/jobs"] = {"jobs": [job(1)], "total_count": 2}
        self.assertIn("incomplete", self.scan(code=1))
        self.rest.late.clear()
        del self.rest.jobs[1][0]["steps"]
        self.scan(code=1)

    def test_a_job_from_another_run_or_attempt_cannot_authorize_a_retry(self):
        self.rest.run(12, run_attempt=2)
        for change in ({"run_id": 19}, {"run_attempt": 1}, {"status": "queued"}):
            with self.subTest(change=change):
                self.rest.jobs[12] = [{**job(22), **change}]
                self.assertIn("do not match", self.scan(code=1))

    def test_bad_metadata_and_partial_step_data_do_not_hide_an_unrelated_run(self):
        del self.rest.run(1, workflow_id=1)["id"]
        self.rest.run(2, workflow_id=2)
        self.rest.jobs[2][0]["steps"] = None
        self.rest.run(3, workflow_id=3)
        self.rest.jobs[3][0]["runner_id"] = 12
        self.rest.run(4)
        output = self.scan(4, code=1)
        self.assertIn("cannot read a listed run", output)
        self.assertIn("cannot read steps", output)
        self.assertIn("had a runner", output)

    def test_busy_day_is_split_and_only_runs_within_the_day_are_considered(self):
        self.rest.run(1, created_at=(NOW - timedelta(days=1, seconds=1)).isoformat())
        self.rest.run(2, created_at=(NOW - timedelta(days=1)).isoformat(), workflow_id=2)
        for n in range(3, 1011):
            self.rest.run(n, created_at=(NOW - timedelta(minutes=n)).isoformat(), conclusion="success")
        self.rest.run(1011, created_at=NOW.isoformat())
        self.assertIn("Checking 2 failed", self.scan(2, 1011))

    def test_no_candidates_costs_no_job_lookups(self):
        self.assertIn("Checking 0 failed", self.scan())
        self.assertEqual(len(self.rest.calls), 1)


if __name__ == "__main__":
    unittest.main()
