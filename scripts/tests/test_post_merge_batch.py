#!/usr/bin/env python3
"""Tests for scripts/post_merge_batch.py: which suites start on main after merges.

Hermetic: a throwaway git repository is main, and a small fake answers in place of `gh`.

Run: python3 scripts/tests/test_post_merge_batch.py
"""
from __future__ import annotations

import contextlib
from datetime import datetime, timedelta, timezone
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
sys.path[:0] = [str(ROOT / "scripts")]
import main_health  # noqa: E402
import post_merge_batch as batch  # noqa: E402
from lib import post_merge, release_tags  # noqa: E402
from lib.run_outcomes import TIMED_OUT  # noqa: E402

TABLE = """
[[suite]]
workflow = "gui.yml"
hours = 3
paths = ["gui/**", "!gui/*.md"]

[[suite]]
workflow = "gui.yml"
hours = 24
paths = ["crates/**"]

[[suite]]
workflow = "js.yml"
hours = 3

[[suite]]
workflow = "pages.yml"
hours = 24
paths = ["site/**"]
"""


class Batch(unittest.TestCase):
    def setUp(self):
        folder = tempfile.TemporaryDirectory()
        self.addCleanup(folder.cleanup)
        self.repo = Path(folder.name)
        self.table = self.repo / "table.toml"
        self.table.write_text(TABLE, encoding="utf-8")
        self.runs, self.started, self.unreadable, self.refused = {}, [], set(), set()
        self.disabled, self.disabled_late, self.tagged = set(), set(), True
        self.notes = []  # by run id, from 1
        self.git("init", "-q", "-b", "main")
        self.base = self.commit("Cargo.toml", '[workspace.package]\nversion = "1.0.0"\n')
        for patch in (mock.patch.object(batch, "ROOT", self.repo),
                      mock.patch.object(post_merge, "TABLE", self.table),
                      mock.patch.object(main_health, "gh", self.gh),
                      mock.patch.object(batch, "gh", self.gh),
                      mock.patch.object(release_tags, "release_tag_exists", self.tag_exists),
                      mock.patch.dict(os.environ, {"GITHUB_REPOSITORY": "o/r"})):
            patch.start()
            self.addCleanup(patch.stop)
        for cached in (main_health.repository, main_health.run_jobs, main_health.job_notes,
                       batch.changed_files):
            cached.cache_clear()
            self.addCleanup(cached.cache_clear)

    def git(self, *argv):
        return subprocess.run(
            ["git", "-C", str(self.repo), "-c", "user.name=t", "-c", "user.email=t@t",
             "-c", "commit.gpgsign=false", *argv],
            check=True, stdout=subprocess.PIPE, text=True).stdout.strip()

    def commit(self, name, text="x"):
        path = self.repo / name
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(text, encoding="utf-8")
        self.git("add", name)
        self.git("commit", "-q", "-m", name)
        return self.git("rev-parse", "HEAD")

    def ran(self, workflow, sha, outcome="success", hours=100.0, event="workflow_dispatch",
            repository="o/r", why=None, actor=post_merge.BOT):
        """The suite's newest run, started `hours` ago; `outcome` may be a status instead.
        `why`: the annotation of its one bad job, if it has one."""
        going = outcome in ("queued", "in_progress")
        listed = self.runs.setdefault(workflow, [])
        self.notes.append(why)
        listed.append({
            "id": len(self.notes), "head_sha": sha, "event": event,
            "status": outcome if going else "completed",
            "conclusion": None if going else outcome,
            "head_repository": {"full_name": repository}, "actor": {"login": actor},
            "created_at": f"{datetime.now(timezone.utc) - timedelta(hours=hours):%Y-%m-%dT%H:%M:%SZ}"})

    def tag_exists(self, repository, version):
        self.assertEqual((repository, version), ("o/r", "1.0.0"))
        if self.tagged is None:
            raise release_tags.Unreadable("no answer")
        return self.tagged

    def gh(self, *argv, stdin=None):
        if "POST" in argv:
            self.assertEqual(argv[-2:], ("-f", "ref=main"))
            name = argv[3].removeprefix("repos/o/r/actions/workflows/").removesuffix("/dispatches")
            if name in self.refused:
                raise subprocess.CalledProcessError(1, "gh")
            self.started.append(name)
            return ""
        path, _, query = argv[1].removeprefix("repos/o/r/").partition("?")
        if re.fullmatch(r"actions/workflows/[\w-]+\.yml", path):
            name = path.split("/")[2]
            return json.dumps({"state": "active" if name not in self.disabled | self.disabled_late
                               else "disabled_manually"})
        if path == "actions/workflows":
            return json.dumps({"workflows": [
                {"path": f".github/workflows/{name}",
                 "state": "disabled_manually" if name in self.disabled else "active"}
                for name in ("gui.yml", "js.yml", "pages.yml")]})
        if path.startswith("actions/runs/"):
            run_id = int(path.split("/")[2])
            return json.dumps({"jobs": [{
                "id": run_id, "name": "a", "conclusion": "cancelled", "runner_name": "r"}]
                if self.notes[run_id - 1] else []})
        if path.startswith("check-runs/"):
            return json.dumps([{"annotation_level": "failure",
                                "message": self.notes[int(path.split("/")[1]) - 1]}])
        self.assertIn("branch=main", query)
        name = path.split("/")[2]
        if name in self.unreadable:
            raise subprocess.CalledProcessError(1, "gh")
        return json.dumps({"workflow_runs": self.runs.get(name, [])[::-1]})

    def tick(self, *argv, code=0):
        """Run the script once: (what it started, what it printed)."""
        self.started = []
        batch.changed_files.cache_clear()
        out = io.StringIO()
        with contextlib.redirect_stdout(out):
            self.assertEqual(batch.main(list(argv)), code, out.getvalue())
        return self.started, out.getvalue()

    def quiet(self, *workflows):
        """These suites ran on main's newest commit, so a test can look at the others."""
        for workflow in workflows:
            self.ran(workflow, self.git("rev-parse", "HEAD"))

    # ---- nothing merged, no run

    def test_a_suite_does_not_run_again_when_nothing_was_merged(self):
        for outcome in ("success", "failure", "queued"):
            with self.subTest(outcome):
                self.runs = {}
                for workflow in ("gui.yml", "js.yml", "pages.yml"):
                    self.ran(workflow, self.base, outcome, hours=10_000)
                self.assertEqual(self.tick()[0], [])

    def test_a_merge_that_touches_nothing_it_reads_never_starts_a_suite(self):
        for workflow in ("gui.yml", "pages.yml"):
            self.ran(workflow, self.base, hours=10_000)
        self.commit("docs/a.md")
        self.commit("gui/a.md")
        self.quiet("js.yml")
        started, log = self.tick()
        self.assertEqual(started, [])
        self.assertIn(f"nothing it reads changed since {self.base[:12]}", log)

    def test_a_change_that_was_taken_back_starts_nothing(self):
        self.commit("site/a", "old")
        self.quiet("gui.yml", "pages.yml")
        self.commit("site/a", "new")
        self.commit("site/a", "old")
        self.quiet("js.yml")
        self.assertEqual(self.tick()[0], [])

    # ---- a matching merge, and the hours

    def test_one_run_covers_the_merges_since_the_last(self):
        self.ran("js.yml", self.base, hours=4)
        self.ran("gui.yml", self.base, hours=4)
        self.commit("gui/a.ts")
        self.commit("docs/a.md")
        self.quiet("pages.yml")
        started, log = self.tick()
        self.assertEqual(started, ["gui.yml", "js.yml"])
        self.assertIn("'gui/a.ts' changed since", log)

    def test_a_suite_waits_for_its_hours(self):
        for hours, due in ((2, []), (2.75, []), (2.9, ["js.yml"]), (3.1, ["js.yml"])):
            with self.subTest(hours):
                self.runs = {}
                self.ran("js.yml", self.base, hours=hours)
                self.commit("a", str(hours))
                self.quiet("gui.yml", "pages.yml")
                self.assertEqual(self.tick()[0], due)

    def test_a_daily_suite_follows_the_same_rule(self):
        self.commit("site/a")
        self.quiet("js.yml", "gui.yml")
        for hours, due in ((23, []), (25, ["pages.yml"])):
            with self.subTest(hours):
                self.runs["pages.yml"] = []
                self.ran("pages.yml", self.base, hours=hours)
                self.assertEqual(self.tick()[0], due)
        self.runs["pages.yml"] = []
        self.quiet("pages.yml")
        self.runs["pages.yml"][0]["created_at"] = "2020-01-01T00:00:00Z"
        self.commit("docs/a.md")
        self.quiet("js.yml", "gui.yml")
        self.assertEqual(self.tick()[0], [])

    def test_a_suite_with_new_inputs_every_time_also_runs_without_a_change(self):
        self.table.write_text(f"{TABLE}idle_hours = 168\n", encoding="utf-8")
        for outcome in ("success", "failure"):
            for hours, due in ((25, []), (167, []), (169, ["pages.yml"])):
                with self.subTest(outcome=outcome, hours=hours):
                    self.runs = {}
                    self.quiet("js.yml", "gui.yml")
                    self.ran("pages.yml", self.base, outcome, hours=hours)
                    self.commit("docs/a.md", f"{outcome}{hours}")
                    self.quiet("js.yml", "gui.yml")
                    self.assertEqual(self.tick()[0], due)
        # A change does not wait for that long.
        self.runs = {}
        self.ran("pages.yml", self.base, hours=25)
        self.commit("site/a")
        self.quiet("js.yml", "gui.yml")
        self.assertEqual(self.tick()[0], ["pages.yml"])

    def test_new_inputs_also_run_on_a_commit_that_has_a_verdict(self):
        # Nothing at all was merged since the last run.
        self.table.write_text(f"{TABLE}idle_hours = 168\n", encoding="utf-8")
        for ran, due in (([("success", 167)], []), ([("success", 169)], ["pages.yml"]),
                         ([("failure", 169)], ["pages.yml"]), ([("queued", 169)], []),
                         ([("success", 400), ("success", 1)], []),
                         ([("success", 169), ("cancelled", 1)], ["pages.yml"]),
                         ([("success", 169), ("cancelled", 2), ("cancelled", 1)], []),
                         ([("success", 169), ("in_progress", 1)], [])):
            with self.subTest(ran):
                self.runs = {}
                for workflow in ("gui.yml", "js.yml"):  # without `idle_hours`: never
                    self.ran(workflow, self.base, hours=10_000)
                for outcome, hours in ran:
                    self.ran("pages.yml", self.base, outcome, hours=hours)
                self.assertEqual(self.tick()[0], due)

    def test_a_person_s_run_that_does_other_work_does_not_count(self):
        merged = self.commit("site/a")
        for line, actor, due in (("", "someone", []),
                                 ("own_runs_only = true\n", "someone", ["pages.yml"]),
                                 ("own_runs_only = true\n", post_merge.BOT, [])):
            with self.subTest(line=line, actor=actor):
                self.table.write_text(TABLE + line, encoding="utf-8")
                self.runs = {}
                self.quiet("js.yml", "gui.yml")
                self.ran("pages.yml", self.base)
                self.ran("pages.yml", merged, actor=actor)
                self.assertEqual(self.tick()[0], due)

    def test_each_entry_of_a_workflow_has_its_own_hours_and_paths(self):
        self.commit("crates/a.rs")
        self.quiet("js.yml", "pages.yml")
        for hours, due in ((4, []), (25, ["gui.yml"])):
            with self.subTest(hours):
                self.runs["gui.yml"] = []
                self.ran("gui.yml", self.base, hours=hours)
                self.assertEqual(self.tick()[0], due)
        # A change that both entries list: the shorter interval decides, in either order.
        self.commit("gui/a.ts")
        self.quiet("js.yml", "pages.yml")
        for table in (TABLE, TABLE.replace("= 3\n", "= 0\n", 1).replace("= 24", "= 3", 1)
                      .replace("= 0\n", "= 24\n")):
            for hours, due in ((2, []), (4, ["gui.yml"])):
                with self.subTest(table=table, hours=hours):
                    self.table.write_text(table, encoding="utf-8")
                    self.runs["gui.yml"] = []
                    self.ran("gui.yml", self.base, hours=hours)
                    self.assertEqual(self.tick()[0], due)

    # ---- which run is the base

    def test_the_base_is_the_newest_run_with_a_verdict(self):
        self.ran("pages.yml", self.base, hours=200)
        changed = self.commit("site/a")
        for outcome in ("cancelled", "skipped", "neutral", "action_required"):
            self.ran("pages.yml", changed, outcome, hours=1)
        self.commit("docs/a.md")
        self.quiet("js.yml", "gui.yml")
        self.assertEqual(self.tick()[0], ["pages.yml"])
        self.ran("pages.yml", changed, hours=100)
        self.assertEqual(self.tick()[0], [])

    def test_a_run_that_has_not_finished_counts(self):
        for status in ("queued", "in_progress"):
            with self.subTest(status):
                self.runs = {}
                self.ran("js.yml", self.base, hours=100)
                self.ran("js.yml", self.commit("a", status), status, hours=1)
                self.commit("b", status)
                self.quiet("gui.yml", "pages.yml")
                self.assertEqual(self.tick()[0], [])

    def test_a_contributor_s_run_does_not_count(self):
        merged = self.commit("site/a")
        self.quiet("js.yml", "gui.yml")
        self.ran("pages.yml", self.base)
        self.ran("pages.yml", merged, event="pull_request")
        self.ran("pages.yml", merged, repository="fork/r")
        self.assertEqual(self.tick()[0], ["pages.yml"])

    def test_a_scheduled_or_a_push_run_counts(self):
        for event in ("schedule", "push"):
            with self.subTest(event):
                self.runs = {}
                self.quiet("js.yml", "gui.yml")
                self.ran("pages.yml", self.base, event=event)
                self.assertEqual(self.tick()[0], [])

    # ---- a red suite

    def test_a_red_suite_runs_at_once_when_a_merge_may_have_fixed_it(self):
        for outcome in ("failure", "timed_out", "startup_failure"):
            with self.subTest(outcome):
                self.runs = {}
                self.ran("pages.yml", self.base, hours=2)
                self.ran("pages.yml", self.git("rev-parse", "HEAD"), outcome, hours=1)
                self.commit("site/a", outcome)
                self.quiet("js.yml", "gui.yml")
                self.assertEqual(self.tick()[0], ["pages.yml"])

    def test_a_suite_that_stays_red_waits_for_its_hours(self):
        self.commit("site/a")
        for hours, due in ((1, []), (25, ["pages.yml"])):
            with self.subTest(hours):
                self.runs = {}
                self.quiet("js.yml", "gui.yml")
                self.ran("pages.yml", self.base, "success", hours=40)
                self.ran("pages.yml", self.base, "failure", hours=35)
                self.ran("pages.yml", self.base, "failure", hours=hours)
                self.assertEqual(self.tick()[0], due)

    def test_a_red_suite_that_every_change_starts_waits_for_its_hours(self):
        for paths in ("", 'paths = ["**", "!site/x"]\n'):
            self.table.write_text(TABLE.replace('"js.yml"\n', f'"js.yml"\n{paths}'),
                                  encoding="utf-8")
            for hours, due in ((1, []), (4, ["js.yml"])):
                with self.subTest(paths=paths, hours=hours):
                    self.runs = {}
                    self.ran("js.yml", self.base, "success", hours=9)
                    self.ran("js.yml", self.git("rev-parse", "HEAD"), "failure", hours=hours)
                    self.commit("docs/a.md", f"{paths}{hours}")
                    self.quiet("pages.yml", "gui.yml")
                    self.assertEqual(self.tick()[0], due)

    def test_a_run_that_hit_its_time_limit_is_a_red_one(self):
        def timed_out(sha):
            self.ran("pages.yml", sha, "cancelled", hours=1, why=f"The job {TIMED_OUT} of 6h")
        self.ran("pages.yml", self.base, hours=200)
        slow = self.commit("site/a")
        timed_out(slow)
        self.quiet("js.yml", "gui.yml")
        self.assertIn("pages.yml: it ran on this commit", self.tick()[1])
        # Nothing it reads changed since then, although much did since the last pass.
        self.commit("docs/a.md")
        self.quiet("js.yml", "gui.yml")
        self.assertEqual(self.tick()[0], [])
        # A possible fix for a first failure does not wait. For a second in a row it does.
        self.commit("site/b")
        self.quiet("js.yml", "gui.yml")
        self.assertEqual(self.tick()[0], ["pages.yml"])
        timed_out(slow)
        self.assertEqual(self.tick()[0], [])

    def test_a_red_suite_does_not_run_again_by_itself(self):
        self.ran("pages.yml", self.base, "failure", hours=10_000)
        self.commit("docs/a.md")
        self.quiet("js.yml", "gui.yml")
        self.assertEqual(self.tick()[0], [])

    def test_a_red_verdict_is_not_the_newest_once_another_run_goes(self):
        self.ran("pages.yml", self.base, "failure", hours=5)
        self.ran("pages.yml", self.commit("site/a"), "in_progress", hours=1)
        self.commit("site/b")
        self.quiet("js.yml", "gui.yml")
        self.assertEqual(self.tick()[0], [])

    # ---- what cannot be known

    def test_a_suite_without_a_verdict_is_due(self):
        self.quiet("js.yml", "gui.yml")
        started, log = self.tick()
        self.assertEqual(started, ["pages.yml"])
        self.assertIn("no run on main has a verdict", log)
        self.commit("docs/a.md")
        self.quiet("js.yml", "gui.yml")
        self.ran("pages.yml", self.base, "cancelled")
        self.assertEqual(self.tick()[0], ["pages.yml"])

    def test_a_suite_whose_runs_cannot_be_read_is_left_alone_and_fails_the_job(self):
        self.quiet("gui.yml")
        self.unreadable = {"pages.yml"}
        for argv in ((), ("--all",)):
            started, log = self.tick(*argv, code=1)
            self.assertEqual(started, ["js.yml"])
            self.assertIn("::error::pages.yml: could not read", log)

    def test_an_unexpected_answer_about_one_suite_leaves_the_others_alone(self):
        self.quiet("gui.yml")
        decide = batch.decide

        def broken(entries, *rest):
            if "gui" in str(entries):
                raise TypeError("a null message")
            return decide(entries, *rest)
        with mock.patch.object(batch, "decide", broken):
            started, log = self.tick(code=1)
        self.assertEqual(sorted(started), ["js.yml", "pages.yml"])
        self.assertIn("::error::gui.yml: cannot tell whether it is due", log)

    def test_an_unknown_base_counts_as_a_change(self):
        # Rewritten history: the commit exists but is no ancestor, or is gone altogether.
        self.git("checkout", "-q", "-b", "side")
        side = self.commit("docs/side.md")
        self.git("checkout", "-q", "main")
        self.commit("docs/a.md")
        self.quiet("js.yml", "gui.yml")
        for base in (side, "f" * 40):
            for hours, due in ((25, ["pages.yml"]), (1, [])):
                with self.subTest(base=base, hours=hours):
                    self.runs["pages.yml"] = []
                    self.ran("pages.yml", base, hours=hours)
                    started, log = self.tick()
                    self.assertEqual(started, due)
                    self.assertIn(f"cannot tell what changed since {base[:12]}", log)

    def test_a_mistake_in_the_table_does_not_stop_the_suite(self):
        self.commit("docs/a.md")
        self.quiet("js.yml", "gui.yml")
        for broken in ('"site/**"', '["!site/**"]', "[1]", '["sit[ef]/**"]', "[]"):
            with self.subTest(broken):
                self.table.write_text(TABLE.replace('["site/**"]', broken), encoding="utf-8")
                self.runs["pages.yml"] = []
                self.ran("pages.yml", self.base)
                started, log = self.tick()
                self.assertEqual(started, ["pages.yml"])
                self.assertIn("::warning file=ci/post-merge.toml::pages.yml: `paths`", log)
        for hours in ('"soon"', "0", "true"):
            with self.subTest(hours):
                found, problems = post_merge.read_entries(TABLE.replace("= 3\n", f"= {hours}\n", 1))
                self.assertEqual(found["gui.yml"][0].hours, post_merge.DEFAULT_HOURS)
                self.assertEqual(len(problems), 1)
        for line in ('idle_hours = "week"', "idle_hours = 1", "idle_hours = true", "idle = 168",
                     'own_runs_only = "yes"'):
            with self.subTest(line):
                found, problems = post_merge.read_entries(f"{TABLE}{line}\n")
                self.assertIsNone(found["pages.yml"][0].idle_hours)
                self.assertFalse(found["pages.yml"][0].own_runs_only)
                self.assertEqual(len(problems), 1)

    # ---- never twice on one commit

    def test_a_suite_is_not_started_twice_on_a_commit(self):
        self.quiet("js.yml", "gui.yml")
        self.ran("pages.yml", self.base)
        head = self.commit("site/a")
        self.quiet("js.yml", "gui.yml")
        self.assertEqual(self.tick()[0], ["pages.yml"])
        for outcome in ("queued", "in_progress", "success", "failure"):
            with self.subTest(outcome):
                self.runs["pages.yml"] = self.runs["pages.yml"][:1]
                self.ran("pages.yml", head, outcome, hours=48)
                self.assertEqual(self.tick()[0], [])

    def test_a_run_cancelled_on_the_newest_commit_is_repeated_once(self):
        self.ran("pages.yml", self.base)
        head = self.commit("site/a")
        self.quiet("js.yml", "gui.yml")
        for why in (None, "The job was not acquired by Runner of type hosted"):
            with self.subTest(why):
                self.runs["pages.yml"] = self.runs["pages.yml"][:1]
                self.ran("pages.yml", head, "cancelled", hours=1, why=why)
                self.assertEqual(self.tick()[0], ["pages.yml"])
                self.ran("pages.yml", head, "cancelled", hours=1, why=why)
                started, log = self.tick()
                self.assertEqual(started, [])
                self.assertIn("start it by hand", log)
        # A person's run of this one would not count.
        self.table.write_text(f"{TABLE}idle_hours = 168\nown_runs_only = true\n", encoding="utf-8")
        advice = f"pages.yml: its runs on this commit were cancelled: `gh run rerun {len(self.notes)}`"
        started, log = self.tick()
        self.assertEqual(started, [])
        self.assertIn(advice, log)
        self.runs["pages.yml"][0]["head_sha"] = head  # with a verdict here before the two
        self.assertIn(advice, self.tick()[1])

    # ---- asking for every suite

    def test_all_leaves_out_the_daily_checks_that_no_release_needs(self):
        self.assertNotIn("pages.yml", main_health.SUITES)
        self.ran("pages.yml", self.base, hours=1)
        self.commit("site/a")
        self.assertEqual(self.tick("--all")[0], ["gui.yml", "js.yml"])
        # The day has passed, so it is due by itself.
        self.runs["pages.yml"][0]["created_at"] = "2020-01-01T00:00:00Z"
        self.assertEqual(self.tick("--all")[0], ["gui.yml", "js.yml", "pages.yml"])

    def test_all_starts_every_suite_that_has_no_verdict_here(self):
        self.table.write_text(TABLE.replace("= 24", "= 12"), encoding="utf-8")
        self.assertEqual(self.tick("--all")[0], ["gui.yml", "js.yml", "pages.yml"])
        for outcome, started in (("success", []), ("failure", []), ("queued", []),
                                 ("cancelled", ["gui.yml", "js.yml", "pages.yml"])):
            with self.subTest(outcome):
                self.runs = {}
                for workflow in ("gui.yml", "js.yml", "pages.yml"):
                    self.ran(workflow, self.base, outcome, hours=0.1)
                self.assertEqual(self.tick("--all")[0], started)
        for workflow in ("gui.yml", "js.yml", "pages.yml"):
            self.ran(workflow, self.base, hours=0.1)
        self.commit("docs/a.md")
        self.assertEqual(self.tick("--all")[0], ["gui.yml", "js.yml", "pages.yml"])

    # ---- a release

    def test_a_release_starts_every_suite_of_the_gate_on_the_version_commit(self):
        self.assertNotIn("pages.yml", main_health.SUITES)
        for tagged, due in ((False, ["gui.yml", "js.yml"]), (None, ["gui.yml", "js.yml"]),
                            (True, [])):
            with self.subTest(tagged=tagged):
                self.tagged, self.runs = tagged, {}
                for workflow in ("gui.yml", "js.yml", "pages.yml"):
                    self.ran(workflow, self.git("rev-parse", "HEAD"), hours=1)
                version = self.commit("Cargo.toml", '[workspace.package]\nversion = "1.0.0"\n'
                                      f'[x]\nversion = "{tagged}"\n')
                self.assertEqual(self.tick()[0], due)
                for workflow in due:
                    self.ran(workflow, version, "failure", hours=1)
                self.assertEqual(self.tick()[0], [])

    def test_a_due_release_does_not_wait_a_day_for_a_fixed_suite(self):
        self.commit("crates/a.rs")
        now = datetime.now(timezone.utc)
        for age, hours, outcome, due in (
                (25, 2, "failure", ["gui.yml", "js.yml"]), (25, 0.5, "failure", []),
                (25, 2, "success", []), (25, 2, "queued", []), (20, 2, "failure", []),
                (None, 2, "failure", [])):
            with self.subTest(age=age, hours=hours, outcome=outcome):
                if age is not None:
                    when = f"{now - timedelta(hours=age):%Y-%m-%dT%H:%M:%SZ}"
                    with mock.patch.dict(os.environ, {"GIT_COMMITTER_DATE": when}):
                        self.git("tag", "-f", "-a", "-m", "x", "v1.0.0", self.base)
                elif self.git("tag"):
                    self.git("tag", "-d", "v1.0.0")
                self.runs = {}
                for workflow in ("gui.yml", "js.yml", "pages.yml"):
                    self.ran(workflow, self.base, "failure", hours=hours + 2)
                    self.ran(workflow, self.base, outcome, hours=hours)
                self.assertEqual(self.tick()[0], due)

    def test_a_release_is_not_helped_by_runs_on_a_later_commit(self):
        self.tagged = False
        for workflow in ("gui.yml", "js.yml", "pages.yml"):
            self.ran(workflow, self.base, hours=1)
        self.commit("docs/a.md")
        started, log = self.tick()
        self.assertEqual(started, [])
        self.assertIn(f"scripts/main_health.py --commit {self.base}", log)

    def test_a_later_merge_does_not_replace_a_run_the_release_needs(self):
        self.tagged = False
        self.quiet("gui.yml", "pages.yml")
        self.ran("js.yml", self.base, "queued", hours=50)
        self.commit("docs/a.md")
        self.assertEqual(self.tick()[0], [])
        self.runs["js.yml"] = []
        self.ran("js.yml", self.base, "success", hours=50)
        self.assertEqual(self.tick()[0], ["js.yml"])

    # ---- starting

    def test_a_disabled_workflow_is_left_out(self):
        self.disabled = {"js.yml"}
        self.assertEqual(self.tick()[0], ["gui.yml", "pages.yml"])

    def test_a_suite_that_cannot_be_started_fails_the_run_and_stops_no_other(self):
        self.refused = {"gui.yml"}
        started, log = self.tick(code=1)
        self.assertEqual(started, ["js.yml", "pages.yml"])
        self.assertIn("::error::gui.yml could not be started", log)

    def test_a_workflow_switched_off_at_the_last_moment_fails_nothing(self):
        self.refused = self.disabled_late = {"gui.yml"}
        started, log = self.tick()
        self.assertEqual(started, ["js.yml", "pages.yml"])
        self.assertIn("gui.yml: disabled in the repository settings", log)

    def test_a_dry_run_starts_nothing(self):
        started, log = self.tick("--dry-run")
        self.assertEqual(started, [])
        self.assertIn("START js.yml", log)


