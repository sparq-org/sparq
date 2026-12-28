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

WORKFLOWS = ROOT / ".github" / "workflows"
A, B, C, D = ("a" * 40, "b" * 40, "c" * 40, "d" * 40)


class GitHub:
    """Enough of the REST API for main_health, two items to a page."""

    def __init__(self):
        self.runs: dict[str, list[dict]] = {}
        self.history: list[dict] = []
        self.files: dict[str, list[str]] = {}
        self.broken: set[str] = set()
        self.jobs: dict[int, list[dict]] = {}

    def run(self, workflow, run_id, conclusion, sha, event="push", jobs=None):
        """`jobs` is a list of (conclusion, runner_name) for a cancelled run."""
        self.runs.setdefault(workflow, []).insert(0, {
            "id": run_id, "conclusion": conclusion, "event": event, "head_sha": sha,
            "created_at": f"2026-12-{run_id:02}T03:17:00Z",
            "html_url": f"https://x.test/{run_id}"})
        if jobs is not None:
            self.jobs[run_id] = [
                {"name": f"job {i}", "conclusion": outcome, "runner_name": runner}
                for i, (outcome, runner) in enumerate(jobs)]

    def replaced(self, workflow, run_id, sha):
        """A run superseded while waiting: every job cancelled, nothing completed."""
        self.run(workflow, run_id, "cancelled", sha,
                 jobs=[("cancelled", ""), ("cancelled", "runner-1")])

    def stalled(self, workflow, run_id, sha):
        """A run whose one job no runner would take, while the rest ran to the end."""
        self.run(workflow, run_id, "cancelled", sha,
                 jobs=[("success", "runner-1"), ("success", "runner-2"), ("cancelled", "")])

    def commits(self, *shas, files=None):
        """main's history, newest first. `files` maps a commit to the paths it changed."""
        self.history = [{"sha": sha, "commit": {"message": f"a merge\n\nof {sha[:4]}"}}
                        for sha in shas]
        self.files.update(files or {})

    def gh(self, *argv, stdin=None):
        url = next(a for a in argv if a.startswith("repos/"))
        path, _, query = url.removeprefix("repos/o/r/").partition("?")
        assert argv[0] == "api" and "-X" not in argv, argv  # read-only
        if any(bad in url for bad in self.broken):
            raise subprocess.CalledProcessError(1, "gh")
        page = int(dict(p.split("=", 1) for p in query.split("&") if "=" in p).get("page", 1))
        match path.split("/"):
            case ["actions", "workflows", workflow, "runs"]:
                assert "branch=main&status=completed" in query, query
                return json.dumps({"workflow_runs": self.page(self.runs.get(workflow, []), page)})
            case ["commits"]:
                sha = query.split("sha=")[1].split("&")[0]
                known = [i for i, c in enumerate(self.history) if c["sha"] == sha]
                if not known:  # GitHub answers 422 for an unknown ref
                    raise subprocess.CalledProcessError(422, "gh")
                return json.dumps(self.page(self.history[known[0]:], page))
            case ["commits", sha]:
                return json.dumps({"files": [{"filename": f} for f in self.files[sha]]})
            case ["actions", "runs", run_id, "jobs"]:
                return json.dumps({"jobs": self.jobs.get(int(run_id), [])})
            case ["compare", pair]:
                base, head = pair.split("...")
                shas = [c["sha"] for c in self.history]
                between = self.history[shas.index(head):shas.index(base)]
                return json.dumps({"commits": list(reversed(between))})
        raise AssertionError(path)

    @staticmethod
    def page(items, number):
        return items[(number - 1) * 100:number * 100]


class HealthCase(unittest.TestCase):
    def setUp(self):
        self.github = GitHub()
        for patch in (mock.patch.object(main_health, "gh", self.github.gh),
                      mock.patch.dict(os.environ, {"GITHUB_REPOSITORY": "o/r"})):
            patch.start()
            self.addCleanup(patch.stop)
        # The forge reads are cached across suites within one run; each test gets its own forge.
        for cached in (main_health.main_commits, main_health.commit_files,
                       main_health.run_jobs, main_health.repository):
            cached.cache_clear()
            self.addCleanup(cached.cache_clear)

    def cli(self, *argv):
        out = io.StringIO()
        with contextlib.redirect_stdout(out):
            code = main_health.main(list(argv))
        return code, out.getvalue()


