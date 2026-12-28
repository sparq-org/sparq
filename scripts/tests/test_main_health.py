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

    def run(self, workflow, run_id, conclusion, sha, event="push"):
        self.runs.setdefault(workflow, []).insert(0, {
            "id": run_id, "conclusion": conclusion, "event": event, "head_sha": sha,
            "created_at": f"2026-12-{run_id:02}T03:17:00Z",
            "html_url": f"https://x.test/{run_id}"})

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
        for cached in (main_health.main_commits, main_health.commit_files):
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
        self.assertIn("actions/workflows/<workflow>/dispatches", out)
        self.assertIn(f"Refusing to treat {B} as a release source.", out)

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
        # write without rewriting this line.
        source = (ROOT / "scripts/main_health.py").read_text(encoding="utf-8")
        calls = re.findall(r"(?<![\w.])gh\(.*", source)
        self.assertEqual(calls, ['gh("api", f"repos/{os.environ[\'GITHUB_REPOSITORY\']}/{path}"))'])


if __name__ == "__main__":
    unittest.main()
