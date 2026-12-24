#!/usr/bin/env python3
"""Tests for the nightly failure alerts: nightly-alerts.yml, scripts/nightly_alert.py,
scripts/ci_report_finding.py and the shared scripts/lib/bot_issues.py.

Hermetic: a small in-memory GitHub answers in place of `gh`.
"""
from __future__ import annotations

import importlib.util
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
import nightly_alert  # noqa: E402
from _yaml_seam import yaml_or_local_skip  # noqa: E402
from lib import bot_issues  # noqa: E402

yaml = yaml_or_local_skip()
WORKFLOWS = {p.name: yaml.safe_load(p.read_text(encoding="utf-8"))
             for p in sorted((ROOT / ".github" / "workflows").glob("*.yml"))}
ALERTS = WORKFLOWS["nightly-alerts.yml"]


def triggers(doc: dict) -> dict:
    on = doc.get("on", doc.get(True))  # PyYAML's YAML 1.1 spelling of `on`.
    return on if isinstance(on, dict) else dict.fromkeys([on] if isinstance(on, str) else on)


def job(name, conclusion, *errors, step=None):
    return {"name": name, "conclusion": conclusion, "errors": errors, "step": step}


class GitHub:
    """Enough of the REST API for nightly_alert, two items to a page."""

    def __init__(self):
        self.runs, self.jobs, self.issues, self.comments = {}, {}, [], []

    def run(self, run_id, conclusion, *jobs, attempt=1, path=".github/workflows/kani.yml"):
        self.jobs[run_id] = jobs
        return {"id": run_id, "run_attempt": attempt, "conclusion": conclusion, "path": path,
                "created_at": "2026-12-24T03:17:00Z", "html_url": f"https://x.test/{run_id}",
                "head_sha": "0" * 40}

    def file(self, title, body="", login=bot_issues.BOT, **extra):
        self.issues.append({"number": len(self.issues) + 1, "title": title, "body": body,
                            "user": {"login": login}, **extra})
        return self.issues[-1]

    def gh(self, *argv, stdin=None):
        url = next(a for a in argv if a.startswith("repos/"))
        path, _, query = url.removeprefix("repos/o/r/").partition("?")
        if "--paginate" in argv:
            assert "--slurp" in argv and "per_page=100" in query, argv
            key = "jobs" if path.endswith("/jobs") else None
            items = self.listing(path, query)
            pages = [items[i:i + 2] for i in range(0, len(items), 2)] or [[]]
            return json.dumps([{key: p} if key else p for p in pages])
        method, fields = argv[argv.index("-X") + 1], json.loads(stdin)
        if (method, path) == ("POST", "issues"):
            return json.dumps(self.file(**fields))
        number = int(path.split("/")[1])
        if method == "PATCH":
            self.issues[number - 1].update(fields)
        else:
            assert (method, path) == ("POST", f"issues/{number}/comments")
            self.comments.append((number, fields["body"]))
        return "{}"

    def listing(self, path, query):
        if path == "issues":
            assert "state=open" in query
            return self.issues[::-1]  # newest first, like GitHub
        kind, number = path.split("/")[-3:-1] if "jobs" in path else path.split("/")[:2]
        if "jobs" in path:
            return [{"id": int(number) * 100 + i, "name": j["name"],
                     "conclusion": j["conclusion"], "html_url": f"https://x.test/job/{i}",
                     "steps": [{"name": j["step"], "conclusion": "failure"}] if j["step"] else []}
                    for i, j in enumerate(self.jobs[int(number)])]
        assert kind == "check-runs", path
        run_id, index = divmod(int(number), 100)
        return [{"annotation_level": "warning", "message": "a warning"}] + [
            {"annotation_level": "failure", "message": m}
            for m in self.jobs[run_id][index]["errors"]]


class AlertCase(unittest.TestCase):
    def setUp(self):
        self.github = GitHub()
        for patch in (mock.patch.object(bot_issues, "gh", self.github.gh),
                      mock.patch.dict(os.environ, {"GITHUB_REPOSITORY": "o/r"})):
            patch.start()
            self.addCleanup(patch.stop)

    def handle(self, *args, **kwargs):
        return nightly_alert.handle(self.github.run(*args, **kwargs))