class Paths(unittest.TestCase):
    def test_the_patterns_mean_what_github_says(self):
        for pattern, chosen, not_chosen in (
                ("**", ["a", "a/b"], []),
                ("*", ["a"], ["a/b"]),
                ("docs/*", ["docs/a"], ["docs/a/b", "x/docs/a"]),
                ("docs/**", ["docs/a", "docs/a/b"], ["docs", "docsa"]),
                ("*.js", ["a.js"], ["a/b.js", "ajs"]),
                ("**.js", ["a.js", "a/b.js"], ["a.jsx"]),
                ("**/a.md", ["a.md", "x/a.md", "x/y/a.md"], ["xa.md"]),
                ("docs/**/*.md", ["docs/a.md", "docs/x/y/a.md"], ["a.md"]),
                ("crates/x-*/**", ["crates/x-a/b/c"], ["crates/x/b"])):
            for name in chosen + not_chosen:
                with self.subTest(pattern=pattern, name=name):
                    self.assertEqual(post_merge.matches((pattern,), [name]),
                                     name if name in chosen else None)

    def test_the_last_matching_pattern_decides(self):
        paths = ("a/**", "!a/b/**", "a/b/c")
        self.assertEqual([n for n in ("a/x", "a/b/x", "a/b/c", "d")
                          if post_merge.matches(paths, [n])], ["a/x", "a/b/c"])


if __name__ == "__main__":
    unittest.main()