class PathFilters(unittest.TestCase):
    def test_the_filter_grammar_this_reader_supports(self):
        for pattern, matches, misses in (
            ("site/**", ["site/a.ts", "site/x/y.ts", "site/"], ["sites/a.ts", "asite/a"]),
            ("crates/sparq-zk-*/**", ["crates/sparq-zk-acir/src/a.rs"], ["crates/sparq-zk/a.rs"]),
            ("Cargo.lock", ["Cargo.lock"], ["x/Cargo.lock", "Cargo.locks"]),
            ("**/Cargo.toml", ["Cargo.toml", "crates/a/Cargo.toml"], ["Cargo.tomlx"]),
            ("rust-toolchain*", ["rust-toolchain", "rust-toolchain.toml"], ["a/rust-toolchain"]),
            ("crates/sparq-core/src/accept.rs", ["crates/sparq-core/src/accept.rs"], ["x.rs"]),
        ):
            with self.subTest(pattern=pattern):
                matcher = main_health.as_regex(pattern)
                for path in matches:
                    self.assertTrue(matcher.match(path), (pattern, path))
                for path in misses:
                    self.assertFalse(matcher.match(path), (pattern, path))

    def test_a_filter_this_reader_cannot_translate_is_refused(self):
        # Guessing narrowly would call a commit inert and release an untested one.
        for pattern in ("!site/**", "site/[ab]/**", "site/+", ""):
            with self.subTest(pattern=pattern), self.assertRaises(main_health.Unreadable):
                main_health.as_regex(pattern)

    def test_an_unfiltered_lane_counts_every_file_as_an_input(self):
        self.assertTrue(main_health.touches([], ["docs/a.md"]))
        self.assertFalse(main_health.touches(["site/**"], ["docs/a.md"]))
        self.assertTrue(main_health.touches(["site/**", "js/**"], ["docs/a.md", "js/b.ts"]))

    def test_every_suite_filter_in_the_repository_is_readable(self):
        for workflow in main_health.SUITES:
            with self.subTest(workflow=workflow):
                for glob in main_health.trigger_paths(WORKFLOWS / workflow, "push"):
                    main_health.as_regex(glob)


class Verdicts(unittest.TestCase):
    def test_a_cancelled_run_is_not_a_verdict(self):
        runs = [{"id": 3, "conclusion": "cancelled", "head_sha": A},
                {"id": 2, "conclusion": "success", "head_sha": B},
                {"id": 1, "conclusion": "failure", "head_sha": C}]
        self.assertEqual(main_health.newest_verdict(runs)["id"], 2)
        self.assertIsNone(main_health.newest_verdict(
            [{"id": 1, "conclusion": "cancelled", "head_sha": A}]))

    def test_runs_off_the_history_being_judged_are_ignored(self):
        runs = [{"id": 9, "conclusion": "failure", "head_sha": D},
                {"id": 2, "conclusion": "success", "head_sha": B}]
        self.assertEqual(main_health.newest_verdict(runs, {B: 1, C: 2})["id"], 2)
        self.assertIsNone(main_health.newest_verdict(runs, {C: 0}))

    def test_a_newer_commit_outranks_a_newer_run_id(self):
        runs = [{"id": 9, "conclusion": "failure", "head_sha": C},
                {"id": 2, "conclusion": "success", "head_sha": A}]
        self.assertEqual(main_health.newest_verdict(runs, {A: 0, C: 2})["id"], 2)

    def test_unknown_is_never_green(self):
        self.assertEqual(main_health.worst(["passed", "unknown"]), "unknown")
        self.assertEqual(main_health.worst(["red", "unknown", "passed"]), "red")
        self.assertEqual(main_health.worst(["passed"]), "passed")
        self.assertEqual(main_health.EXIT, {"passed": 0, "red": 1, "unknown": 2})