class Lifecycle(AlertCase):
    def test_failure_opens_one_issue_naming_the_failing_jobs(self):
        self.handle(1, "failure", job("ok", "success"),
                    job("proofs (a)", "failure", "bound too small",
                        "Process completed with exit code 1.", step="run kani"),
                    job("sibling", "cancelled", "The operation was canceled."))
        [issue] = self.github.issues
        self.assertEqual(issue["title"], "[nightly] kani.yml is failing on main")
        self.assertIn("[`proofs (a)`](https://x.test/job/1) failed in step `run kani`",
                      issue["body"])
        self.assertIn("bound too small", issue["body"])
        for absent in ("sibling", "exit code", "a warning", "`ok`"):
            self.assertNotIn(absent, issue["body"])
        self.assertEqual(self.github.comments, [])

    def test_same_run_and_older_runs_change_nothing(self):
        self.handle(5, "failure", job("a", "failure"))
        before = json.dumps(self.github.issues)
        self.assertIn("already recorded", self.handle(5, "failure", job("a", "failure")))
        self.assertIn("already recorded", self.handle(4, "failure", job("b", "failure")))
        self.assertEqual((json.dumps(self.github.issues), self.github.comments), (before, []))

    def test_a_lane_that_stays_red_updates_without_commenting(self):
        self.handle(1, "failure", job("a", "failure"))
        self.handle(2, "failure", job("a", "failure"))
        [issue] = self.github.issues
        self.assertIn("https://x.test/2", issue["body"])
        self.assertIn("**Failing since:** [2026-12-24](https://x.test/1) (2 failing", issue["body"])
        self.assertEqual(self.github.comments, [])

    def test_changed_failures_comment_once(self):
        self.handle(1, "failure", job("a", "failure"), job("b", "failure"))
        self.handle(2, "failure", job("b", "failure"), job("c", "failure"))
        [(number, comment)] = self.github.comments
        self.assertEqual(number, 1)
        self.assertIn("Newly failing: `c`. No longer failing: `a`.", comment)

    def test_recovery_is_recorded_once_and_leaves_the_issue_open(self):
        self.handle(1, "failure", job("a", "failure"))
        self.handle(2, "success", job("a", "success"))
        self.handle(3, "success", job("a", "success"))
        [issue] = self.github.issues
        self.assertNotIn("state", issue)
        self.assertIn("passes again", issue["body"])
        self.assertEqual(len(self.github.comments), 1)
        self.handle(4, "failure", job("a", "failure"))
        self.assertIn("(1 failing run(s) recorded)", issue["body"])
        self.assertIn("Failing again", self.github.comments[-1][1])
        self.assertEqual((len(self.github.issues), len(self.github.comments)), (1, 2))

    def test_a_pass_that_skipped_the_failing_job_is_not_a_recovery(self):
        self.handle(1, "failure", job("heavy", "failure"))
        for run, jobs in ((2, [job("heavy", "skipped")]), (3, [job("plan", "success")])):
            self.assertIn("not a recovery", self.handle(run, "success", *jobs))
        self.assertIn("is failing", self.github.issues[0]["body"])
        self.assertEqual(self.github.comments, [])

    def test_a_rerun_that_passes_is_a_recovery(self):
        self.handle(1, "failure", job("a", "failure"))
        self.handle(1, "success", job("a", "success"), attempt=2)
        self.assertIn("Recovered", self.github.comments[0][1])

    def test_passing_lane_without_an_issue_does_nothing(self):
        self.handle(1, "success", job("a", "success"))
        self.assertEqual(self.github.issues, [])


class Cancelled(AlertCase):
    SUPERSEDED = "Canceling since a higher priority waiting request for kani exists"

    def test_superseded_or_stopped_runs_are_not_failures(self):
        self.handle(1, "cancelled", job("a", "cancelled", self.SUPERSEDED))
        self.handle(2, "cancelled", job("a", "failure", "The run was canceled by @someone."))
        self.handle(3, "cancelled", job("a", "cancelled"))
        self.assertEqual(self.github.issues, [])

    def test_a_job_timeout_is_a_failure_although_github_says_cancelled(self):
        self.handle(1, "cancelled", job(
            "slow", "cancelled", "The job has exceeded the maximum execution time of 2h0m0s"))
        self.assertIn("timed out", self.github.issues[0]["body"])

    def test_a_failed_job_in_a_cancelled_run_is_a_failure(self):
        self.handle(1, "cancelled", job("bad", "failure", "boom"),
                    job("rest", "cancelled", self.SUPERSEDED))
        self.assertIn("`bad`", self.github.issues[0]["body"])
        self.assertNotIn("`rest`", self.github.issues[0]["body"])

    def test_other_conclusions(self):
        self.handle(1, "timed_out", job("a", "timed_out"))
        self.handle(2, "startup_failure", path=".github/workflows/miri.yml@main")
        self.handle(3, "skipped", path=".github/workflows/fuzz.yml")
        self.assertEqual([i["title"].split()[1] for i in self.github.issues],
                         ["kani.yml", "miri.yml"])
        self.assertIn("No job reported a failure", self.github.issues[1]["body"])