class Health(HealthCase):
    def test_a_passing_suite_reports_its_commit_and_exits_zero(self):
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

    def test_a_suite_with_no_finished_run_is_unknown_not_green(self):
        code, out = self.cli("--workflow", "js.yml")
        self.assertEqual(code, 2, out)
        self.assertIn("???? js.yml", out)
        self.assertIn("no finished run on main reached a verdict", out)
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
        self.assertIn("no passing run on main to compare against", out)

    def test_json_carries_the_same_verdicts(self):
        self.github.run("js.yml", 1, "success", A)
        code, out = self.cli("--workflow", "js.yml", "--json")
        self.assertEqual((code, json.loads(out)[0]["state"]), (0, "passed"))


class ReleaseCoverage(HealthCase):
    """`--commit`: the question the release gate asks."""

    def test_a_pass_on_the_commit_itself_covers_it(self):
        self.github.commits(B, A)
        self.github.run("js.yml", 1, "success", B)
        code, out = self.cli("--workflow", "js.yml", "--commit", B)
        self.assertEqual(code, 0, out)
        self.assertIn(f"Full-suite health for commit {B}", out)

    def test_an_earlier_pass_covers_a_commit_that_touched_no_input(self):
        # zk-toolchain's class of lane: it has no run on every commit by design.
        self.github.commits(B, A, files={B: ["docs/design.md"]})
        self.github.run("zk-toolchain.yml", 1, "success", A)
        code, out = self.cli("--workflow", "zk-toolchain.yml", "--commit", B)
        self.assertEqual(code, 0, out)

    def test_a_later_commit_touching_the_inputs_is_not_covered(self):
        self.github.commits(B, A, files={B: ["crates/sparq-zk/src/verifier.rs"]})
        self.github.run("zk-toolchain.yml", 1, "success", A)
        code, out = self.cli("--workflow", "zk-toolchain.yml", "--commit", B)
        self.assertEqual(code, 2, out)
        self.assertIn("touched this workflow's inputs", out)
        self.assertIn(f"Refusing to treat {B} as a release source", out)

    def test_an_unfinished_suite_reads_as_not_ready_rather_than_broken(self):
        # The ordinary release shape: the version commit lands, the tag job starts at
        # once, the suites need an hour. Nothing is red; the answer is simply not in.
        self.github.commits(B, A, files={B: ["crates/sparq-zk/src/verifier.rs"]})
        self.github.run("zk-toolchain.yml", 1, "success", A)
        code, out = self.cli("--workflow", "zk-toolchain.yml", "--commit", B)
        self.assertEqual(code, 2, out)
        self.assertIn("NOT READY YET", out)
        self.assertNotIn("NOT GREEN", out)
        self.assertIn("rerun-failed-jobs", out)

    def test_a_red_suite_is_never_called_not_ready(self):
        self.github.commits(B, A)
        self.github.run("js.yml", 1, "failure", B)
        code, out = self.cli("--workflow", "js.yml", "--commit", B)
        self.assertEqual(code, 1, out)
        self.assertIn("NOT GREEN", out)
        self.assertNotIn("NOT READY YET", out)
        # Even then the operator is told how to ask again once it is green.
        self.assertIn("rerun-failed-jobs", out)

    def test_the_rerun_command_names_this_very_run_inside_a_workflow(self):
        self.github.commits(B, A, files={B: ["crates/sparq-zk/src/verifier.rs"]})
        self.github.run("zk-toolchain.yml", 1, "success", A)
        with mock.patch.dict(os.environ, {"GITHUB_RUN_ID": "987654"}):
            code, out = self.cli("--workflow", "zk-toolchain.yml", "--commit", B)
        self.assertEqual(code, 2, out)
        self.assertIn("repos/o/r/actions/runs/987654/rerun-failed-jobs", out)

    def test_an_unfiltered_suite_needs_a_run_on_the_commit(self):
        # js.yml has no paths filter on main, so every later commit is one of its inputs.
        self.github.commits(B, A, files={B: ["docs/design.md"]})
        self.github.run("js.yml", 1, "success", A)
        code, out = self.cli("--workflow", "js.yml", "--commit", B)
        self.assertEqual(code, 2, out)

    def test_a_red_run_at_or_before_the_commit_refuses_the_release(self):
        self.github.commits(B, A)
        self.github.run("js.yml", 1, "failure", B)
        code, out = self.cli("--workflow", "js.yml", "--commit", B)
        self.assertEqual(code, 1, out)
        self.assertIn("did not pass", out)

    def test_a_run_only_on_a_LATER_commit_does_not_cover_this_one(self):
        self.github.commits(B, A)
        self.github.run("js.yml", 1, "success", B)
        code, out = self.cli("--workflow", "js.yml", "--commit", A)
        self.assertEqual(code, 2, out)
        self.assertIn("no finished run", out)

    def test_a_commit_the_forge_does_not_know_is_unknown(self):
        self.github.commits(B, A)
        self.github.run("js.yml", 1, "success", B)
        code, out = self.cli("--workflow", "js.yml", "--commit", D)
        self.assertEqual(code, 2, out)
        self.assertIn("could not read", out)

    def test_a_pass_older_than_the_readable_window_is_unknown(self):
        # The walk is bounded, so an old run cannot be shown to be at or before the commit.
        self.github.commits(C, B, A, files={C: ["docs/a.md"], B: ["docs/b.md"]})
        self.github.run("zk-toolchain.yml", 1, "success", A)
        with mock.patch.object(main_health, "COMMIT_LIMIT", 2):
            code, out = self.cli("--workflow", "zk-toolchain.yml", "--commit", C)
        self.assertEqual(code, 2, out)
        self.assertIn("no finished run on main reached a verdict at or before", out)

    def test_a_forge_answering_about_another_ref_is_unknown(self):
        self.github.commits(B, A)
        self.github.run("js.yml", 1, "success", B)
        with mock.patch.object(main_health, "main_commits", lambda sha, **kw: [{"sha": A}]):
            code, out = self.cli("--workflow", "js.yml", "--commit", B)
        self.assertEqual(code, 2, out)
        self.assertIn("did not answer about", out)

    def test_a_capped_commit_file_list_is_unknown_not_green(self):
        self.github.commits(B, A, files={B: [f"f{i}.txt" for i in range(300)]})
        self.github.run("zk-toolchain.yml", 1, "success", A)
        code, out = self.cli("--workflow", "zk-toolchain.yml", "--commit", B)
        self.assertEqual(code, 2, out)
        self.assertIn("capped", out)

    def test_the_commit_must_be_a_full_sha(self):
        with self.assertRaises(SystemExit), contextlib.redirect_stderr(io.StringIO()):
            main_health.main(["--commit", "abc1234"])


class Wiring(unittest.TestCase):
    def test_every_suite_exists_and_runs_on_a_push_to_main(self):
        yaml = yaml_or_local_skip()
        self.assertGreater(len(main_health.SUITES), 10)
        self.assertEqual(len(set(main_health.SUITES)), len(main_health.SUITES))
        for workflow in main_health.SUITES:
            with self.subTest(workflow=workflow):
                path = WORKFLOWS / workflow
                self.assertTrue(path.is_file(), workflow)
                doc = yaml.safe_load(path.read_text(encoding="utf-8"))
                on = doc.get("on", doc.get(True))
                self.assertEqual(on["push"]["branches"], ["main"], workflow)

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
            if "-X POST" in line:
                self.assertIn("gh api -X POST", line, line)
        # The only other process it starts reads this checkout's remote.
        others = re.findall(r"subprocess\.run\(\[([^\]]*)\]", source)
        self.assertEqual(others, ['"git", "remote", "get-url", "origin"'], others)


class StalledRuns(HealthCase):
    """A job no runner will take ends the run `cancelled`, which looks like a replacement."""

    def test_a_stalled_run_is_reported_as_no_verdict_since_its_commit(self):
        # The gui.yml shape: an old red, and newer runs whose only missing piece is a job
        # that asked for a retired image. Reading back to the red calls it current news.
        self.github.commits(C, B, A)
        self.github.run("gui.yml", 1, "failure", A)
        self.github.run("gui.yml", 2, "success", A)
        self.github.stalled("gui.yml", 3, B)
        code, out = self.cli("--workflow", "gui.yml")
        self.assertEqual(code, 2, out)
        self.assertIn(f"no verdict since {B[:12]}", out)
        self.assertIn("never assigned a runner", out)
        self.assertIn("job 2", out)

    def test_a_replaced_run_is_still_only_a_replacement(self):
        # Every job cancelled together: nothing ran to the end, so nothing stalled.
        self.github.commits(C, B, A)
        self.github.run("gui.yml", 1, "success", A)
        self.github.replaced("gui.yml", 2, B)
        code, out = self.cli("--workflow", "gui.yml")
        self.assertEqual(code, 0, out)
        self.assertNotIn("no verdict since", out)

    def test_a_stall_above_a_red_keeps_the_red(self):
        self.github.commits(C, B, A)
        self.github.run("gui.yml", 1, "success", A)
        self.github.run("gui.yml", 2, "failure", A)
        self.github.stalled("gui.yml", 3, B)
        code, out = self.cli("--workflow", "gui.yml")
        self.assertEqual(code, 1, out)  # red outranks unknown
        self.assertIn("no verdict since", out)

    def test_a_run_replaced_mid_flight_is_not_a_stall(self):
        # The false positive this rule was written twice for: a run replaced ten minutes
        # in has a job or two already finished and a pile never assigned, which looks
        # exactly like a stall until you notice something was killed WITH its runner.
        self.github.commits(C, B, A)
        self.github.run("gui.yml", 1, "success", A)
        self.github.run("gui.yml", 2, "cancelled", B, jobs=[
            ("success", "runner-1"),      # finished before the replacement arrived
            ("cancelled", ""),            # never picked up
            ("cancelled", ""),            # never picked up
            ("cancelled", "runner-2")])   # executing, and killed
        code, out = self.cli("--workflow", "gui.yml")
        self.assertEqual(code, 0, out)
        self.assertNotIn("no verdict since", out)

    def test_a_skipped_job_does_not_hide_a_stall(self):
        # The real gui shape: successes, one conditional job skipped, and one lane that
        # asked for an image GitHub no longer provides.
        self.github.commits(C, B, A)
        self.github.run("gui.yml", 1, "success", A)
        self.github.run("gui.yml", 2, "cancelled", B, jobs=[
            ("success", "runner-1"), ("success", "runner-2"),
            ("skipped", None), ("cancelled", "")])
        code, out = self.cli("--workflow", "gui.yml")
        self.assertEqual(code, 2, out)
        self.assertIn(f"no verdict since {B[:12]}", out)

    def test_an_unreadable_job_list_is_not_a_stall(self):
        # Refusing to guess: without the jobs there is no evidence either way, and the
        # run's own verdict already stands.
        self.github.commits(C, B, A)
        self.github.run("gui.yml", 1, "success", A)
        self.github.run("gui.yml", 2, "cancelled", B)
        code, out = self.cli("--workflow", "gui.yml")
        self.assertEqual(code, 0, out)

    def test_the_scan_is_bounded(self):
        self.github.commits(C, A)
        self.github.run("gui.yml", 1, "success", A)
        for run_id in range(2, 2 + main_health.STALL_SCAN_LIMIT + 5):
            self.github.replaced("gui.yml", run_id, A)
        self.cli("--workflow", "gui.yml")
        looked = main_health.run_jobs.cache_info().misses
        self.assertLessEqual(looked, main_health.STALL_SCAN_LIMIT, looked)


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

    def test_the_live_checkout_answers(self):
        # The merge script runs this from a shell with no workflow environment.
        with mock.patch.dict(os.environ, {}, clear=True):
            self.assertRegex(main_health.repository(), r"\A[^/\s]+/[^/\s]+\Z")

if __name__ == "__main__":
    unittest.main()