class Lookup(AlertCase):
    def test_every_page_is_read_and_only_the_bots_issues_count(self):
        self.handle(1, "failure", job("a", "failure"))
        body = self.github.issues.pop()["body"]
        self.github.file("look-alike", body, login="someone")
        self.github.file("a pull request", body, pull_request={})
        issue = self.github.file("the real one", body)
        for n in range(4):
            self.github.file(f"noise {n}")
        self.handle(2, "failure", job("a", "failure"))
        self.assertEqual(len(self.github.issues), 7)
        self.assertEqual([i for i in self.github.issues if "https://x.test/2" in i["body"]], [issue])

    def test_lanes_with_a_common_prefix_stay_apart(self):
        for name in ("differential-update", "differential"):
            self.handle(1, "failure", job("a", "failure"), path=f".github/workflows/{name}.yml")
        self.assertEqual(len(self.github.issues), 2)

    def test_an_unreadable_listing_files_nothing(self):
        run = self.github.run(1, "failure", job("a", "failure"))
        listing = self.github.listing

        def broken(path, query):
            if path == "issues":
                raise subprocess.CalledProcessError(1, "gh")
            return listing(path, query)
        self.github.listing = broken
        with self.assertRaises(subprocess.CalledProcessError):
            nightly_alert.handle(run)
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
        state = nightly_alert.recorded(self.github.issues[0])
        self.assertEqual((state["lane"], state["jobs"]), ("kani.yml", [name]))
        self.assertIn("already", self.handle(1, "failure", job(name, "failure")))

    def test_a_huge_failure_fits_in_one_issue(self):
        self.handle(1, "failure", *[
            job(f"shard {i} " + "n" * 90, "failure", "e" * 4096, step="s" * 90) for i in range(99)])
        body = self.github.issues[0]["body"]
        self.assertLess(len(body), 65536)
        self.assertIn("49 more on the run page", body)


class Finding(unittest.TestCase):
    CASE = "seed=42\n--- query ---\nSELECT * {}\n--- graph ---\n<s> <p> <o> ."
    LOG = ("MISMATCH seed=42\nVIOLATION seed=42 oracle=tlp: x\nENGINE-FAILURE seed=57 oracle=tlp: y\n"
           "@SUMMARY 0..9 : checked=9\n\nFIRST FAILING CASE:\n" + CASE + "\n")

    def report(self, log, replay="run {seed} {count}", limit=3500):
        return ci_report_finding.report(log, replay, "100", "900", limit)

    def test_seeds_replay_summary_and_case(self):
        for prefix in ("fuzz[path] seeds", "update-fuzz seeds", "metamorph seeds"):
            text = self.report(self.LOG.replace("@SUMMARY", prefix))
            self.assertIn("2 failing seed(s): 42, 57\nReplay: run 42 1\n" + prefix, text)
            self.assertIn(self.CASE, text)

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
            self.assertEqual(out, "::error title=a%2C b%3A c::End of the log:%0A100%25%0A"
                                  "::error::forged%0A```\n")
            self.assertIn("````text\n", summary.read_text(encoding="utf-8"))


class Wiring(unittest.TestCase):
    def test_every_scheduled_workflow_is_watched(self):
        scheduled = {doc["name"] for doc in WORKFLOWS.values() if "schedule" in triggers(doc)}
        watched = triggers(ALERTS)["workflow_run"]["workflows"]
        self.assertEqual(scheduled - set(watched), set(),
                         "a scheduled workflow is silent when it fails: add its name to the "
                         "list in .github/workflows/nightly-alerts.yml")
        self.assertEqual(set(watched) - scheduled, set(), "listed, but no longer scheduled")
        self.assertGreater(len(scheduled), 10)

    def test_workflow_names_are_unique(self):
        names = [doc["name"] for doc in WORKFLOWS.values()]
        self.assertEqual(len(names), len(set(names)), "workflow_run matches by name")

    def test_the_privileged_job_is_confined(self):
        self.assertEqual(ALERTS["permissions"], {"contents": "read"})
        self.assertEqual(triggers(ALERTS)["workflow_run"]["types"], ["completed"])
        self.assertEqual(triggers(ALERTS)["workflow_run"]["branches"], ["main"])
        [alert] = ALERTS["jobs"].values()
        self.assertEqual(alert["if"], "github.event.workflow_run.event == 'schedule'")
        self.assertEqual(alert["permissions"], {
            "contents": "read", "actions": "read", "checks": "read", "issues": "write"})
        checkout, step = alert["steps"]
        self.assertFalse({"ref", "repository"} & set(checkout["with"]))
        self.assertNotIn("${{", step["run"])
        self.assertNotIn("continue-on-error", step)

    def test_fuzz_lanes_report_the_log_they_write_without_a_write_token(self):
        for name in ("differential", "differential-update", "metamorph", "fuzz"):
            text = (ROOT / f".github/workflows/{name}.yml").read_text(encoding="utf-8")
            self.assertNotRegex(text, r"(?m)^\s+(issues|contents): write", name)
            [log] = re.findall(r'ci_report_finding\.py --log "\$RUNNER_TEMP/(\S+)"', text)
            self.assertGreaterEqual(text.count(log), 2, f"{name}: nothing writes {log}")


if __name__ == "__main__":
    unittest.main()
